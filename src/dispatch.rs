//! Work from other threads, brought back to the UI thread.
//!
//! Signals and the tree belong to the UI thread, so nothing another thread
//! does can touch them directly. What it can do is post: `UiDispatcher` is
//! `Send`, `Sync` and `Clone`, and `post` queues a closure and wakes the
//! loop, which runs what was posted at the start of its next pass, on the
//! UI thread, before it flushes (so what the closures change is followed
//! at once).
//!
//! A posted closure is made on the other thread, so it must be `Send` and
//! cannot hold a signal. Two ways around that:
//!
//! - `signal.remote()` is a handle that is `Send` (when the value is) and
//!   can only set the signal, by posting: `remote.set(result)` from any
//!   thread.
//! - `background(work, then)` runs `work` on a thread of its own and gives
//!   what it returns to `then` on the UI thread. `then` never leaves the UI
//!   thread, so it may hold signals; it runs in the scope `background` was
//!   called in, and not at all if that scope is gone by then (the view the
//!   work was for has closed). In a task, `unblock(work).await` is the same.
//!
//! Each thread has a queue of its own; a dispatcher posts to the queue of
//! the thread it was taken on, which is the UI thread when taken there.

use std::marker::PhantomData;
use std::os::fd::OwnedFd;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use crate::reactive::{RawSignal, Signal};
use crate::task::{spawn_local, unblock};

type Job = Box<dyn FnOnce() + Send>;

/// How many posted closures one pass runs; the rest wait for the next, so
/// that closures that post again cannot keep the loop from drawing.
const MAX_JOBS: usize = 10_000;

struct Shared {
    tx: Sender<Job>,
    /// The loop's, once it runs; posts before then wait for it.
    waker: Mutex<Option<Waker>>,
}

struct Local {
    shared: Arc<Shared>,
    rx: Receiver<Job>,
}

thread_local! {
    static LOCAL: Local = {
        let (tx, rx) = channel();
        Local {
            shared: Arc::new(Shared {
                tx,
                waker: Mutex::new(None),
            }),
            rx,
        }
    };
}

/// Posts closures to the UI thread from any thread.
#[derive(Clone)]
pub struct UiDispatcher {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for UiDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UiDispatcher")
    }
}

impl UiDispatcher {
    /// The dispatcher of the thread this is called on: take it on the UI
    /// thread, then hand it to others.
    pub fn current() -> Self {
        LOCAL.with(|l| UiDispatcher {
            shared: l.shared.clone(),
        })
    }

    /// Runs `f` on the UI thread at the loop's next pass. If the UI thread
    /// has ended, `f` is dropped.
    pub fn post(&self, f: impl FnOnce() + Send + 'static) {
        if self.shared.tx.send(Box::new(f)).is_ok()
            && let Some(w) = &*self.shared.waker.lock().unwrap_or_else(|e| e.into_inner())
        {
            w.wake();
        }
    }
}

/// A signal's handle for other threads: it can only set the signal, which
/// it does by posting to the UI thread. Setting a signal whose scope has
/// gone does nothing, as on the UI thread.
pub struct Remote<T> {
    signal: RawSignal,
    dispatcher: UiDispatcher,
    ty: PhantomData<fn(T)>,
}

impl<T> Clone for Remote<T> {
    fn clone(&self) -> Self {
        Self {
            signal: self.signal,
            dispatcher: self.dispatcher.clone(),
            ty: PhantomData,
        }
    }
}

impl<T: Send + 'static> Signal<T> {
    /// A handle other threads can set this signal with. Take it on the UI
    /// thread.
    pub fn remote(self) -> Remote<T> {
        Remote {
            signal: self.raw(),
            dispatcher: UiDispatcher::current(),
            ty: PhantomData,
        }
    }
}

impl<T: Send + 'static> Remote<T> {
    pub fn set(&self, value: T) {
        let raw = self.signal;
        self.dispatcher
            .post(move || Signal::<T>::from_raw(raw).set(value));
    }

    pub fn update(&self, f: impl FnOnce(&mut T) + Send + 'static) {
        let raw = self.signal;
        self.dispatcher
            .post(move || Signal::<T>::from_raw(raw).update(f));
    }
}

/// Runs `work` on a thread of its own, then `then` with what it returned on
/// the UI thread, in the scope this was called in (and not at all if that
/// is gone). If `work` panics, `then` is not called. The same as spawning
/// a task that awaits `unblock(work)`.
pub fn background<R: Send + 'static>(
    work: impl FnOnce() -> R + Send + 'static,
    then: impl FnOnce(R) + 'static,
) {
    // Started now, not when the task is first polled.
    let work = unblock(work);
    spawn_local(async move { then(work.await) }).detach();
}

/// Gives the thread's queue the loop's waker, so that posting wakes it.
pub(crate) fn set_waker(waker: Waker) {
    LOCAL.with(|l| {
        *l.shared.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(waker.clone());
    });
    // What was posted before the loop ran.
    waker.wake();
}

/// Runs what was posted to this thread; says whether anything was.
pub(crate) fn run_posted() -> bool {
    let mut ran = 0;
    while ran < MAX_JOBS {
        let Some(job) = LOCAL.with(|l| l.rx.try_recv().ok()) else {
            break;
        };
        job();
        ran += 1;
    }
    if ran == MAX_JOBS {
        // More are waiting: the next pass takes them.
        LOCAL.with(|l| {
            if let Some(w) = &*l.shared.waker.lock().unwrap_or_else(|e| e.into_inner()) {
                w.wake();
            }
        });
    }
    ran > 0
}

/// Wakes the app's loop from another thread (`Event::Wake`).
#[derive(Clone)]
pub(crate) struct Waker(Arc<OwnedFd>);

impl Waker {
    pub fn new() -> std::io::Result<Self> {
        let fd = rustix::event::eventfd(
            0,
            rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK,
        )?;
        Ok(Self(Arc::new(fd)))
    }

    pub fn wake(&self) {
        let _ = rustix::io::write(&*self.0, &1u64.to_ne_bytes());
    }

    /// Waits until it is woken, `timeout` at most, and takes the waking,
    /// for whoever has no loop of the compositor's to wait in.
    pub fn wait(&self, timeout: std::time::Duration) {
        use rustix::event::{PollFd, PollFlags};
        let ts = rustix::time::Timespec {
            tv_sec: timeout.as_secs() as i64,
            tv_nsec: timeout.subsec_nanos() as i64,
        };
        let mut fds = [PollFd::new(&*self.0, PollFlags::IN)];
        let _ = rustix::event::poll(&mut fds, Some(&ts));
        let mut buf = [0u8; 8];
        let _ = rustix::io::read(&*self.0, &mut buf);
    }

    /// What the loop polls to be woken.
    pub fn fd(&self) -> std::os::fd::BorrowedFd<'_> {
        use std::os::fd::AsFd;
        self.0.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reactive::{Scope, effect, flush, signal};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    /// Runs what is posted until `done` says so, as the loop would.
    fn pump(done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < until, "nothing came");
            run_posted();
            crate::task::run(Instant::now());
            flush();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn posts_run_on_the_ui_thread() {
        let ui = std::thread::current().id();
        let seen = signal(None);
        let remote = seen.remote();
        let d = UiDispatcher::current();
        std::thread::spawn(move || {
            d.post(move || assert_eq!(std::thread::current().id(), ui));
            remote.set(Some(42));
        });
        pump(|| seen.get().is_some());
        assert_eq!(seen.get(), Some(42));
    }

    #[test]
    fn a_remote_set_is_followed() {
        let n = signal(0);
        let followed = Rc::new(Cell::new(0));
        let f = followed.clone();
        effect(move || f.set(n.get()));
        let remote = n.remote();
        std::thread::spawn(move || remote.update(|n| *n += 5));
        pump(|| followed.get() == 5);
    }

    #[test]
    fn background_work_comes_back() {
        let result = signal(String::new());
        background(
            || (1..=10).sum::<u32>(),
            move |sum| result.set(format!("sum {sum}")),
        );
        pump(|| !result.get().is_empty());
        assert_eq!(result.get(), "sum 55");
    }

    #[test]
    fn background_work_for_a_view_that_closed_is_dropped() {
        let called = Rc::new(Cell::new(false));
        let c = called.clone();
        let scope = Scope::new();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        scope.run(|| {
            background(move || rx.recv().ok(), move |_| c.set(true));
        });
        scope.dispose();
        tx.send(()).unwrap();
        // Its result comes, and is let go of.
        pump(|| crate::task::deadline().is_none());
        std::thread::sleep(Duration::from_millis(20));
        run_posted();
        crate::task::run(Instant::now());
        assert!(!called.get());
    }

    #[test]
    fn a_panic_in_the_work_is_not_followed() {
        let called = Rc::new(Cell::new(false));
        let c = called.clone();
        let t0 = Instant::now();
        background(|| -> u32 { panic!("on purpose") }, move |_| c.set(true));
        pump(|| t0.elapsed() > Duration::from_millis(50));
        assert!(!called.get());
    }

    #[test]
    fn posting_wakes_the_loop() {
        let waker = Waker::new().unwrap();
        set_waker(waker.clone());
        let fd = waker.fd();
        let mut buf = [0u8; 8];
        // What set_waker wakes for, then what a post does.
        assert!(rustix::io::read(fd, &mut buf).is_ok());
        let d = UiDispatcher::current();
        std::thread::spawn(move || d.post(|| {})).join().unwrap();
        assert!(rustix::io::read(fd, &mut buf).is_ok(), "the post woke it");
        assert!(run_posted());
    }
}

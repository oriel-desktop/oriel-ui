//! Async on the UI thread: `spawn_local` runs a future there, and what it
//! awaits wakes it up again.
//!
//! The executor is the loop's own: at the start of each pass it fires the
//! timers that are due, then polls each task that was woken, once, before
//! it flushes and draws, so that what a task changed is followed and shown
//! in the same pass. A task is never polled in the middle of a handler or
//! an effect. Its waker is `Send`: woken from another thread, it posts the
//! wake through the thread's `UiDispatcher`, which wakes the loop.
//!
//! A task belongs to the scope it was spawned in, and runs in it: what it
//! makes lives as long as that scope. When the scope is disposed (the view
//! it was for closed), the future is dropped where it is waiting, which is
//! how tasks are cancelled; its `Task` handle then says `Cancelled`.
//! Dropping the handle lets the task go on.
//!
//! What it can await, besides other futures: timers (`sleep`, `timeout`,
//! `interval`), work on another thread (`unblock`), a condition on signals
//! (`until`) and the next frame (`next_frame`). There is no reactor for
//! files or sockets: futures of the async-io family (smol's) drive their
//! own and wake through the waker, so they work as they are; tokio's need a
//! tokio runtime, best run on a thread of its own and awaited through
//! `unblock` or a channel.

use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use crate::dispatch::UiDispatcher;
use crate::reactive::{Scope, effect, on_cleanup, untrack};

type Boxed = Pin<Box<dyn Future<Output = ()>>>;

/// A task the executor keeps.
struct Slot {
    /// Taken out while it is polled.
    future: Option<Boxed>,
    /// The scope it was spawned in, which it is polled in.
    owner: Scope,
    /// A scope inside that one, only for being told when that goes; it goes
    /// when the task ends.
    scope: Scope,
    waker: Waker,
    /// It is in the ready queue.
    queued: bool,
    /// Tells its handle it will not finish.
    fail: Box<dyn Fn(TaskError)>,
}

/// A timer's entry: set when it fires, with whom to wake.
struct Timer {
    fired: Rc<Cell<bool>>,
    waker: Waker,
}

#[derive(Default)]
struct Executor {
    tasks: RefCell<HashMap<u64, Slot>>,
    ready: RefCell<VecDeque<u64>>,
    next: Cell<u64>,
    /// When timers are due, soonest first; an entry whose timer was dropped
    /// is skipped when it comes up.
    due: RefCell<BinaryHeap<Reverse<(Instant, u64)>>>,
    timers: RefCell<HashMap<u64, Timer>>,
    /// Waiting for the next frame.
    frame: RefCell<Vec<(Rc<Cell<bool>>, Waker)>>,
}

thread_local! {
    static EXEC: Executor = Executor::default();
}

fn next_id() -> u64 {
    EXEC.with(|e| {
        let id = e.next.get();
        e.next.set(id + 1);
        id
    })
}

/// Why a task did not give its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskError {
    /// Cancelled with `Task::cancel`, or its scope was disposed.
    Cancelled,
    /// It panicked (what it panicked with was logged).
    Panicked,
}

impl std::fmt::Display for TaskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            TaskError::Cancelled => "the task was cancelled",
            TaskError::Panicked => "the task panicked",
        })
    }
}

impl std::error::Error for TaskError {}

struct Join<T> {
    result: Option<Result<T, TaskError>>,
    /// The handle's waker, if something awaits it.
    waiter: Option<Waker>,
    finished: bool,
}

fn complete<T>(join: &RefCell<Join<T>>, result: Result<T, TaskError>) {
    let waiter = {
        let mut j = join.borrow_mut();
        if j.finished {
            return;
        }
        j.finished = true;
        j.result = Some(result);
        j.waiter.take()
    };
    if let Some(w) = waiter {
        w.wake();
    }
}

/// A spawned task: await it for what it returns.
pub struct Task<T> {
    id: u64,
    join: Rc<RefCell<Join<T>>>,
}

impl<T> Task<T> {
    /// Drops the future where it is waiting; awaiting the handle then gives
    /// `Cancelled`. Nothing happens if it has finished.
    pub fn cancel(&self) {
        if let Some(slot) = take(self.id, TaskError::Cancelled) {
            slot.scope.dispose();
        }
    }

    /// It finished: with its result, cancelled, or panicked.
    pub fn is_finished(&self) -> bool {
        self.join.borrow().finished
    }

    /// Lets it go on without a handle (as dropping the handle does).
    pub fn detach(self) {}
}

impl<T> Future for Task<T> {
    type Output = Result<T, TaskError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut j = self.join.borrow_mut();
        match j.result.take() {
            Some(r) => Poll::Ready(r),
            None if j.finished => Poll::Ready(Err(TaskError::Cancelled)),
            None => {
                j.waiter = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

struct TaskWaker {
    id: u64,
    thread: ThreadId,
    dispatcher: UiDispatcher,
}

impl Wake for TaskWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let id = self.id;
        if std::thread::current().id() == self.thread {
            schedule(id);
        } else {
            self.dispatcher.post(move || schedule(id));
        }
    }
}

/// Puts a task in the ready queue, unless it is there or gone.
fn schedule(id: u64) {
    let _ = EXEC.try_with(|e| {
        if let Some(slot) = e.tasks.borrow_mut().get_mut(&id)
            && !slot.queued
        {
            slot.queued = true;
            e.ready.borrow_mut().push_back(id);
        }
    });
}

/// Takes a task out of the executor, telling its handle why it will not
/// finish; its future (unless being polled) and scope are the caller's.
fn take(id: u64, why: TaskError) -> Option<Slot> {
    let slot = EXEC
        .try_with(|e| e.tasks.borrow_mut().remove(&id))
        .ok()
        .flatten()?;
    (slot.fail)(why);
    Some(slot)
}

/// Runs `future` on the UI thread, from the loop's next pass. It belongs to
/// the current scope and is dropped when that is disposed.
pub fn spawn_local<T: 'static>(future: impl Future<Output = T> + 'static) -> Task<T> {
    let id = next_id();
    let join = Rc::new(RefCell::new(Join {
        result: None,
        waiter: None,
        finished: false,
    }));
    let done = join.clone();
    let failed = join.clone();
    let wrapped: Boxed = Box::pin(async move {
        let v = future.await;
        complete(&done, Ok(v));
    });
    let owner = Scope::current();
    let scope = Scope::new();
    // Disposed with the scope it was spawned in: the future goes.
    scope.run(|| on_cleanup(move || drop(take(id, TaskError::Cancelled))));
    let waker = Waker::from(Arc::new(TaskWaker {
        id,
        thread: std::thread::current().id(),
        dispatcher: UiDispatcher::current(),
    }));
    EXEC.with(|e| {
        e.tasks.borrow_mut().insert(
            id,
            Slot {
                future: Some(wrapped),
                owner,
                scope,
                waker,
                queued: true,
                fail: Box::new(move |why| complete(&failed, Err(why))),
            },
        );
        e.ready.borrow_mut().push_back(id);
    });
    Task { id, join }
}

/// Fires the timers due at `now`, then polls each task that is ready, once.
pub(crate) fn run(now: Instant) {
    fire_timers(now);
    let ready: Vec<u64> = EXEC.with(|e| e.ready.borrow_mut().drain(..).collect());
    for id in ready {
        let Some((mut future, owner, waker)) = EXEC.with(|e| {
            let mut tasks = e.tasks.borrow_mut();
            let slot = tasks.get_mut(&id)?;
            slot.queued = false;
            Some((slot.future.take()?, slot.owner, slot.waker.clone()))
        }) else {
            continue;
        };
        let mut cx = Context::from_waker(&waker);
        let polled = catch_unwind(AssertUnwindSafe(|| {
            if owner.is_alive() {
                owner.run(|| future.as_mut().poll(&mut cx))
            } else {
                Poll::Ready(())
            }
        }));
        match polled {
            Ok(Poll::Pending) => {
                // Put back, unless it was cancelled while it ran (then it is dropped here).
                let back = EXEC.with(|e| match e.tasks.borrow_mut().get_mut(&id) {
                    Some(slot) => {
                        slot.future = Some(future);
                        None
                    }
                    None => Some(future),
                });
                drop(back);
            }
            Ok(Poll::Ready(())) => {
                drop(future);
                if let Some(slot) = EXEC.with(|e| e.tasks.borrow_mut().remove(&id)) {
                    slot.scope.dispose();
                }
            }
            Err(panic) => {
                let what = panic
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_default();
                log::error!("a task panicked: {what}");
                drop(future);
                if let Some(slot) = take(id, TaskError::Panicked) {
                    slot.scope.dispose();
                }
            }
        }
    }
}

/// When the loop should come back for the executor: now if a task is
/// ready, else when the soonest timer is due.
pub(crate) fn deadline() -> Option<Instant> {
    EXEC.with(|e| {
        if !e.ready.borrow().is_empty() {
            return Some(crate::time::now());
        }
        let timers = e.timers.borrow();
        let mut due = e.due.borrow_mut();
        while let Some(&Reverse((at, seq))) = due.peek() {
            if timers.contains_key(&seq) {
                return Some(at);
            }
            due.pop();
        }
        None
    })
}

fn fire_timers(now: Instant) {
    let fired: Vec<Waker> = EXEC.with(|e| {
        let mut out = Vec::new();
        let mut due = e.due.borrow_mut();
        let mut timers = e.timers.borrow_mut();
        while let Some(&Reverse((at, seq))) = due.peek() {
            if at > now {
                break;
            }
            due.pop();
            if let Some(t) = timers.remove(&seq) {
                t.fired.set(true);
                out.push(t.waker);
            }
        }
        out
    });
    fired.into_iter().for_each(Waker::wake);
}

/// Something waits for the next frame: the loop goes on at the frames' pace.
pub(crate) fn wants_frame() -> bool {
    EXEC.with(|e| !e.frame.borrow().is_empty())
}

/// A frame began: what waited for it goes on.
pub(crate) fn frame() {
    let waiting = EXEC.with(|e| std::mem::take(&mut *e.frame.borrow_mut()));
    for (fired, waker) in waiting {
        fired.set(true);
        waker.wake();
    }
}

/// Resolves once `at` has come: a timer of the loop's.
pub struct Sleep {
    at: Instant,
    /// Its entry, once polled.
    seq: Option<u64>,
    fired: Rc<Cell<bool>>,
}

/// Waits `d`.
pub fn sleep(d: Duration) -> Sleep {
    sleep_until(crate::time::now() + d)
}

/// Waits until `at`.
pub fn sleep_until(at: Instant) -> Sleep {
    Sleep {
        at,
        seq: None,
        fired: Rc::new(Cell::new(false)),
    }
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.fired.get() {
            return Poll::Ready(());
        }
        let seq = *self.seq.get_or_insert_with(next_id);
        let (at, fired, waker) = (self.at, self.fired.clone(), cx.waker().clone());
        EXEC.with(|e| {
            let mut timers = e.timers.borrow_mut();
            if timers.insert(seq, Timer { fired, waker }).is_none() {
                e.due.borrow_mut().push(Reverse((at, seq)));
            }
        });
        Poll::Pending
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        if let Some(seq) = self.seq {
            let _ = EXEC.try_with(|e| e.timers.borrow_mut().remove(&seq));
        }
    }
}

/// `timeout` ran out before its future finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elapsed;

impl std::fmt::Display for Elapsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("timed out")
    }
}

impl std::error::Error for Elapsed {}

/// A future given a time to finish in.
pub struct Timeout<F> {
    future: Pin<Box<F>>,
    sleep: Sleep,
}

/// What `future` gives, or `Elapsed` if it has not finished within `d`
/// (it is then dropped).
pub fn timeout<F: Future>(d: Duration, future: F) -> Timeout<F> {
    Timeout {
        future: Box::pin(future),
        sleep: sleep(d),
    }
}

impl<F: Future> Future for Timeout<F> {
    type Output = Result<F::Output, Elapsed>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Poll::Ready(v) = self.future.as_mut().poll(cx) {
            return Poll::Ready(Ok(v));
        }
        match Pin::new(&mut self.sleep).poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(Elapsed)),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Ticks every `period`, from one period from now: `interval.tick().await`.
/// Ticks missed (the task was busy) are not made up for.
pub struct Interval {
    next: Instant,
    period: Duration,
}

pub fn interval(period: Duration) -> Interval {
    Interval {
        next: crate::time::now() + period,
        period,
    }
}

impl Interval {
    /// Waits for the next tick; says when it was due.
    pub async fn tick(&mut self) -> Instant {
        let at = self.next;
        sleep_until(at).await;
        self.next = at + self.period;
        let now = crate::time::now();
        if self.next < now {
            self.next = now + self.period;
        }
        at
    }
}

struct Unblocked<R> {
    result: Option<std::thread::Result<R>>,
    waker: Option<Waker>,
}

/// Work done on a thread of its own, awaited on the UI thread.
pub struct Unblock<R> {
    shared: Arc<Mutex<Unblocked<R>>>,
}

/// Runs `work` on a thread of its own; awaiting this gives what it returns.
/// If it panics, the panic goes on in the task that awaits it.
pub fn unblock<R: Send + 'static>(work: impl FnOnce() -> R + Send + 'static) -> Unblock<R> {
    let shared = Arc::new(Mutex::new(Unblocked {
        result: None,
        waker: None,
    }));
    let theirs = shared.clone();
    std::thread::Builder::new()
        .name("oriel-ui-unblock".into())
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(work));
            let waker = {
                let mut s = theirs.lock().unwrap_or_else(|e| e.into_inner());
                s.result = Some(result);
                s.waker.take()
            };
            if let Some(w) = waker {
                w.wake();
            }
        })
        .expect("starting a thread for blocking work");
    Unblock { shared }
}

impl<R> Future for Unblock<R> {
    type Output = R;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<R> {
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        match s.result.take() {
            Some(Ok(r)) => Poll::Ready(r),
            Some(Err(panic)) => {
                drop(s);
                resume_unwind(panic)
            }
            None => {
                s.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

#[derive(Default)]
struct UntilState {
    met: bool,
    waker: Option<Waker>,
}

/// Resolves once `cond` (which reads signals) is true.
pub struct Until {
    cond: Option<Box<dyn Fn() -> bool>>,
    state: Rc<RefCell<UntilState>>,
    /// The scope of the effect that follows the condition.
    scope: Option<Scope>,
}

/// Waits until `cond`, which reads signals, is true: it is checked now and
/// whenever what it read changes.
pub fn until(cond: impl Fn() -> bool + 'static) -> Until {
    Until {
        cond: Some(Box::new(cond)),
        state: Rc::default(),
        scope: None,
    }
}

impl Future for Until {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        // A condition already true needs no effect to follow what it read,
        // and no wake that would poll the task again for nothing.
        if let Some(cond) = self.cond.take() {
            if untrack(&cond) {
                return Poll::Ready(());
            }
            let scope = Scope::new();
            let state = self.state.clone();
            scope.run(|| {
                effect(move || {
                    if cond() && !state.borrow().met {
                        let waker = {
                            let mut s = state.borrow_mut();
                            s.met = true;
                            s.waker.take()
                        };
                        if let Some(w) = waker {
                            w.wake();
                        }
                    }
                })
            });
            self.scope = Some(scope);
        }
        if !self.state.borrow().met {
            self.state.borrow_mut().waker = Some(cx.waker().clone());
        }
        if self.state.borrow().met {
            if let Some(s) = self.scope.take() {
                s.dispose();
            }
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

impl Drop for Until {
    fn drop(&mut self) {
        if let Some(s) = self.scope.take() {
            s.dispose();
        }
    }
}

/// Resolves at the start of the next frame.
pub struct NextFrame {
    fired: Option<Rc<Cell<bool>>>,
}

/// Waits for the next frame: the loop then goes on at the frames' pace, as
/// it does while something animates.
pub fn next_frame() -> NextFrame {
    NextFrame { fired: None }
}

impl Future for NextFrame {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if let Some(f) = &self.fired
            && f.get()
        {
            return Poll::Ready(());
        }
        let fired = self.fired.get_or_insert_with(Rc::default).clone();
        EXEC.with(|e| {
            let mut frame = e.frame.borrow_mut();
            frame.retain(|(f, _)| !Rc::ptr_eq(f, &fired));
            frame.push((fired, cx.waker().clone()));
        });
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::run_posted;
    use crate::reactive::{flush, signal};

    /// Passes of the loop, as it makes them, until `done` or five seconds.
    fn pump(done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < until, "it never came");
            run_posted();
            run(Instant::now());
            flush();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_task_runs_from_the_next_pass_and_gives_its_result() {
        let seen = signal(0);
        let task = spawn_local(async move {
            seen.set(1);
            7
        });
        assert_eq!(seen.get(), 0, "not polled at once");
        let out = Rc::new(Cell::new(None));
        let o = out.clone();
        spawn_local(async move { o.set(Some(task.await)) });
        pump(|| out.get().is_some());
        assert_eq!(seen.get(), 1);
        assert_eq!(out.get(), Some(Ok(7)));
    }

    #[test]
    fn timers_fire_in_order() {
        let order = Rc::new(RefCell::new(Vec::new()));
        let t0 = Instant::now();
        for (name, ms) in [("b", 20), ("a", 10), ("c", 30)] {
            let o = order.clone();
            spawn_local(async move {
                sleep_until(t0 + Duration::from_millis(ms)).await;
                o.borrow_mut().push(name);
            });
        }
        run(t0);
        assert_eq!(deadline(), Some(t0 + Duration::from_millis(10)));
        run(t0 + Duration::from_millis(15));
        run(t0 + Duration::from_millis(15));
        assert_eq!(*order.borrow(), ["a"]);
        run(t0 + Duration::from_millis(40));
        run(t0 + Duration::from_millis(40));
        assert_eq!(*order.borrow(), ["a", "b", "c"]);
        assert_eq!(deadline(), None);
    }

    #[test]
    fn disposing_the_scope_cancels() {
        let reached = Rc::new(Cell::new(false));
        let r = reached.clone();
        let scope = Scope::new();
        let task = scope.run(|| {
            spawn_local(async move {
                sleep(Duration::from_secs(3600)).await;
                r.set(true);
            })
        });
        run(Instant::now());
        assert!(!task.is_finished());
        scope.dispose();
        assert!(task.is_finished());
        let out = Rc::new(Cell::new(None));
        let o = out.clone();
        spawn_local(async move { o.set(Some(task.await)) });
        pump(|| out.get().is_some());
        assert_eq!(out.get(), Some(Err(TaskError::Cancelled)));
        assert!(!reached.get());
        assert_eq!(deadline(), None, "its timer went with it");
    }

    #[test]
    fn cancel_and_panic() {
        let before = Scope::current();
        let t = spawn_local(sleep(Duration::from_secs(3600)));
        t.cancel();
        assert!(t.is_finished());
        let p = spawn_local(async { panic!("on purpose") });
        let out = Rc::new(Cell::new(None));
        let o = out.clone();
        spawn_local(async move { o.set(Some(p.await)) });
        pump(|| out.get().is_some());
        assert_eq!(out.get(), Some(Err(TaskError::Panicked)));
        assert_eq!(
            Scope::current(),
            before,
            "what was current is back after the panic"
        );
    }

    #[test]
    fn unblock_comes_back() {
        let ui = std::thread::current().id();
        let out = Rc::new(Cell::new(0u64));
        let o = out.clone();
        spawn_local(async move {
            let (n, there) =
                unblock(|| ((1..=100u64).sum::<u64>(), std::thread::current().id())).await;
            assert_ne!(there, ui);
            assert_eq!(std::thread::current().id(), ui);
            o.set(n);
        });
        pump(|| out.get() != 0);
        assert_eq!(out.get(), 5050);
    }

    #[test]
    fn until_follows_signals() {
        let n = signal(0);
        let done = Rc::new(Cell::new(false));
        let d = done.clone();
        spawn_local(async move {
            until(move || n.get() >= 3).await;
            d.set(true);
        });
        run(Instant::now());
        n.set(2);
        flush();
        run(Instant::now());
        assert!(!done.get());
        n.set(3);
        flush();
        run(Instant::now());
        assert!(done.get());
    }

    #[test]
    fn until_already_true_does_not_wake() {
        spawn_local(async move {
            until(|| true).await;
            next_frame().await;
        });
        run(Instant::now());
        assert!(wants_frame());
        // Nothing is left ready, so the loop waits for the frame.
        assert!(deadline().is_none());
    }

    #[test]
    fn timeout_and_interval() {
        let out = Rc::new(RefCell::new(Vec::new()));
        let o = out.clone();
        spawn_local(async move {
            let r = timeout(Duration::from_millis(5), sleep(Duration::from_secs(60))).await;
            o.borrow_mut().push(format!("{r:?}"));
            let r = timeout(Duration::from_secs(60), async { 1 }).await;
            o.borrow_mut().push(format!("{r:?}"));
            let mut every = interval(Duration::from_millis(2));
            for _ in 0..3 {
                every.tick().await;
            }
            o.borrow_mut().push("ticked".into());
        });
        pump(|| out.borrow().len() == 3);
        assert_eq!(*out.borrow(), ["Err(Elapsed)", "Ok(1)", "ticked"]);
    }

    #[test]
    fn next_frame_waits_for_one() {
        let frames = Rc::new(Cell::new(0));
        let f = frames.clone();
        spawn_local(async move {
            for _ in 0..2 {
                next_frame().await;
                f.set(f.get() + 1);
            }
        });
        run(Instant::now());
        assert!(wants_frame());
        assert_eq!(frames.get(), 0);
        frame();
        run(Instant::now());
        assert_eq!(frames.get(), 1);
        frame();
        run(Instant::now());
        assert_eq!(frames.get(), 2);
        assert!(!wants_frame());
    }
}

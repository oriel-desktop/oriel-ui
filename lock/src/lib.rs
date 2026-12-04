//! Locking the session (ext-session-lock), with what a view makes shown
//! on each screen: `lock_session(view)`, `unlock_session()`, and
//! `session_lock()` to follow where it is. For a program that is there
//! to lock, `App::lasting` keeps it running with no window open.
//!
//! The lock is the thread's: the manager is bound once
//! (`wayland::global`), and while a lock is held an effect on `outputs()`
//! opens a window on each screen there is, with a role of this crate's
//! (`SurfaceRole`) that makes its surface that screen's lock surface, and
//! closes the one of a screen that goes. A lock surface is configured
//! without the first empty commit other roles make, and acknowledged as
//! soon as told, so that the next picture is of that size.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use oriel_ui::wayland::protocols::ext_session_lock_v1::client::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1},
    ext_session_lock_v1::{self, ExtSessionLockV1},
};
use oriel_ui::wayland::protocols::wayland::client::wl_surface::WlSurface;
use oriel_ui::wayland::{Listener, SurfaceRole, configured, global, listen_as};
use oriel_ui::{
    El, Error, Output, Scope, Signal, Window, WindowRef, effect, on_cleanup, open_window, outputs,
    signal,
};

/// Where the session lock this program asks for is (`lock_session`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionLock {
    /// Not asked for, or let go of.
    #[default]
    Off,
    /// Asked for: the compositor has not said yet.
    Asked,
    /// The session is locked: nothing of it is to be seen on any screen
    /// but what the lock surfaces show, and only they get input.
    Locked,
    /// The compositor would not lock it (another program holds the lock),
    /// or took the lock back.
    Refused,
}

/// The lock held: the compositor's object, whether it said it holds, and
/// the scope of what follows the screens, which closes their windows
/// when disposed of.
struct Held {
    lock: ExtSessionLockV1,
    locked: Rc<Cell<bool>>,
    scope: Scope,
}

thread_local! {
    static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
    static STATE: OnceCell<Signal<SessionLock>> = const { OnceCell::new() };
    /// Each screen's lock surface, by its window.
    static SURFACES: RefCell<HashMap<WindowRef, (ExtSessionLockSurfaceV1, Listener)>> =
        RefCell::default();
}

fn state() -> Signal<SessionLock> {
    STATE.with(|s| *s.get_or_init(|| Scope::root().run(|| signal(SessionLock::Off))))
}

/// Where the lock `lock_session` asked for is, followed as a signal is.
pub fn session_lock() -> SessionLock {
    state().get()
}

/// Asks the compositor to lock the session, showing on each screen what
/// `view` makes for it, as big as the screen, with nothing under it; a
/// screen that comes while it is locked gets one too, and one that goes
/// takes its own with it. Each is a window as far as the view knows
/// (`current_window`, its `state`), and has the keyboard as the
/// compositor gives it. It holds until `unlock_session`, or the program
/// ends: a program that ends, or `quit`s, leaves the session locked.
/// Nothing, while a lock is asked for already. Followed by `session_lock()`.
pub fn lock_session(view: impl Fn(Output) -> El + 'static) {
    if HELD.with(|h| h.borrow().is_some()) {
        return;
    }
    let manager: Option<ExtSessionLockManagerV1> = global(1).get_untracked();
    let Some(manager) = manager else {
        log::error!("the compositor has no ext-session-lock: the session is not locked");
        state().set(SessionLock::Refused);
        return;
    };
    let lock = manager.lock();
    let locked = Rc::new(Cell::new(false));
    state().set(SessionLock::Asked);
    let scope = Scope::root().run(Scope::new);
    let view = Rc::new(view);
    let l = locked.clone();
    scope.run(|| {
        listen_as(&lock, ext_session_lock_v1::decode, move |e| match e {
            ext_session_lock_v1::Event::Locked => {
                l.set(true);
                state().set(SessionLock::Locked);
            }
            // Over: given up as it has to be, locked or not.
            ext_session_lock_v1::Event::Finished => {
                let now = match state().get_untracked() {
                    SessionLock::Locked => SessionLock::Off,
                    _ => SessionLock::Refused,
                };
                let_go(now);
            }
        });
        // A lock surface on each screen there is, and none on one gone.
        let shown: Rc<RefCell<Vec<(String, WindowRef)>>> = Rc::default();
        let s = shown.clone();
        effect(move || {
            let outputs = outputs();
            let mut shown = s.borrow_mut();
            shown.retain(|(name, key)| {
                let there = outputs.iter().any(|o| o.name == *name);
                if !there {
                    key.close();
                }
                there
            });
            for o in outputs {
                if shown.iter().any(|(name, _)| *name == o.name) {
                    continue;
                }
                let (view, name) = (view.clone(), o.name.clone());
                let window = Window::with_role(Role(name.clone())).size(0.0, 0.0);
                shown.push((name, open_window(window, move || view(o))));
            }
        });
        on_cleanup(move || {
            for (_, key) in shown.borrow_mut().drain(..) {
                key.close();
            }
        });
    });
    HELD.with(|h| {
        *h.borrow_mut() = Some(Held {
            lock,
            locked,
            scope,
        })
    });
}

/// Unlocks the session this program locked, or gives up the lock it
/// asked for, closing what the screens showed of it.
pub fn unlock_session() {
    let_go(SessionLock::Off);
}

/// Lets the lock go, unlocking if the compositor said it held, and closes
/// what the screens showed of it; the lock is then as `now` says.
fn let_go(now: SessionLock) {
    let Some(held) = HELD.with(|h| h.borrow_mut().take()) else {
        return;
    };
    if held.locked.get() {
        held.lock.unlock_and_destroy();
    } else {
        held.lock.destroy();
    }
    held.scope.dispose();
    state().set(now);
}

/// The role of what one screen, by name, shows while the session is locked.
struct Role(String);

impl SurfaceRole for Role {
    fn give(&self, surface: &WlSurface, window: WindowRef) -> oriel_ui::Result<()> {
        let lock = HELD.with(|h| h.borrow().as_ref().map(|h| h.lock.clone()));
        let lock = lock.ok_or_else(|| Error::Missing("the session is not being locked".into()))?;
        let screen = outputs().into_iter().find(|o| o.name == self.0);
        let output = screen.and_then(|s| s.wl_output().cloned());
        let output =
            output.ok_or_else(|| Error::Missing(format!("there is no screen {:?}", self.0)))?;
        let ls = lock.get_lock_surface(surface, &output);
        let (me, surface) = (ls.clone(), surface.clone());
        let listener = listen_as(&ls, ext_session_lock_surface_v1::decode, move |e| {
            let ext_session_lock_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } = e;
            // Acknowledged here, the next picture is of this size: it is
            // drawn at the size told now.
            me.ack_configure(serial);
            configured(&surface, width, height);
        });
        SURFACES.with(|s| s.borrow_mut().insert(window, (ls, listener)));
        Ok(())
    }

    fn commits_first(&self) -> bool {
        false
    }

    fn gone(&self, window: WindowRef) {
        if let Some((ls, listener)) = SURFACES.with(|s| s.borrow_mut().remove(&window)) {
            listener.stop();
            ls.destroy();
        }
    }
}

//! What a crate outside the library speaks Wayland with: the library's
//! own connection, so that what it makes (a capture of a window, a
//! subsurface under one of the library's surfaces) is of the same client
//! and is read and sent by the same loop.
//!
//! Everything here is the thread's: the connection, the registry and what
//! it offers are kept when `App::run` connects, and dropped when it ends.
//! An event for an object something `listen`s to is handed to it as it is
//! read, before the library would look at it, so the order of events is
//! the order they came in, and an object the compositor makes in an event
//! can be listened to before any event of its own is read. What is asked
//! of the compositor, here or in a listener, goes with the loop's next
//! sending. Listeners and hooks only reach what is the thread's (signals,
//! these functions, textures), never the loop, so they may be called
//! while it is in the middle of reading or committing.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;

use protocols::wayland::client::{wl_registry, wl_surface::WlSurface};
use wire::{Connection, ConnectionError, Proxy, ProxyType, RawEvent};

use crate::reactive::{Memo, Scope, Signal, memo, on_cleanup, signal};
use crate::tree::{self, NodeId};
use crate::{NodeRef, WindowRef};

/// One global the compositor offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Global {
    pub name: u32,
    pub interface: String,
    pub version: u32,
}

type Listen = Box<dyn FnMut(&RawEvent)>;
type HookFn = Box<dyn FnMut()>;

#[derive(Default)]
struct Ext {
    conn: Option<Connection>,
    registry: Option<wl_registry::WlRegistry>,
    /// By object: which listener (to tell one put back from one that
    /// replaced it), and the listener, taken out while it is called.
    listeners: HashMap<Proxy, (u64, Option<Listen>)>,
    /// By surface, in the order they were made.
    hooks: Vec<(WlSurface, u64, Option<HookFn>)>,
    next: u64,
}

/// A library surface: the root drawn in it, the window it is if it is
/// one (not a popup or a drag's picture), and the surface.
#[derive(Clone, PartialEq)]
struct Drawn {
    root: NodeId,
    window: Option<WindowRef>,
    surface: WlSurface,
}

thread_local! {
    static EXT: RefCell<Ext> = RefCell::new(Ext::default());
    /// The library's surfaces now, made in the thread's own scope.
    static SURFACES: OnceCell<Signal<Vec<Drawn>>> = const { OnceCell::new() };
    /// What the compositor offers now, made there too.
    static GLOBALS: OnceCell<Signal<Vec<Global>>> = const { OnceCell::new() };
    /// What `global` bound, by interface: a `Memo<Option<T>>` each.
    static BOUND: RefCell<HashMap<&'static str, Box<dyn std::any::Any>>> = RefCell::default();
}

fn offered() -> Signal<Vec<Global>> {
    GLOBALS.with(|g| *g.get_or_init(|| Scope::root().run(|| signal(Vec::new()))))
}

fn surfaces() -> Signal<Vec<Drawn>> {
    SURFACES.with(|s| *s.get_or_init(|| Scope::root().run(|| signal(Vec::new()))))
}

/// The connection to the compositor, while the app runs.
pub fn connection() -> Option<Connection> {
    EXT.with(|e| e.borrow().conn.clone())
}

/// The globals the compositor offers now, followed: those that come and
/// go while the app runs (a screen, a seat) are added and taken away, and
/// there are none while it does not run.
pub fn globals() -> Vec<Global> {
    offered().get()
}

/// Binds the first global of `T`'s interface the compositor offers, at
/// `version` or the one it offers if that is lower; `None` while the app
/// does not run or the compositor has none. Where there may be several
/// (screens, seats), each is bound by itself: `Global::bind`.
pub fn bind<T: ProxyType>(version: u32) -> Option<T> {
    let wanted = T::interface().name;
    let global =
        offered().with_untracked(|all| all.iter().find(|g| g.interface == wanted).cloned());
    global?.bind(version)
}

impl Global {
    /// Binds this one, at `version` or the one it is offered at if that
    /// is lower; `None` while the app does not run, or if it is not of
    /// `T`'s interface. One the compositor has since taken away is bound
    /// all the same, and the compositor says what becomes of that.
    pub fn bind<T: ProxyType>(&self, version: u32) -> Option<T> {
        if self.interface != T::interface().name {
            return None;
        }
        EXT.with(|e| {
            let e = e.borrow();
            Some(
                e.registry
                    .as_ref()?
                    .bind(self.name, version.min(self.version)),
            )
        })
    }
}

/// The first global of `T`'s interface, bound once for the thread while
/// the compositor offers it, and followed: `None` while it offers none
/// (and while the app does not run), bound again when it offers another
/// (the app connecting again). For a crate's managers and shells, which
/// a program needs one of however many surfaces use it; the `version` of
/// the first to ask is the one bound. One taken away is not destroyed,
/// since what destroys it differs by interface.
pub fn global<T: ProxyType + PartialEq>(version: u32) -> Memo<Option<T>> {
    let name = T::interface().name;
    BOUND.with(|b| {
        if let Some(m) = b.borrow().get(name) {
            return *m
                .downcast_ref::<Memo<Option<T>>>()
                .expect("one type for an interface");
        }
        let m = Scope::root().run(|| {
            let all = offered();
            let found = memo(move || all.with(|a| a.iter().find(|g| g.interface == name).cloned()));
            memo(move || found.get()?.bind(version))
        });
        b.borrow_mut().insert(name, Box::new(m));
        m
    })
}

/// What `listen` gives: the listener is there until this is stopped or
/// the scope it was made in is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listener(u64);

/// Hands every event of `object` to `f`, decoded by `decode`, the
/// function of that name in the module of the object's interface
/// (`listen_as(&callback, wl_callback::decode, |event| …)`), so `f` is
/// given that interface's own `Event`. As `listen` otherwise, which it is
/// made of; an event that cannot be decoded is logged and left out.
pub fn listen_as<T: ProxyType, E>(
    object: &T,
    decode: impl Fn(&RawEvent) -> Result<E, ConnectionError> + 'static,
    mut f: impl FnMut(E) + 'static,
) -> Listener {
    listen(object, move |raw| match decode(raw) {
        Ok(event) => f(event),
        Err(e) => log::warn!("an event of {}: {e}", T::interface().name),
    })
}

/// Hands every event of `object` to `f`, as it is read, instead of the
/// library: one listener an object, so a second replaces the first. For
/// objects of a crate's own (a capture session, a buffer it made, a
/// callback), not the library's. `f` is given the event as it came, for
/// what `listen_as` cannot say (one listener for objects of several
/// interfaces, decoded with the `Event` enum of the whole protocol,
/// `protocols::…::client::Event::decode`).
pub fn listen(object: &impl ProxyType, f: impl FnMut(&RawEvent) + 'static) -> Listener {
    let proxy = object.proxy().clone();
    let id = EXT.with(|e| {
        let mut e = e.borrow_mut();
        e.next += 1;
        let id = e.next;
        e.listeners.insert(proxy.clone(), (id, Some(Box::new(f))));
        id
    });
    on_cleanup(move || stop_listening(&proxy, id));
    Listener(id)
}

impl Listener {
    /// Takes the listener away; its object's events go to the library
    /// again, which ignores them.
    pub fn stop(self) {
        EXT.with(|e| {
            e.borrow_mut().listeners.retain(|_, (id, _)| *id != self.0);
        });
    }
}

fn stop_listening(proxy: &Proxy, id: u64) {
    // As the thread ends, there is nothing left to stop.
    let _ = EXT.try_with(|e| {
        let mut e = e.borrow_mut();
        if e.listeners.get(proxy).is_some_and(|(i, _)| *i == id) {
            e.listeners.remove(proxy);
        }
    });
}

/// Gives `raw` to its object's listener, if it has one; says whether it had.
pub(crate) fn deliver(raw: &RawEvent) -> bool {
    let taken = EXT.with(|e| {
        let mut e = e.borrow_mut();
        let (id, f) = e.listeners.get_mut(raw.proxy())?;
        Some((*id, f.take()))
    });
    let Some((id, f)) = taken else {
        return false;
    };
    // Called by itself, it is not there to be called again.
    let Some(mut f) = f else {
        return true;
    };
    f(raw);
    EXT.with(|e| {
        if let Some((i, slot)) = e.borrow_mut().listeners.get_mut(raw.proxy())
            && *i == id
        {
            *slot = Some(f);
        }
    });
    true
}

/// What `before_commit` gives: the hook is there until this is stopped or
/// the scope it was made in is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hook(u64);

/// Calls `f` just before the library commits a picture to `surface` (one
/// of its own: `WindowRef::surface`, `NodeRef::surface`), so that what it
/// asks of a subsurface there (`set_position`, a viewport) takes effect
/// with the frame that laid it out: a `NodeRef::shown` read in it is that
/// frame's. Hooks of one surface are called in the order they were made.
pub fn before_commit(surface: &WlSurface, f: impl FnMut() + 'static) -> Hook {
    let id = EXT.with(|e| {
        let mut e = e.borrow_mut();
        e.next += 1;
        let id = e.next;
        e.hooks.push((surface.clone(), id, Some(Box::new(f))));
        id
    });
    let hook = Hook(id);
    on_cleanup(move || {
        let _ = EXT.try_with(|e| e.borrow_mut().hooks.retain(|(_, i, _)| *i != id));
    });
    hook
}

impl Hook {
    pub fn stop(self) {
        EXT.with(|e| e.borrow_mut().hooks.retain(|(_, i, _)| *i != self.0));
    }
}

/// Calls the hooks of `surface`, which is about to be committed.
pub(crate) fn run_hooks(surface: &WlSurface) {
    let ids: Vec<u64> = EXT.with(|e| {
        let e = e.borrow();
        e.hooks
            .iter()
            .filter(|(s, ..)| s == surface)
            .map(|(_, id, _)| *id)
            .collect()
    });
    for id in ids {
        let f = EXT.with(|e| {
            let mut e = e.borrow_mut();
            let (_, _, f) = e.hooks.iter_mut().find(|(_, i, _)| *i == id)?;
            f.take()
        });
        let Some(mut f) = f else { continue };
        f();
        EXT.with(|e| {
            if let Some((_, _, slot)) = e.borrow_mut().hooks.iter_mut().find(|(_, i, _)| *i == id) {
                *slot = Some(f);
            }
        });
    }
}

/// The app has connected: what the compositor offers, and what binds it.
pub(crate) fn connected(conn: Connection, registry: wl_registry::WlRegistry, globals: Vec<Global>) {
    EXT.with(|e| {
        let mut e = e.borrow_mut();
        e.conn = Some(conn);
        e.registry = Some(registry);
    });
    offered().set(globals);
}

/// The app has ended: the connection is not to be used any more.
pub(crate) fn disconnected() {
    let _ = EXT.try_with(|e| {
        let mut e = e.borrow_mut();
        e.conn = None;
        e.registry = None;
        e.listeners.clear();
        e.hooks.clear();
    });
    // As the thread ends, nobody follows them any more.
    let _ = GLOBALS.try_with(|g| g.get().map(|g| g.set(Vec::new())));
}

/// The compositor offers another global, or no longer offers one.
pub(crate) fn global_changed(added: Option<Global>, removed: Option<u32>) {
    offered().update(|all| {
        if let Some(name) = removed {
            all.retain(|g| g.name != name);
        }
        all.extend(added);
    });
}

/// A surface of the library's now shows `root`, in `window`'s.
pub(crate) fn surface_made(root: NodeId, window: Option<WindowRef>, surface: WlSurface) {
    surfaces().update(|s| {
        s.push(Drawn {
            root,
            window,
            surface,
        })
    });
}

/// The surface that showed `root` is gone.
pub(crate) fn surface_gone(root: NodeId) {
    surfaces().update(|s| s.retain(|s| s.root != root));
}

impl WindowRef {
    /// The window's surface, followed: `None` before it is made, after it
    /// is closed, and where there is no compositor (a `Session`).
    pub fn surface(self) -> Memo<Option<WlSurface>> {
        let all = surfaces();
        memo(move || {
            all.with(|s| {
                s.iter()
                    .find(|s| s.window == Some(self))
                    .map(|s| s.surface.clone())
            })
        })
    }
}

impl<K: crate::kind::Boxed> NodeRef<K> {
    /// The surface its element is drawn in, followed: its window's, or a
    /// popup's when it is in one. What is put under the element (a
    /// subsurface) goes under this.
    pub fn surface(self) -> Memo<Option<WlSurface>> {
        let all = surfaces();
        memo(move || {
            self.is_set();
            let root = self.id().and_then(|id| tree::with(|t| t.root_of(id)))?;
            all.with(|s| s.iter().find(|s| s.root == root).map(|s| s.surface.clone()))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use protocols::wayland::client::{Event, wl_callback, wl_display};

    use super::*;

    /// A callback made on `conn`, and the bytes of its `done` with `data`,
    /// as the compositor would send them.
    fn callback(conn: &Connection, data: u32) -> (wl_callback::WlCallback, Vec<u8>) {
        let display = wl_display::WlDisplay::from_proxy(conn.display());
        let cb = display.sync();
        let mut bytes = Vec::new();
        bytes.extend(cb.proxy().id().to_ne_bytes());
        // Twelve bytes long, opcode 0.
        bytes.extend((12u32 << 16).to_ne_bytes());
        bytes.extend(data.to_ne_bytes());
        (cb, bytes)
    }

    fn done(raw: &RawEvent) -> Option<u32> {
        match Event::decode(raw).ok()?? {
            Event::WlCallback(_, wl_callback::Event::Done { callback_data }) => Some(callback_data),
            _ => None,
        }
    }

    /// The next event `conn` has, after `bytes` came.
    fn read(conn: &Connection, bytes: &[u8]) -> RawEvent {
        conn.feed(bytes);
        conn.next_event().unwrap().expect("an event")
    }

    #[test]
    fn a_listened_object_s_events_go_to_its_listener_while_its_scope_is() {
        let conn = Connection::new();
        let (one, one_done) = callback(&conn, 7);
        let (two, two_done) = callback(&conn, 8);
        let got = Rc::new(Cell::new(0));
        let scope = Scope::new();
        let g = got.clone();
        scope.run(|| listen(&one, move |raw| g.set(done(raw).unwrap())));
        let g = got.clone();
        scope.run(|| listen(&two, move |raw| g.set(done(raw).unwrap())));
        assert!(deliver(&read(&conn, &one_done)));
        assert_eq!(got.get(), 7);
        scope.dispose();
        assert!(!deliver(&read(&conn, &two_done)), "the library's again");
        assert_eq!(got.get(), 7);
    }

    #[test]
    fn a_listener_is_given_its_object_s_own_events_decoded() {
        let conn = Connection::new();
        let (cb, bytes) = callback(&conn, 7);
        let got = Rc::new(Cell::new(0));
        let g = got.clone();
        listen_as(&cb, wl_callback::decode, move |event| match event {
            wl_callback::Event::Done { callback_data } => g.set(callback_data),
        });
        assert!(deliver(&read(&conn, &bytes)));
        assert_eq!(got.get(), 7);
    }

    #[test]
    fn a_listener_may_listen_again_and_be_replaced() {
        let conn = Connection::new();
        let (cb, bytes) = callback(&conn, 1);
        let (other, other_bytes) = callback(&conn, 2);
        let calls = Rc::new(Cell::new(0));
        let c = calls.clone();
        let o = other.clone();
        let first = listen(&cb, move |_| {
            c.set(c.get() + 1);
            // What a listener is given may make others to listen to.
            let c = c.clone();
            listen(&o, move |_| c.set(c.get() + 10));
        });
        assert!(deliver(&read(&conn, &bytes)));
        assert!(deliver(&read(&conn, &other_bytes)));
        assert_eq!(calls.get(), 11);

        // A second listener on one object replaces the first, which
        // stopping no longer touches.
        let (cb, bytes) = callback(&conn, 3);
        let c = calls.clone();
        listen(&cb, move |_| c.set(c.get() + 100));
        let c = calls.clone();
        listen(&cb, move |_| c.set(c.get() + 1000));
        first.stop();
        assert!(deliver(&read(&conn, &bytes)));
        assert_eq!(calls.get(), 1011);
    }

    #[test]
    fn hooks_are_called_in_order_until_stopped_or_their_scope_is_gone() {
        let conn = Connection::new();
        let surface = WlSurface::from_proxy(conn.display().create(WlSurface::interface(), 6));
        let order = Rc::new(RefCell::new(Vec::new()));
        let scope = Scope::new();
        let o = order.clone();
        let first = before_commit(&surface, move || o.borrow_mut().push(1));
        let o = order.clone();
        scope.run(|| before_commit(&surface, move || o.borrow_mut().push(2)));
        run_hooks(&surface);
        assert_eq!(*order.borrow(), [1, 2]);
        first.stop();
        run_hooks(&surface);
        assert_eq!(*order.borrow(), [1, 2, 2]);
        scope.dispose();
        run_hooks(&surface);
        assert_eq!(*order.borrow(), [1, 2, 2]);
    }

    #[test]
    fn globals_follow_the_registry_and_are_gone_with_the_app() {
        let conn = Connection::new();
        let display = wl_display::WlDisplay::from_proxy(conn.display());
        let global = |name, interface: &str| Global {
            name,
            interface: interface.into(),
            version: 6,
        };
        connected(
            conn.clone(),
            display.get_registry(),
            vec![global(1, "wl_compositor")],
        );
        global_changed(Some(global(2, "wl_shm")), None);
        global_changed(None, Some(1));
        assert_eq!(globals(), [global(2, "wl_shm")]);
        assert!(connection().is_some());
        assert!(bind::<protocols::wayland::client::wl_shm::WlShm>(1).is_some());
        assert!(bind::<protocols::wayland::client::wl_compositor::WlCompositor>(4).is_none());

        // What follows them is told as they come and go, and each of
        // several of one interface is bound by itself, as what it is.
        use protocols::wayland::client::{wl_output::WlOutput, wl_shm::WlShm};
        let outputs = memo(|| {
            let all = globals();
            let outputs = all.iter().filter(|g| g.interface == "wl_output");
            outputs.map(|g| g.name).collect::<Vec<_>>()
        });
        assert!(outputs.get().is_empty());
        global_changed(Some(global(3, "wl_output")), None);
        global_changed(Some(global(4, "wl_output")), None);
        assert_eq!(outputs.get(), [3, 4]);
        let second = globals().into_iter().find(|g| g.name == 4).unwrap();
        let bound: WlOutput = second.bind(9).unwrap();
        assert_eq!(bound.version(), 6, "no higher than it is offered at");
        assert!(second.bind::<WlShm>(1).is_none(), "not a wl_shm");
        global_changed(None, Some(3));
        assert_eq!(outputs.get(), [4]);
        disconnected();
        assert!(connection().is_none() && globals().is_empty());
    }
}

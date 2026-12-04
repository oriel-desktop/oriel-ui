//! The app: its windows and their popups, and the loop that runs them on
//! one thread.
//!
//! Each window's view runs once, in a scope of its own, when the app starts;
//! closing the window disposes of it. After that, the loop waits for input,
//! hands it to the window's `Ui` (which calls handlers), and then flushes:
//! effects follow what the handlers changed and change the tree, which marks
//! the roots they are under. A window is drawn when its root was marked (or
//! its hover or focus changed) and the compositor has shown its last frame;
//! nothing is drawn otherwise. While something animates, it is stepped at
//! the start of each pass, at the pace of the frames.
//!
//! Other threads post closures through a `UiDispatcher`, which wakes the
//! loop; what they posted runs at the start of the next pass, then the
//! tasks that were woken (or whose timers are due) are polled, before the
//! flush, so that what they changed is drawn in the same pass.
//!
//! A popup is a root of its own, which the tree makes while its signal is
//! true; it is shown in a surface of its own, opened when a frame of the
//! surface it belongs to first gives it (sized to its content) and closed
//! when one no longer does. What opens, places and closes them, and which
//! presses and keys are for them, is `popups.rs`.

mod popups;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::anim;
use crate::clipboard;
use crate::decor;
use crate::dispatch;
use crate::gpu::{self, Gpu, Renderer, Target};
use crate::image::Images;
use crate::reactive::{self, Scope, Signal, signal};
use crate::style::Color;
use crate::task;
use crate::text::{GlyphUpload, TextSystem};
use crate::tree::{self, PopupKind};
use crate::ui::{Fit, PopupRequest, Response, Ui};
use crate::view::{El, IntoValue, Placement, Value};
use crate::wayland::{Edge, Event, Output, Platform, SurfaceRole, WindowId};

/// What a window is opened with.
#[derive(Clone)]
pub struct Window {
    title: String,
    app_id: String,
    size: (f32, f32),
    min_size: (f32, f32),
    max_size: (f32, f32),
    on_close: Option<Rc<dyn Fn() -> bool>>,
    /// A role of a crate's own, in place of a window's.
    role: Option<Rc<dyn SurfaceRole>>,
    /// The window it is of, and whether it keeps that one from being used.
    parent: Option<(WindowRef, bool)>,
    /// What is under its view, when not the theme's background.
    background: Option<Rc<dyn Fn() -> Color>>,
    /// Its view draws its title bar itself.
    own_title_bar: bool,
}

impl Window {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            app_id: String::new(),
            size: (640.0, 480.0),
            min_size: (0.0, 0.0),
            max_size: (0.0, 0.0),
            on_close: None,
            role: None,
            parent: None,
            background: None,
            own_title_bar: false,
        }
    }

    /// A surface with `role`, a role of a crate's own (a layer surface, a
    /// lock surface: `wayland::SurfaceRole`), rather than a window: it has
    /// no title bar, edges or background of the library's, no parent and
    /// no `on_close`, and what a `WindowRef` does to windows does nothing
    /// to it. It is opened at `size` wherever the compositor leaves that to
    /// it; if the role cannot be given, it is not opened at all.
    pub fn with_role(role: impl SurfaceRole + 'static) -> Self {
        let mut w = Self::new(String::new());
        w.role = Some(Rc::new(role));
        w
    }

    /// The size it opens at (logical pixels), when the compositor leaves it to the window.
    pub fn size(mut self, w: f32, h: f32) -> Self {
        self.size = (w, h);
        self
    }

    /// The smallest the user may make it (logical pixels).
    pub fn min_size(mut self, w: f32, h: f32) -> Self {
        self.min_size = (w, h);
        self
    }

    /// The largest the user may make it (logical pixels; 0 is no limit).
    pub fn max_size(mut self, w: f32, h: f32) -> Self {
        self.max_size = (w, h);
        self
    }

    /// What the desktop knows the app by (its `.desktop` file's name).
    pub fn app_id(mut self, id: impl Into<String>) -> Self {
        self.app_id = id.into();
        self
    }

    /// A window of `parent`'s, which goes with it without keeping it from
    /// being used (a search box, a palette of tools): the compositor keeps
    /// it above `parent` and hides and shows it with it, and it closes when
    /// `parent` does, without its `on_close`. It is not opened at all if
    /// `parent` has closed by the time it would be. A surface with a role of
    /// a crate's own (`with_role`) can be a parent (only the compositor
    /// does not know of it then), but cannot have one.
    pub fn parent(mut self, parent: WindowRef) -> Self {
        assert!(self.role.is_none(), "a surface with a role has no parent");
        self.parent = Some((parent, false));
        self
    }

    /// A modal dialog of `parent`'s: a window of it, as `parent` says, that
    /// keeps it from being used until the dialog closes. The compositor is
    /// told (xdg-dialog), and oriel then gives the dialog the keyboard
    /// whenever `parent` would have it and makes it blink when `parent` is
    /// pressed; here, besides, what the pointer, fingers and keys do in
    /// `parent` and its popups is dropped, so that it holds on any
    /// compositor. When it closes the keyboard goes back to `parent`, where
    /// the focus is still on what had it.
    pub fn modal(self, parent: WindowRef) -> Self {
        let mut w = self.parent(parent);
        w.parent = Some((parent, true));
        w
    }

    /// What is under the window's view, in place of the theme's
    /// `background`: a color, or a signal or closure to follow.
    /// `Color::TRANSPARENT` leaves it to the view. A surface with a role of
    /// a crate's own has nothing under its view to begin with.
    pub fn background(mut self, c: impl IntoValue<Color>) -> Self {
        assert!(
            self.role.is_none(),
            "a surface with a role has no background"
        );
        self.background = Some(match c.into_value() {
            Value::Static(c) => Rc::new(move || c),
            Value::Dynamic(f) => Rc::from(f),
        });
        self
    }

    /// The window's view draws its title bar itself: the compositor is
    /// asked to draw none (xdg-decoration's client side), and none is put
    /// in here, where one would be put on a compositor that decorates no
    /// window. The edges that resize it are still put around the view
    /// (they show nothing), but nothing is put under it unless
    /// `background` says, so that the view draws the window's background,
    /// corners and shadow itself: its surface is bigger by the room the
    /// view's shadows draw in outside it, the window being the view's box
    /// (its geometry, and all that takes the pointer). A view drops its
    /// corners and shadow while maximized or fullscreen, and the room goes
    /// with them. What the bar does is the view's, through
    /// `current_window()`: `start_move` when dragged, `minimize`,
    /// `set_maximized`, `ask_close`. A compositor may decorate it all the
    /// same, which `WindowState::decorated` says, for the view to leave
    /// its own bar out then.
    pub fn own_title_bar(mut self) -> Self {
        assert!(
            self.role.is_none(),
            "a surface with a role has no title bar"
        );
        self.own_title_bar = true;
        self
    }

    /// Called when the user asks for the window to close (its close button,
    /// a shortcut of the desktop's); it closes only if this returns true. To
    /// ask first, return false and call `WindowRef::close` once answered.
    pub fn on_close(mut self, f: impl Fn() -> bool + 'static) -> Self {
        self.on_close = Some(Rc::new(f));
        self
    }
}

type View = Box<dyn FnOnce() -> El>;

/// The windows to open first, and `run`.
#[derive(Default)]
pub struct App {
    windows: Vec<(Window, View)>,
    /// It runs on with no window open, until `quit`.
    lasting: bool,
}

/// A window, open or about to be: what a handler closes or changes it by.
/// `Copy`, like a signal; what is asked of it is done at the start of the
/// loop's next pass, and nothing happens once it is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowRef(u32);

/// What a window is now, as the compositor last said.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WindowState {
    /// In logical pixels.
    pub size: (f32, f32),
    pub maximized: bool,
    pub fullscreen: bool,
    /// It has the keyboard, or is the window the user works in.
    pub active: bool,
    /// The compositor draws its title bar and edges.
    pub decorated: bool,
}

enum Request {
    Open(WindowRef, Box<Window>, View),
    Close(WindowRef),
    Title(WindowRef, String),
    Maximized(WindowRef, bool),
    Fullscreen(WindowRef, bool),
    Minimize(WindowRef),
    Move(WindowRef),
    Resize(WindowRef, Edge),
    AskClose(WindowRef),
    Redraw(WindowRef),
    Quit,
}

/// Windows as handlers know them: what they asked for, and each one's
/// scope and state, made when it is asked to open.
#[derive(Default)]
struct Windows {
    next: u32,
    requests: Vec<Request>,
    open: HashMap<WindowRef, (Scope, Signal<WindowState>)>,
    /// The window whose view is being made.
    building: Option<WindowRef>,
}

thread_local! {
    static WINDOWS: RefCell<Windows> = RefCell::default();
    static OUTPUTS: std::cell::Cell<Option<Signal<Vec<Output>>>> = const { std::cell::Cell::new(None) };
}

/// The screens, followed as a signal is: read in a memo, an effect or a
/// view's closure, what reads them runs again when one comes, goes or
/// changes. Empty until `App::run` has connected, and on a compositor that
/// tells of none.
pub fn outputs() -> Vec<Output> {
    outputs_signal().get()
}

fn outputs_signal() -> Signal<Vec<Output>> {
    OUTPUTS.with(|o| {
        o.get().unwrap_or_else(|| {
            let s = Scope::root().run(|| signal(Vec::new()));
            o.set(Some(s));
            s
        })
    })
}

fn ask(r: Request) {
    WINDOWS.with(|w| w.borrow_mut().requests.push(r));
}

/// Opens a window showing what `view` makes; its view is made at the start
/// of the loop's next pass, in a scope of its own that goes when it closes.
/// Windows share the thread's signals.
pub fn open_window<K: crate::kind::Kind>(
    window: Window,
    view: impl FnOnce() -> El<K> + 'static,
) -> WindowRef {
    let scope = Scope::root().run(Scope::new);
    let state = scope.run(|| signal(WindowState::default()));
    WINDOWS.with(|w| {
        let mut w = w.borrow_mut();
        w.next += 1;
        let r = WindowRef(w.next);
        w.open.insert(r, (scope, state));
        w.requests.push(Request::Open(
            r,
            Box::new(window),
            Box::new(move || view().any()),
        ));
        r
    })
}

/// The window whose view is being made, for that view (and the handlers
/// it makes) to close or change it by; `None` anywhere else.
pub fn current_window() -> Option<WindowRef> {
    WINDOWS.with(|w| w.borrow().building)
}

/// Runs `f`, which makes the view of window `key`, as that window's own:
/// `current_window` gives `key` meanwhile.
pub(crate) fn building<R>(key: WindowRef, f: impl FnOnce() -> R) -> R {
    let before = WINDOWS.with(|w| w.borrow_mut().building.replace(key));
    let made = f();
    WINDOWS.with(|w| w.borrow_mut().building = before);
    made
}

/// A window no compositor has, for a view shown without one (a
/// `Session`): it is open, in `scope`, and in the state given, until
/// `forget` takes it away. What is asked of it waits like any request.
pub(crate) fn made_up(scope: Scope, state: WindowState) -> WindowRef {
    let state = scope.run(|| signal(state));
    WINDOWS.with(|w| {
        let mut w = w.borrow_mut();
        w.next += 1;
        let r = WindowRef(w.next);
        w.open.insert(r, (scope, state));
        r
    })
}

/// Closes every window, which ends `App::run`.
pub fn quit() {
    ask(Request::Quit);
}

impl WindowRef {
    /// One no window is, for tests of what takes one.
    #[cfg(test)]
    pub(crate) fn test() -> WindowRef {
        WindowRef(u32::MAX)
    }

    /// Closes it, without asking its `on_close`.
    pub fn close(self) {
        ask(Request::Close(self));
    }

    pub fn set_title(self, title: impl Into<String>) {
        ask(Request::Title(self, title.into()));
    }

    /// Asks the compositor to maximize it, or to stop.
    pub fn set_maximized(self, on: bool) {
        ask(Request::Maximized(self, on));
    }

    pub fn set_fullscreen(self, on: bool) {
        ask(Request::Fullscreen(self, on));
    }

    /// Asks the compositor to hide it until the user brings it back.
    pub fn minimize(self) {
        ask(Request::Minimize(self));
    }

    /// Lets the user move it with the pointer pressed now: for a title bar
    /// of the program's own, from an `on_drag` when it starts.
    pub fn start_move(self) {
        ask(Request::Move(self));
    }

    /// Lets the user resize it by `edge` with the pointer pressed now.
    pub fn start_resize(self, edge: Edge) {
        ask(Request::Resize(self, edge));
    }

    /// Draws it again, and so commits its surface again, though nothing
    /// in its view changed: for what is said of the surface outside the
    /// library (`wayland::before_commit`) that should take effect now.
    pub fn redraw(self) {
        ask(Request::Redraw(self));
    }

    /// Closes it as the user asking would: if its `on_close` lets it.
    pub fn ask_close(self) {
        ask(Request::AskClose(self));
    }

    /// What it is now, followed as a signal is: its size and states change
    /// when the compositor configures it. All zero before it is first shown
    /// and after it closes.
    pub fn state(self) -> WindowState {
        let s = WINDOWS.with(|w| w.borrow().open.get(&self).map(|o| o.1));
        s.and_then(|s| s.try_with(|v| *v)).unwrap_or_default()
    }

    /// Says what a window made up (`made_up`) is now, as the compositor
    /// would of a real one.
    pub(crate) fn tell(self, change: impl FnOnce(&mut WindowState)) {
        let s = WINDOWS.with(|w| w.borrow().open.get(&self).map(|o| o.1));
        if let Some(s) = s {
            let mut now = s.get_untracked();
            change(&mut now);
            s.set_if_changed(now);
        }
    }

    /// Takes away a window made up; its scope is left to who made it.
    pub(crate) fn forget(self) {
        WINDOWS.with(|w| w.borrow_mut().open.remove(&self));
    }

    /// Whether it is open, or asked to open and not yet closed.
    pub fn is_open(self) -> bool {
        WINDOWS.with(|w| w.borrow().open.contains_key(&self))
    }
}

/// A window's own, as the loop keeps it.
struct Toplevel {
    key: WindowRef,
    /// Its view's scope, disposed of when it closes.
    scope: Scope,
    state: Signal<WindowState>,
    /// Whether it draws its own title bar and edges, and the title it shows.
    csd: Signal<bool>,
    title: Signal<String>,
    on_close: Option<Rc<dyn Fn() -> bool>>,
    /// A surface with a role of a crate's own: no window, and no `on_close`.
    given: bool,
    /// The window it is of, and whether it keeps that one from being used.
    parent: Option<(WindowRef, bool)>,
    /// Its view draws its title bar, and its surface has room around the
    /// window for the view's shadows (`Fit::Framed`).
    framed: bool,
}

enum Role {
    Window(Toplevel),
    Popup {
        /// The surface it belongs to (a window, or another popup).
        parent: WindowId,
        anchor: [i32; 4],
        placement: Placement,
        /// The size it was asked to be.
        size: (f32, f32),
        /// When it was asked to be that size, until it is drawn so.
        resized: Option<Instant>,
        kind: PopupKind,
    },
    /// The picture of what is dragged out of the app (`Give::icon`), in
    /// the scope it was made in, there until the drag is over.
    Icon(Scope),
}

struct Surface {
    id: WindowId,
    role: Role,
    ui: Ui,
    target: Option<Target>,
}

struct Run {
    platform: Platform,
    /// Shared with the dmabufs made on it, which keep it while they are.
    gpu: Rc<Gpu>,
    renderer: Renderer,
    text: TextSystem,
    /// Glyphs to copy into the atlases with the next frame drawn.
    uploads: Vec<GlyphUpload>,
    images: Images,
    /// When textures not drawn for a while were last let go of.
    collected: Instant,
    surfaces: Vec<Surface>,
    /// How many frames in a row could not be drawn because the device was lost.
    losses: u32,
    /// It runs on with no window open, and `quit` was asked.
    lasting: bool,
    quitting: bool,
}

/// How many times in a row a lost device is made anew before
/// the loss is taken for one that will not pass.
const MAX_LOSSES: u32 = 3;
/// How often to look for textures to let go of.
const COLLECT_EVERY: Duration = Duration::from_secs(10);
/// How long to wait before stepping animations again when no frame is
/// coming to wake the loop.
const ANIMATION_STEP: Duration = Duration::from_millis(16);

impl App {
    pub fn new() -> Self {
        Self::default()
    }

    /// A window showing what `view` makes, opened when the app starts.
    /// Windows share the thread's signals: what a handler changes in one is
    /// followed in all. More can be opened later with `open_window`.
    pub fn window<K: crate::kind::Kind>(
        mut self,
        window: Window,
        view: impl FnOnce() -> El<K> + 'static,
    ) -> Self {
        self.windows.push((window, Box::new(move || view().any())));
        self
    }

    /// Runs on with no window open, until `quit`: for a program that is
    /// there to show something now and then, such as a lock.
    pub fn lasting(mut self) -> Self {
        self.lasting = true;
        self
    }

    /// Has the faces in `data` (a TTF, OTF or TTC file) found by their
    /// family's name (`register_font`).
    pub fn font(self, data: impl Into<std::sync::Arc<[u8]>>) -> Self {
        crate::text::register_font(data);
        self
    }

    /// Runs until every window is closed (or `quit` is called).
    pub fn run(self) -> crate::Result<()> {
        let platform = Platform::connect()?;
        outputs_signal().set(platform.outputs());
        let gpu = Rc::new(Gpu::for_windows(platform.main_device())?);
        let renderer = Renderer::new(&gpu)?;
        crate::dmabuf::set_device(Some(&gpu));
        let waker = platform.waker();
        dispatch::set_waker(waker.clone());
        for (w, view) in self.windows {
            open_window(w, view);
        }
        let mut run = Run {
            platform,
            gpu,
            renderer,
            text: TextSystem::new(),
            uploads: Vec::new(),
            images: Images::new(waker),
            collected: Instant::now(),
            surfaces: Vec::new(),
            losses: 0,
            lasting: self.lasting,
            quitting: false,
        };
        let result = run.run();
        run.close_all();
        WINDOWS.with(|w| w.borrow_mut().requests.clear());
        reactive::flush();
        run.renderer.destroy(&run.gpu);
        crate::dmabuf::set_device(None);
        crate::wayland::disconnected();
        clipboard::show(None);
        let _ = run.platform.flush();
        result
    }
}

impl Run {
    fn run(&mut self) -> crate::Result<()> {
        loop {
            let now = Instant::now();
            if (anim::running() || task::wants_frame()) && !self.popup_resizing(now) {
                // A frame begins: what moves steps, and what waited for it goes on.
                task::frame();
                anim::tick(now);
            }
            // What other threads posted.
            dispatch::run_posted();
            // Tasks whose timers are due or that were woken.
            task::run(now);
            // Dmabufs nothing samples any more, which may be written again:
            // what the GPU is done with is let go of first.
            self.renderer.reap(&self.gpu);
            gpu::tell_idle();
            // Long presses that are due, and boxes that coast.
            let mut held = Vec::new();
            for s in &mut self.surfaces {
                let r = s.ui.tick(now);
                if r.redraw {
                    s.ui.redraw();
                }
                // A finger held on what can be dragged out.
                held.extend(r.drag_out.map(|out| (s.id, out)));
            }
            for (id, out) in held {
                self.drag_out(id, out);
            }
            // Where the compositor put popups, for what they draw towards
            // their elements.
            self.tell_placed();
            reactive::flush();
            // Windows opened, closed and changed by what ran.
            self.apply_requests();
            if (!self.lasting || self.quitting)
                && !self
                    .surfaces
                    .iter()
                    .any(|s| matches!(s.role, Role::Window(_)))
            {
                break;
            }
            self.draw()?;
            self.tell_ime();
            // Whatever in this pass copied it, before what another program
            // copies can come in and take its place.
            self.give_clipboard();
            if self.collected.elapsed() > COLLECT_EVERY {
                self.collected = Instant::now();
                let freed = self.images.collect(&tree::with(|t| t.shown_images()));
                self.renderer.free_textures(&self.gpu, &freed);
            }
            // While something moves, a frame callback wakes the loop; if
            // none is coming, a timeout does.
            let frame_coming = self
                .surfaces
                .iter()
                .any(|s| self.platform.window(s.id).is_some_and(|w| w.frame_pending));
            let moving = anim::running()
                || task::wants_frame()
                || self.surfaces.iter().any(|s| s.ui.animating());
            let deadline = self
                .surfaces
                .iter()
                .filter_map(|s| s.ui.deadline())
                .chain(task::deadline())
                .min();
            // Drawing changed something again (a handler a frame called):
            // what can be drawn now is, without waiting for an event.
            let draw_again = self.surfaces.iter().any(|s| self.wants_draw(s))
                || WINDOWS.with(|w| !w.borrow().requests.is_empty());
            // Surfaces that would be drawn but for the compositor having
            // all their buffers: one let go of wakes the loop.
            // And dmabufs whose makers wait to write them again: the GPU
            // being done with the frames that showed one wakes the loop.
            let waits: Vec<_> = self
                .surfaces
                .iter()
                .filter(|s| self.would_draw(s))
                .flat_map(|s| s.target.iter().flat_map(|t| t.waits()))
                .chain(self.renderer.waits())
                .collect();
            // One that became idle in this pass is told in the next.
            let idle = gpu::idle_untold() || self.renderer.reap_due();
            let timeout = [
                (draw_again || idle).then_some(Duration::ZERO),
                (moving && !frame_coming).then_some(ANIMATION_STEP),
                deadline.map(|d| d.saturating_duration_since(Instant::now())),
            ]
            .into_iter()
            .flatten()
            .min();
            let events = self.platform.dispatch(timeout, &waits)?;
            drop(waits);
            for (id, event) in events {
                self.handle(id, event);
                reactive::flush();
                self.give_clipboard();
            }
        }
        Ok(())
    }

    /// Tells the input method what it should know: once in each pass, when
    /// what events changed has come in and is drawn, so that it is not told
    /// of an edit half made.
    fn tell_ime(&mut self) {
        for s in &self.surfaces {
            self.platform.set_ime(s.id, s.ui.ime_state());
        }
        self.platform.sync_ime();
    }

    /// Does what handlers asked of windows, in the order they asked.
    fn apply_requests(&mut self) {
        loop {
            let requests = WINDOWS.with(|w| std::mem::take(&mut w.borrow_mut().requests));
            if requests.is_empty() {
                return;
            }
            for r in requests {
                match r {
                    Request::Open(key, w, view) => self.open(key, *w, view),
                    Request::Close(key) => self.close_window(key),
                    Request::Quit => {
                        self.quitting = true;
                        self.close_all();
                    }
                    Request::Title(key, t) => {
                        if let Some(Role::Window(w)) = self
                            .window_id(key)
                            .and_then(|id| self.index(id))
                            .map(|i| &self.surfaces[i].role)
                        {
                            w.title.set(t.clone());
                        }
                        self.with_window(key, |p, id| p.set_title(id, &t))
                    }
                    Request::Maximized(key, on) => {
                        self.with_window(key, |p, id| p.set_maximized(id, on))
                    }
                    Request::Fullscreen(key, on) => {
                        self.with_window(key, |p, id| p.set_fullscreen(id, on))
                    }
                    Request::Minimize(key) => self.with_window(key, |p, id| p.minimize(id)),
                    Request::Move(key) => {
                        self.with_window(key, |p, id| p.start_move(id));
                        self.mouse_taken(key);
                    }
                    Request::Resize(key, edge) => {
                        self.with_window(key, |p, id| p.start_resize(id, edge));
                        self.mouse_taken(key);
                    }
                    Request::AskClose(key) => {
                        if let Some(id) = self.window_id(key) {
                            self.ask_close(id);
                        }
                    }
                    Request::Redraw(key) => {
                        if let Some(i) = self.window_id(key).and_then(|id| self.index(id)) {
                            self.surfaces[i].ui.redraw();
                        }
                    }
                }
            }
            // What closing ran (cleanups) and opening made.
            reactive::flush();
        }
    }

    fn open(&mut self, key: WindowRef, w: Window, view: View) {
        let Some((scope, state)) = WINDOWS.with(|ws| ws.borrow().open.get(&key).copied()) else {
            // Closed before it was opened.
            return;
        };
        let parent = w.parent.map(|(p, _)| self.window_id(p));
        if parent == Some(None) {
            // Its parent closed before it could open: it never will.
            WINDOWS.with(|ws| ws.borrow_mut().open.remove(&key));
            scope.dispose();
            return;
        }
        let content = building(key, || scope.run(view));
        let (csd, title) = scope.run(|| (signal(false), signal(w.title.clone())));
        let (id, ui) = match &w.role {
            Some(role) => {
                let id = match self.platform.create_given(role.clone(), key, w.size) {
                    Ok(id) => id,
                    Err(e) => {
                        log::error!("{e}: a surface is not shown");
                        WINDOWS.with(|ws| ws.borrow_mut().open.remove(&key));
                        drop(content);
                        scope.dispose();
                        return;
                    }
                };
                let root = content.id();
                scope.run(|| crate::theme::follow_ink(root));
                (id, Ui::new(content))
            }
            None => {
                let modal = w.parent.is_some_and(|(_, m)| m);
                let id = self.platform.create_window(
                    &w.title,
                    &w.app_id,
                    w.size,
                    parent.flatten(),
                    modal,
                    w.own_title_bar,
                );
                self.platform.set_size_limits(id, w.min_size, w.max_size);
                let view = content.id();
                let root = scope.run(|| {
                    let root =
                        decor::decorated(key, csd, title, w.own_title_bar, w.background, content)
                            .any();
                    crate::theme::follow_ink(root.id());
                    root
                });
                (id, Ui::with_view(root, view))
            }
        };
        if let Some(surface) = self.platform.surface(id) {
            crate::wayland::surface_made(ui.root, Some(key), surface);
        }
        self.surfaces.push(Surface {
            id,
            role: Role::Window(Toplevel {
                key,
                scope,
                state,
                csd,
                title,
                on_close: w.on_close,
                given: w.role.is_some(),
                parent: w.parent,
                framed: w.own_title_bar,
            }),
            ui,
            target: None,
        });
        // What the pointer was doing in the parent it now cannot finish.
        if let Some((_, true)) = w.parent
            && let Some(i) = parent.flatten().and_then(|p| self.index(p))
        {
            let ui = &mut self.surfaces[i].ui;
            ui.cancel_pointers();
            ui.redraw();
        }
    }

    fn window_id(&self, key: WindowRef) -> Option<WindowId> {
        self.surfaces.iter().find_map(|s| match &s.role {
            Role::Window(t) if t.key == key => Some(s.id),
            _ => None,
        })
    }

    fn with_window(&mut self, key: WindowRef, f: impl FnOnce(&mut Platform, WindowId)) {
        if let Some(id) = self.window_id(key) {
            f(&mut self.platform, id);
        }
    }

    /// The compositor took the mouse from the window to move or resize it.
    fn mouse_taken(&mut self, key: WindowRef) {
        if let Some(i) = self.window_id(key).and_then(|id| self.index(id)) {
            self.surfaces[i].ui.cancel_mouse();
            self.surfaces[i].ui.redraw();
        }
    }

    /// The user asked for window `id` to close: it does if its `on_close` lets it.
    fn ask_close(&mut self, id: WindowId) {
        let Some(Role::Window(t)) = self.index(id).map(|i| &self.surfaces[i].role) else {
            return;
        };
        // The program's handler, with nothing borrowed.
        if t.given || t.on_close.clone().is_none_or(|f| f()) {
            self.close(id);
        }
    }

    fn close_window(&mut self, key: WindowRef) {
        match self.window_id(key) {
            Some(id) => self.close(id),
            // Asked to open, not yet opened: it never will be.
            None => {
                if let Some((scope, _)) = WINDOWS.with(|w| w.borrow_mut().open.remove(&key)) {
                    scope.dispose();
                }
            }
        }
    }

    fn close_all(&mut self) {
        let windows: Vec<WindowId> = self
            .surfaces
            .iter()
            .filter(|s| matches!(s.role, Role::Window(_)))
            .map(|s| s.id)
            .collect();
        for id in windows {
            self.close(id);
        }
        let pending: Vec<WindowRef> = WINDOWS.with(|w| w.borrow().open.keys().copied().collect());
        for key in pending {
            self.close_window(key);
        }
    }

    /// A window's state signal follows what the compositor last said.
    fn update_state(&self, i: usize) {
        let s = &self.surfaces[i];
        let (Role::Window(t), Some(w)) = (&s.role, self.platform.window(s.id)) else {
            return;
        };
        let now = WindowState {
            size: w.inner_size(),
            maximized: w.states.maximized,
            fullscreen: w.states.fullscreen,
            active: w.states.activated,
            decorated: !w.csd,
        };
        t.state.set_if_changed(now);
        t.csd.set_if_changed(w.csd);
    }

    /// Draws the surfaces that changed and whose last frame was shown.
    fn draw(&mut self) -> crate::Result<()> {
        let mut i = 0;
        while i < self.surfaces.len() {
            let s = &self.surfaces[i];
            if self.wants_draw(s) {
                let id = s.id;
                match self.draw_surface(i) {
                    Ok(popups) => {
                        self.losses = 0;
                        self.sync_popups(id, popups);
                    }
                    Err(e) => self.recover(e)?,
                }
            }
            i += 1;
        }
        Ok(())
    }

    /// Surface `i` could not be drawn. If that is because the device was
    /// lost (a driver reset, a GPU taken away, waking from sleep), it is
    /// made anew with everything on it and what showed is drawn again; any
    /// other error, or a loss that comes straight back, ends the program.
    fn recover(&mut self, e: crate::Error) -> crate::Result<()> {
        if !gpu::lost(&e) {
            return Err(e);
        }
        self.losses += 1;
        if self.losses > MAX_LOSSES {
            log::error!("the GPU was lost again and again");
            return Err(e);
        }
        log::warn!("{e:#}; making what was lost again");
        // The buffers go before the device they are on, and the compositor
        // forgets them.
        for s in &mut self.surfaces {
            if let Some(t) = s.target.take() {
                t.destroy(&self.gpu, &self.renderer);
            }
            self.platform.forget_buffers(s.id);
        }
        let gpu = Rc::new(Gpu::for_windows(self.platform.main_device())?);
        let renderer = Renderer::new(&gpu)?;
        std::mem::replace(&mut self.renderer, renderer).destroy(&self.gpu);
        self.gpu = gpu;
        // What was made on the lost one is made again by whoever made it.
        crate::dmabuf::set_device(Some(&self.gpu));
        // The atlases and textures went with it: glyphs are rasterized
        // and images loaded again as they are drawn.
        self.text.reset_atlas();
        self.uploads.clear();
        self.images.lose_textures();
        for s in &mut self.surfaces {
            self.platform.forget_frame(s.id);
            s.ui.redraw();
        }
        Ok(())
    }

    /// Whether a surface is to be drawn now: it would be, and a buffer is
    /// free to draw it into.
    fn wants_draw(&self, s: &Surface) -> bool {
        self.would_draw(s) && s.target.as_ref().is_none_or(|t| t.ready())
    }

    /// Whether a surface would be drawn, if a buffer were free: something
    /// it shows changed, it is configured, and its last frame was shown.
    /// Popups wait for that too, so that what moves in them goes at the
    /// pace of the screen they are on, and stops when the compositor does
    /// not show them.
    fn would_draw(&self, s: &Surface) -> bool {
        let ready = self
            .platform
            .window(s.id)
            .is_some_and(|w| w.configured && !w.frame_pending);
        ready && s.ui.needs_frame() && tree::with(|t| t.get(s.ui.root).is_some())
    }

    /// Whether a popup waits to be drawn at the size it last asked the
    /// compositor for: what moves does not step meanwhile, so that it is
    /// laid out at that size again and drawn, one round trip a frame,
    /// rather than asking after a size that has moved on before the
    /// answer comes. A popup given another size than it asked for is not
    /// waited on for long.
    fn popup_resizing(&self, now: Instant) -> bool {
        const WAIT: std::time::Duration = std::time::Duration::from_millis(50);
        self.surfaces
            .iter()
            .any(|s| matches!(s.role, Role::Popup { resized: Some(at), .. } if now - at < WAIT))
    }

    fn index(&self, id: WindowId) -> Option<usize> {
        self.surfaces.iter().position(|s| s.id == id)
    }

    /// Draws one surface; returns the popups its frame gives.
    fn draw_surface(&mut self, i: usize) -> crate::Result<Vec<PopupRequest>> {
        let id = self.surfaces[i].id;
        let Some(pw) = self.platform.window(id) else {
            return Ok(Vec::new());
        };
        let (size, scale) = (pw.inner_size(), pw.scale);
        let fit = match &self.surfaces[i].role {
            Role::Window(t) if t.framed => Fit::Framed(size.0, size.1),
            Role::Window(_) => Fit::Window(size.0, size.1),
            Role::Popup { .. } | Role::Icon(_) => Fit::Content,
        };
        let frame = self.surfaces[i]
            .ui
            .frame(fit, scale, &mut self.text, &mut self.images);
        self.take_uploads();
        // What is under the pointer, or the look it says, may have changed
        // without the pointer moving.
        self.show_cursor(i);

        let fits = match fit {
            Fit::Framed(..) => self.framed_fits(id, frame.content, frame.size),
            _ => self.popup_fits(i, frame.content, frame.size),
        };
        if fits {
            self.present(i, frame.size, scale, &frame.instances, &frame.parts)?;
        }
        Ok(frame.popups)
    }

    /// Tells the compositor where a framed window's box is in its surface,
    /// `size` big now that its shadows have the room `content` leaves;
    /// whether the surface is that size, which it is at once (a window's
    /// size is the compositor's, and the room around it its own).
    fn framed_fits(&mut self, id: WindowId, content: crate::tree::Rect, size: (f32, f32)) -> bool {
        let r = |v: f32| v.round() as i32;
        let geometry = [r(content.x), r(content.y), r(content.w), r(content.h)];
        // The edges that resize it reach out of it, into the shadow.
        let reach = decor::OUTSIDE.ceil() as i32;
        self.platform.set_content(id, geometry, size, Some(reach));
        self.platform
            .window(id)
            .is_some_and(|w| (w.size.0 - size.0).abs() + (w.size.1 - size.1).abs() <= 0.5)
    }

    fn take_uploads(&mut self) {
        self.text.take_uploads(&mut self.uploads);
    }

    fn present(
        &mut self,
        i: usize,
        size: (f32, f32),
        scale: f32,
        instances: &[crate::gpu::Instance],
        parts: &[[f32; 4]],
    ) -> crate::Result<()> {
        let id = self.surfaces[i].id;
        let extent = (
            ((size.0 * scale).round() as u32).max(1),
            ((size.1 * scale).round() as u32).max(1),
        );
        if self.surfaces[i].target.is_none() {
            self.surfaces[i].target = Some(Target::new(
                &self.gpu,
                &self.renderer,
                self.platform.modifiers(),
            )?);
        }
        let crop = self.platform.crops(id);
        let target = self.surfaces[i].target.as_mut().expect("made above");
        let drawn = self.renderer.draw(
            &self.gpu,
            target,
            extent,
            crop,
            crate::gpu::Scene { instances, parts },
            &mut self.uploads,
            &mut self.images.uploads,
        )?;
        match drawn {
            Some(h) => {
                // Asked for before the commit that shows it.
                self.platform.request_frame(id);
                self.platform.present(id, &h);
            }
            // The compositor had every buffer after all: it is drawn again
            // once one is let go of.
            None => self.surfaces[i].ui.redraw(),
        }
        Ok(())
    }

    /// Closes a surface after its popups and the windows of it. A window's
    /// view goes with it; a popup's root is left to the signal that shows it.
    fn close(&mut self, id: WindowId) {
        let children = dependents(&self.surfaces, id);
        for c in children {
            self.close(c);
        }
        if let Some(i) = self.index(id) {
            let s = self.surfaces.remove(i);
            if let Some(t) = s.target {
                t.destroy(&self.gpu, &self.renderer);
            }
            crate::wayland::surface_gone(s.ui.root);
            self.platform.destroy_window(id);
            match s.role {
                Role::Window(t) => {
                    WINDOWS.with(|w| w.borrow_mut().open.remove(&t.key));
                    t.scope.dispose();
                    tree::with(|tr| tr.remove(s.ui.root));
                }
                Role::Icon(scope) => {
                    scope.dispose();
                    tree::with(|tr| tr.remove(s.ui.root));
                }
                Role::Popup { .. } => {}
            }
        }
    }

    fn handle(&mut self, id: WindowId, event: Event) {
        if let Event::Outputs = event {
            outputs_signal().set_if_changed(self.platform.outputs());
            return;
        }
        if let Event::Wake = event {
            // Images were decoded: whatever shows them is drawn again.
            if self.images.poll() {
                self.surfaces.iter_mut().for_each(|s| s.ui.redraw());
            }
            return;
        }
        // A window with a modal dialog open, and its popups, take no input.
        if is_input(&event)
            && owner(&self.surfaces, id).is_some_and(|k| has_modal(&self.surfaces, k))
        {
            return;
        }
        // A press that closes a menu and Escape are for the popups.
        if self.popups_take(id, &event) {
            return;
        }
        let Some(i) = self.index(id) else {
            return;
        };
        match (&event, &self.surfaces[i].role) {
            (Event::Close, Role::Window(_)) => return self.ask_close(id),
            (Event::Close, Role::Icon(_)) => return self.close(id),
            (Event::Close, _) => return self.dismiss(id),
            (Event::Changed, _) => self.update_state(i),
            _ => {}
        }
        let drop_move = matches!(event, Event::DropEnter { .. } | Event::DropMove { .. });
        let cursor_may_change = matches!(
            event,
            Event::PointerMove { .. } | Event::Button { .. } | Event::Changed
        );
        let r = deliver(&mut self.surfaces[i].ui, event, &mut self.text);
        if drop_move {
            self.platform.accept_drop(id, r.accept.clone());
        }
        self.respond(i, r, cursor_may_change);
    }

    /// Puts on the clipboard what the program or an input copied.
    fn give_clipboard(&mut self) {
        if let Some(content) = clipboard::take_given() {
            self.platform.set_clipboard(content);
        }
    }

    /// Does what a surface's `Ui` asked for in answer to an event.
    fn respond(&mut self, i: usize, r: Response, cursor_may_change: bool) {
        let id = self.surfaces[i].id;
        let ui = &mut self.surfaces[i].ui;
        if r.redraw {
            ui.redraw();
        }
        if cursor_may_change {
            self.show_cursor(i);
        }
        if let Some(copied) = r.copy {
            clipboard::copied(copied);
        }
        self.give_clipboard();
        if let Some(out) = r.drag_out {
            self.drag_out(id, out);
        }
    }

    /// Gives the mouse pointer the look of what it is over in surface `i`,
    /// if it is in that one: there is one pointer for all of them.
    fn show_cursor(&mut self, i: usize) {
        let ui = &self.surfaces[i].ui;
        if ui.pointer().is_some() {
            self.platform.set_cursor(ui.cursor());
        }
    }

    /// Has the compositor carry what the user began to drag out of surface
    /// `from`. Its picture, if it has one, is a surface of its own, laid
    /// out once to know how big, which the compositor shows at the pointer
    /// and the platform has closed (`Event::Close`) when the drag is over.
    fn drag_out(&mut self, from: WindowId, mut out: crate::ui::DragOut) {
        let icon = out.give.take_icon().and_then(|(scope, root, at)| {
            let scale = self.platform.window(from).map_or(1.0, |w| w.scale);
            let mut ui = Ui::for_root(root);
            let f = ui.frame(Fit::Content, scale, &mut self.text, &mut self.images);
            self.take_uploads();
            ui.redraw();
            // The pointer holds it `at` from its box, which is inside the
            // room its shadows draw in.
            let hold = (f.content.x + at.x, f.content.y + at.y);
            let Some(id) = self.platform.create_icon(f.size, hold, scale) else {
                scope.dispose();
                tree::with(|t| t.remove(root));
                return None;
            };
            if let Some(surface) = self.platform.surface(id) {
                crate::wayland::surface_made(ui.root, None, surface);
            }
            self.surfaces.push(Surface {
                id,
                role: Role::Icon(scope),
                ui,
                target: None,
            });
            Some(id)
        });
        self.platform.start_drag(from, out, icon);
    }
}

/// The popups of surface `id`, and the windows of it if it is a window.
fn dependents(surfaces: &[Surface], id: WindowId) -> Vec<WindowId> {
    let key = surfaces.iter().find_map(|s| match &s.role {
        Role::Window(t) if s.id == id => Some(t.key),
        _ => None,
    });
    surfaces
        .iter()
        .filter(|s| match &s.role {
            Role::Popup { parent, .. } => *parent == id,
            Role::Window(t) => key.is_some() && t.parent.map(|p| p.0) == key,
            Role::Icon(_) => false,
        })
        .map(|s| s.id)
        .collect()
}

/// The window surface `id` is, or the popup (or popup of a popup) is of.
fn owner(surfaces: &[Surface], mut id: WindowId) -> Option<WindowRef> {
    loop {
        match &surfaces.iter().find(|s| s.id == id)?.role {
            Role::Window(t) => return Some(t.key),
            Role::Popup { parent, .. } => id = *parent,
            Role::Icon(_) => return None,
        }
    }
}

/// Whether window `key` has a modal dialog open.
fn has_modal(surfaces: &[Surface], key: WindowRef) -> bool {
    surfaces
        .iter()
        .any(|s| matches!(&s.role, Role::Window(t) if t.parent == Some((key, true))))
}

/// Whether an event is something the user did in the window, which a
/// modal dialog of it holds back. What the pointer and fingers were doing
/// when it opened was let go of then (`Ui::cancel_pointers`); the pointer's
/// leaving and the keyboard's going still come, so that nothing looks held.
fn is_input(event: &Event) -> bool {
    matches!(
        event,
        Event::PointerMove { .. }
            | Event::Button { .. }
            | Event::Scroll { .. }
            | Event::ScrollStop
            | Event::Key { .. }
            | Event::Touch { .. }
            | Event::Pinch { .. }
            | Event::Ime(..)
            | Event::DropEnter { .. }
            | Event::DropMove { .. }
    )
}

/// Hands an event of the compositor's to the surface it is for.
fn deliver(ui: &mut Ui, event: Event, text: &mut TextSystem) -> Response {
    match event {
        Event::Close | Event::Frame | Event::Wake | Event::Outputs => Response::default(),
        Event::Changed => {
            ui.redraw();
            Response::default()
        }
        Event::PointerMove { x, y } => ui.pointer_move(x, y, text),
        Event::PointerLeave => ui.pointer_leave(),
        Event::Button {
            button,
            pressed,
            mods,
        } => {
            ui.set_mods(mods);
            ui.button(button, pressed, text)
        }
        Event::Scroll { dx, dy, notches } => {
            let notches = crate::geom::Vec2::new(notches.0, notches.1);
            ui.scroll_notched(dx, dy, notches, Instant::now())
        }
        Event::ScrollStop => ui.scroll_stop(Instant::now()),
        Event::Touch {
            id: finger,
            phase,
            x,
            y,
        } => ui.touch(finger, phase, x, y, Instant::now(), text),
        Event::Pinch {
            phase,
            dx,
            dy,
            scale,
            rotation,
        } => ui.touchpad_pinch(phase, dx, dy, scale, rotation),
        Event::Key {
            sym,
            text: typed,
            pressed,
            repeated,
            mods,
        } => match repeated {
            true => ui.key_repeated(sym, &typed, mods, text),
            false => ui.key(sym, &typed, pressed, mods, text),
        },
        Event::Focus(focused) => ui.keyboard_focus(focused),
        Event::DropEnter { x, y, offer } => ui.drop_enter(x, y, offer, text),
        Event::DropMove { x, y } => ui.drop_move(x, y, text),
        Event::DropLeave => ui.drop_leave(),
        Event::DropRelease => ui.drop_release(),
        Event::Ime(stretch, edit) => ui.ime(stretch, &edit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::col;

    /// A window `key` showing nothing, as surface `id`, of `parent` if given.
    fn window(id: WindowId, key: u32, parent: Option<(u32, bool)>) -> Surface {
        let scope = Scope::root().run(Scope::new);
        let (state, csd, title) = scope.run(|| {
            (
                signal(WindowState::default()),
                signal(false),
                signal(String::new()),
            )
        });
        Surface {
            id,
            role: Role::Window(Toplevel {
                key: WindowRef(key),
                scope,
                state,
                csd,
                title,
                on_close: None,
                given: false,
                parent: parent.map(|(p, modal)| (WindowRef(p), modal)),
                framed: false,
            }),
            ui: Ui::new(col().any()),
            target: None,
        }
    }

    fn popup(id: WindowId, parent: WindowId) -> Surface {
        Surface {
            id,
            role: Role::Popup {
                parent,
                anchor: [0; 4],
                placement: Placement::default(),
                size: (0.0, 0.0),
                resized: None,
                kind: PopupKind::Menu,
            },
            ui: Ui::new(col().any()),
            target: None,
        }
    }

    #[test]
    fn windows_of_a_window_close_with_it() {
        let s = [
            window(1, 10, None),
            window(2, 20, Some((10, false))),
            window(3, 30, Some((10, true))),
            popup(4, 1),
            // Of the dialog, not of the first window itself.
            window(5, 50, Some((30, true))),
            popup(6, 3),
        ];
        assert_eq!(dependents(&s, 1), vec![2, 3, 4]);
        assert_eq!(dependents(&s, 3), vec![5, 6]);
        assert_eq!(dependents(&s, 4), Vec::<WindowId>::new());
    }

    #[test]
    fn only_a_modal_dialog_keeps_its_window_and_popups_from_input() {
        let s = [
            window(1, 10, None),
            window(2, 20, Some((10, false))),
            popup(3, 1),
            popup(4, 3),
            popup(5, 2),
        ];
        let blocked = |s: &[Surface], id| owner(s, id).is_some_and(|k| has_modal(s, k));
        assert_eq!(owner(&s, 4), Some(WindowRef(10)), "a popup of a popup");
        assert!(
            !(1..=5).any(|id| blocked(&s, id)),
            "a window of it does not"
        );

        let mut s = Vec::from(s);
        s.push(window(6, 60, Some((10, true))));
        assert!(blocked(&s, 1) && blocked(&s, 3) && blocked(&s, 4));
        assert!(!blocked(&s, 2) && !blocked(&s, 5) && !blocked(&s, 6));
    }

    #[test]
    fn what_a_modal_dialog_holds_back() {
        use crate::wayland::Phase;
        assert!(is_input(&Event::Button {
            button: 0x110,
            pressed: true,
            mods: crate::Mods::default(),
        }));
        assert!(is_input(&Event::Touch {
            id: 0,
            phase: Phase::End,
            x: 0.0,
            y: 0.0
        }));
        assert!(!is_input(&Event::PointerLeave));
        assert!(!is_input(&Event::Focus(true)));
        assert!(!is_input(&Event::Close));
    }
}

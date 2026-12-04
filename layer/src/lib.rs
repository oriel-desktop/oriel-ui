//! Layer surfaces (wlr-layer-shell) drawn by oriel-ui: a panel, a dock,
//! something shown over everything. `LayerSurface::new(layer, namespace)`
//! says what is asked of the compositor, `.window()` makes the `Window`
//! that `open_window` (or `App::window`) opens, and `LayerRef`'s methods
//! change it on a `WindowRef` while it is open.
//!
//! It is a role of its own for the library's surface (`SurfaceRole`):
//! the shell is bound once for the thread (`wayland::global`), and each
//! surface's layer surface is kept here by its window, with a listener
//! that acknowledges each configure and tells the library its size
//! (`wayland::configured`) or that the compositor closed it
//! (`wayland::closed`). What is changed while it is open takes effect
//! with the window's next picture, which is asked for (`WindowRef::redraw`).

use std::cell::RefCell;
use std::collections::HashMap;

use oriel_ui::wayland::protocols::wayland::client::wl_surface::WlSurface;
use oriel_ui::wayland::protocols::wlr_layer_shell_v1::client::{
    zwlr_layer_shell_v1::{self, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};
use oriel_ui::wayland::protocols::xdg_shell::client::xdg_popup::XdgPopup;
use oriel_ui::wayland::{Listener, SurfaceRole, closed, configured, global, listen_as};
use oriel_ui::{Error, Window, WindowRef, outputs};

/// Which layer of the desktop a layer surface is on, bottom to top.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Background,
    Bottom,
    Top,
    Overlay,
}

/// Whether a layer surface takes the keyboard: never, when clicked, or
/// always while it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardMode {
    None,
    OnDemand,
    Exclusive,
}

/// What a layer surface asks of the compositor, to be opened as a window
/// (`window`). It opens centered, taking no room from windows and no
/// keys, until told otherwise.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerSurface {
    layer: Layer,
    /// What tells the compositor what it is ("panel", "osd"…).
    namespace: String,
    /// The edges it is held to: top, right, bottom, left.
    anchor: [bool; 4],
    exclusive: i32,
    margin: [i32; 4],
    keyboard: KeyboardMode,
    /// The screen it is on, by name; `None` leaves it to the compositor.
    output: Option<String>,
    /// Logical pixels; 0 along an axis it is held to both edges of.
    size: (f32, f32),
}

impl LayerSurface {
    /// A surface on `layer` of the desktop. `namespace` tells the
    /// compositor what it is ("panel", "osd"…).
    pub fn new(layer: Layer, namespace: impl Into<String>) -> Self {
        Self {
            layer,
            namespace: namespace.into(),
            anchor: [false; 4],
            exclusive: 0,
            margin: [0; 4],
            keyboard: KeyboardMode::None,
            output: None,
            size: (640.0, 480.0),
        }
    }

    /// The edges it is held to: top, right, bottom, left. Held to two
    /// opposite edges, it is as long as the screen that way (give 0 for
    /// that side of its `size`).
    pub fn anchor(mut self, top: bool, right: bool, bottom: bool, left: bool) -> Self {
        self.anchor = [top, right, bottom, left];
        self
    }

    /// How much room along the edge it is held to the compositor keeps
    /// windows out of (logical pixels): a panel's height. 0 is none, -1
    /// not even other surfaces' zones.
    pub fn exclusive_zone(mut self, zone: i32) -> Self {
        self.exclusive = zone;
        self
    }

    /// Its distance from the edges it is held to: top, right, bottom, left.
    pub fn margin(mut self, top: i32, right: i32, bottom: i32, left: i32) -> Self {
        self.margin = [top, right, bottom, left];
        self
    }

    /// Whether it takes the keyboard.
    pub fn keyboard(mut self, mode: KeyboardMode) -> Self {
        self.keyboard = mode;
        self
    }

    /// The screen it is on, by its name (`Output::name`, one of
    /// `outputs()`); without it the compositor chooses. It stays on that
    /// screen: when the screen goes, the compositor closes it (without its
    /// `on_close`), and it is not opened at all if there is no such screen.
    pub fn output(mut self, name: impl Into<String>) -> Self {
        self.output = Some(name.into());
        self
    }

    /// The size it asks for (logical pixels; 0 along an axis it is held
    /// to both edges of, for the compositor to say).
    pub fn size(mut self, w: f32, h: f32) -> Self {
        self.size = (w, h);
        self
    }

    /// The window that opens it: what a `Window` is told besides
    /// (`on_close`) holds, and what only windows have does nothing.
    pub fn window(self) -> Window {
        let size = self.size;
        Window::with_role(Role(self)).size(size.0, size.1)
    }
}

/// What a layer surface was opened with, changed while it is open; a
/// window that is not a layer surface ignores these. Those asked for
/// before the window is next drawn take effect together, so that one
/// held to two opposite edges can be held to one and given a size at once.
pub trait LayerRef {
    /// Moves it to another layer of the desktop.
    fn set_layer(self, layer: Layer);
    /// The edges it is held to: top, right, bottom, left.
    fn set_anchor(self, top: bool, right: bool, bottom: bool, left: bool);
    /// The size it asks for (logical pixels; 0 along an axis it is held
    /// to both edges of).
    fn set_size(self, w: f32, h: f32);
    /// How much room along its edge it keeps windows out of.
    fn set_exclusive_zone(self, zone: i32);
    /// Its distance from the edges it is held to: top, right, bottom, left.
    fn set_margin(self, top: i32, right: i32, bottom: i32, left: i32);
    /// Whether it takes the keyboard.
    fn set_keyboard(self, mode: KeyboardMode);
}

impl LayerRef for WindowRef {
    fn set_layer(self, layer: Layer) {
        change(self, Change::Layer(layer));
    }

    fn set_anchor(self, top: bool, right: bool, bottom: bool, left: bool) {
        change(self, Change::Anchor([top, right, bottom, left]));
    }

    fn set_size(self, w: f32, h: f32) {
        change(self, Change::Size(w, h));
    }

    fn set_exclusive_zone(self, zone: i32) {
        change(self, Change::Exclusive(zone));
    }

    fn set_margin(self, top: i32, right: i32, bottom: i32, left: i32) {
        change(self, Change::Margin([top, right, bottom, left]));
    }

    fn set_keyboard(self, mode: KeyboardMode) {
        change(self, Change::Keyboard(mode));
    }
}

/// One thing about a layer surface changed after it was asked to open.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Change {
    Layer(Layer),
    Anchor([bool; 4]),
    Size(f32, f32),
    Exclusive(i32),
    Margin([i32; 4]),
    Keyboard(KeyboardMode),
}

impl LayerSurface {
    fn apply(&mut self, change: Change) {
        match change {
            Change::Layer(l) => self.layer = l,
            Change::Anchor(a) => self.anchor = a,
            Change::Size(w, h) => self.size = (w, h),
            Change::Exclusive(z) => self.exclusive = z,
            Change::Margin(m) => self.margin = m,
            Change::Keyboard(k) => self.keyboard = k,
        }
    }
}

/// Tells the compositor `change` (for the surface's next commit).
fn tell(ls: &ZwlrLayerSurfaceV1, change: Change) {
    match change {
        Change::Layer(l) => ls.set_layer(layer_value(l)),
        Change::Anchor(edges) => set_anchor(ls, edges),
        Change::Size(w, h) => ls.set_size(w.round() as u32, h.round() as u32),
        Change::Exclusive(zone) => ls.set_exclusive_zone(zone),
        Change::Margin([t, r, b, l]) => ls.set_margin(t, r, b, l),
        Change::Keyboard(mode) => ls.set_keyboard_interactivity(keyboard_value(mode)),
    }
}

/// A layer surface that is open: what it asks for now, and its objects.
struct Open {
    asked: LayerSurface,
    layer: ZwlrLayerSurfaceV1,
    listener: Listener,
}

thread_local! {
    static OPEN: RefCell<HashMap<WindowRef, Open>> = RefCell::default();
    /// What was changed of windows asked to open whose surface is not
    /// made yet (a view that sets something as it is made), for `give`.
    static PENDING: RefCell<HashMap<WindowRef, Vec<Change>>> = RefCell::default();
}

/// Changes what `window`'s layer surface asks for, for its next picture.
fn change(window: WindowRef, change: Change) {
    let told = OPEN.with(|o| {
        let mut o = o.borrow_mut();
        let open = o.get_mut(&window)?;
        if let Change::Layer(_) = change
            && open.layer.version() < 2
        {
            log::warn!("the compositor cannot move a layer surface to another layer");
            return None;
        }
        open.asked.apply(change);
        tell(&open.layer, change);
        Some(())
    });
    if told.is_some() {
        window.redraw();
    } else if window.is_open() {
        PENDING.with(|p| p.borrow_mut().entry(window).or_default().push(change));
    }
}

/// The role of a layer surface.
struct Role(LayerSurface);

impl SurfaceRole for Role {
    fn give(&self, surface: &WlSurface, window: WindowRef) -> oriel_ui::Result<()> {
        let mut o = self.0.clone();
        for c in PENDING
            .with(|p| p.borrow_mut().remove(&window))
            .unwrap_or_default()
        {
            o.apply(c);
        }
        let shell: ZwlrLayerShellV1 = global(4)
            .get_untracked()
            .ok_or_else(|| Error::Missing("the compositor has no wlr-layer-shell".into()))?;
        let output = match &o.output {
            None => None,
            Some(name) => {
                let screen = outputs().into_iter().find(|s| s.name == *name);
                let wl = screen.and_then(|s| s.wl_output().cloned());
                Some(wl.ok_or_else(|| Error::Missing(format!("there is no screen {name:?}")))?)
            }
        };
        let ls =
            shell.get_layer_surface(surface, output.as_ref(), layer_value(o.layer), &o.namespace);
        for c in [
            Change::Anchor(o.anchor),
            Change::Size(o.size.0, o.size.1),
            Change::Exclusive(o.exclusive),
            Change::Margin(o.margin),
            Change::Keyboard(o.keyboard),
        ] {
            tell(&ls, c);
        }

        let (me, surface) = (ls.clone(), surface.clone());
        let listener = listen_as(&ls, zwlr_layer_surface_v1::decode, move |e| match e {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                me.ack_configure(serial);
                // What the compositor leaves to it (0) is what it asks for now.
                let asked = OPEN.with(|o| o.borrow().get(&window).map(|o| o.asked.size));
                let (w, h) = asked.unwrap_or_default();
                let pick =
                    |given: u32, own: f32| if given > 0 { given } else { own.round() as u32 };
                configured(&surface, pick(width, w), pick(height, h));
            }
            zwlr_layer_surface_v1::Event::Closed => closed(&surface),
        });
        let open = Open {
            asked: o,
            layer: ls,
            listener,
        };
        OPEN.with(|o| o.borrow_mut().insert(window, open));
        Ok(())
    }

    fn adopt(&self, window: WindowRef, popup: &XdgPopup) -> bool {
        OPEN.with(|o| {
            o.borrow()
                .get(&window)
                .map(|open| open.layer.get_popup(popup))
                .is_some()
        })
    }

    fn gone(&self, window: WindowRef) {
        PENDING.with(|p| p.borrow_mut().remove(&window));
        if let Some(open) = OPEN.with(|o| o.borrow_mut().remove(&window)) {
            open.listener.stop();
            open.layer.destroy();
        }
    }
}

fn layer_value(layer: Layer) -> zwlr_layer_shell_v1::Layer {
    use zwlr_layer_shell_v1::Layer as L;
    match layer {
        Layer::Background => L::Background,
        Layer::Bottom => L::Bottom,
        Layer::Top => L::Top,
        Layer::Overlay => L::Overlay,
    }
}

fn keyboard_value(mode: KeyboardMode) -> zwlr_layer_surface_v1::KeyboardInteractivity {
    use zwlr_layer_surface_v1::KeyboardInteractivity as K;
    match mode {
        KeyboardMode::None => K::None,
        KeyboardMode::OnDemand => K::OnDemand,
        KeyboardMode::Exclusive => K::Exclusive,
    }
}

fn set_anchor(ls: &ZwlrLayerSurfaceV1, edges: [bool; 4]) {
    use zwlr_layer_surface_v1::Anchor;
    let all = [Anchor::TOP, Anchor::RIGHT, Anchor::BOTTOM, Anchor::LEFT];
    let anchor = edges
        .iter()
        .zip(all)
        .filter(|(on, _)| **on)
        .fold(Anchor(0), |a, (_, e)| a | e);
    ls.set_anchor(anchor);
}

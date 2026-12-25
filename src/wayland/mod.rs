//! Talking to the compositor: windows (xdg-shell, with the compositor's own
//! decorations when it draws them) and surfaces given roles of a crate's
//! own (`role.rs`), their scale, the
//! screens (`output.rs`), the pointer and the keyboard, and the pictures
//! drawn into them (`buffers.rs`), all said here, on the one thread.
//!
//! A window is drawn at its scale through viewporter: its buffer is in
//! physical pixels and the viewport says how big that is in logical ones.
//! The scale is the fractional one when the compositor tells it, else the
//! integer `wl_surface.preferred_buffer_scale`.
//!
//! Waiting (`Platform::dispatch`) is on the compositor's socket, the pipes
//! what is pasted or dropped comes through, the next repeat of a held key,
//! what says the compositor let go of a buffer, and a `Waker` that other
//! threads wake the loop with, all at once.

mod buffers;
mod clipboard;
mod dnd;
mod events;
mod ext;
mod ime;
mod output;
mod role;

pub use ext::{
    Global, Hook, Listener, before_commit, bind, connection, global, globals, listen, listen_as,
};
pub(crate) use ext::{disconnected, surface_gone, surface_made};
pub use role::{SurfaceRole, closed, configured};
/// Oriel's own Wayland, which the library speaks: the same crates, so that
/// what a crate outside makes is of the library's connection.
pub use {protocols, wire};

use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::{Duration, Instant};

use protocols::cursor_shape_v1::client::{
    wp_cursor_shape_device_v1::{self, Shape},
    wp_cursor_shape_manager_v1,
};
use protocols::fractional_scale_v1::client::{
    wp_fractional_scale_manager_v1, wp_fractional_scale_v1,
};
use protocols::linux_dmabuf::client::zwp_linux_dmabuf_v1;
use protocols::linux_drm_syncobj_v1::client::{
    wp_linux_drm_syncobj_manager_v1, wp_linux_drm_syncobj_surface_v1,
};
use protocols::pointer_gestures_v1::client::{
    zwp_pointer_gesture_pinch_v1, zwp_pointer_gestures_v1,
};
use protocols::text_input_v3::client::zwp_text_input_manager_v3;
use protocols::viewporter::client::{wp_viewport, wp_viewporter};
use protocols::wayland::client::{
    wl_callback, wl_compositor, wl_data_device_manager, wl_display, wl_keyboard, wl_pointer,
    wl_registry, wl_seat, wl_surface, wl_touch,
};
use protocols::xdg_decoration::client::{zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1};
use protocols::xdg_dialog_v1::client::{xdg_dialog_v1, xdg_wm_dialog_v1};
use protocols::xdg_output_v1::client::zxdg_output_manager_v1;
use protocols::xdg_shell::client::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};
use wire::{Connection, ProxyType};
use xkbcommon::xkb;

use crate::WindowRef;
pub(crate) use crate::dispatch::Waker;
pub use crate::input::{Cursor, Edge, Mods};
pub(crate) use crate::input::{ImeEdit, ImeState, ImeStretch, Phase};
pub(crate) use crate::view::Placement;
pub use output::Output;

pub(crate) type WindowId = u32;

/// A window's states, as the compositor has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct States {
    pub maximized: bool,
    pub fullscreen: bool,
    /// It has the keyboard, or is the one the user works in.
    pub activated: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum Event {
    /// The window's size, scale or state (maximized, fullscreen, active)
    /// changed, or it was configured for the first time.
    Changed,
    /// The compositor asks for the window to be closed.
    Close,
    /// The window's last frame was shown: it may draw again.
    Frame,
    PointerMove {
        x: f32,
        y: f32,
    },
    PointerLeave,
    /// A button (`BTN_LEFT` = 0x110 …) pressed or let go, with the
    /// modifiers held on the keyboard then.
    Button {
        button: u32,
        pressed: bool,
        mods: Mods,
    },
    /// Scrolled by this much, in logical pixels: what the wheel or the
    /// touchpad moved in one frame of the pointer's, and, from a wheel, by
    /// how many of its notches (none from a touchpad).
    Scroll {
        dx: f32,
        dy: f32,
        notches: (f32, f32),
    },
    /// The fingers on the touchpad that scrolled were lifted.
    ScrollStop,
    /// A key pressed, repeated (pressed again, and so `repeated`) or let
    /// go; `text` is what it types.
    Key {
        sym: xkb::Keysym,
        text: String,
        pressed: bool,
        repeated: bool,
        mods: Mods,
    },
    /// The window got or lost the keyboard.
    Focus(bool),
    /// Another program drags something over the surface, here, offering
    /// it as `offer` says: answered, as each `DropMove` is, with
    /// `Platform::accept_drop`.
    DropEnter {
        x: f32,
        y: f32,
        offer: crate::dnd::Offer,
    },
    /// The drag moved to here.
    DropMove {
        x: f32,
        y: f32,
    },
    /// The drag left the surface, or was given up.
    DropLeave,
    /// The drag was let go of over the surface: if the surface took it
    /// there, it is the program's to read.
    DropRelease,
    /// A finger touched, moved, was lifted, or the compositor took the
    /// touch over (cancelled: every finger is gone). Ids are the
    /// compositor's, good while the finger is down.
    Touch {
        id: i32,
        phase: Phase,
        x: f32,
        y: f32,
    },
    /// A pinch on the touchpad, where the pointer is: `scale` since it
    /// began, `rotation` (degrees, clockwise) and the move since the last.
    Pinch {
        phase: Phase,
        dx: f32,
        dy: f32,
        scale: f32,
        rotation: f32,
    },
    /// Another thread woke the loop (it comes for no window, as window 0).
    Wake,
    /// A screen came, went or changed (for no window, as window 0).
    Outputs,
    /// What the input method did, and which stretch of writing it was
    /// told of when it did.
    Ime(ImeStretch, ImeEdit),
}

enum Role {
    Toplevel {
        toplevel: xdg_toplevel::XdgToplevel,
        decoration: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,
        /// What tells the compositor it is a modal dialog.
        dialog: Option<xdg_dialog_v1::XdgDialogV1>,
    },
    Popup {
        popup: xdg_popup::XdgPopup,
        /// The surface it is a popup of, from whose window geometry the
        /// place it is put against is measured.
        parent: WindowId,
    },
    /// A role of a crate's own, given to the surface for `window`.
    Given {
        role: Rc<dyn SurfaceRole>,
        window: WindowRef,
    },
    /// The picture of a drag out of the app, a surface with nothing more
    /// to it: `wl_data_device.start_drag` makes it that.
    Icon,
}

pub(crate) struct Window {
    surface: wl_surface::WlSurface,
    /// Only a window and a popup have one.
    xdg: Option<xdg_surface::XdgSurface>,
    role: Role,
    viewport: Option<wp_viewport::WpViewport>,
    fractional: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    /// What says when each picture committed is drawn and let go of.
    syncobj: wp_linux_drm_syncobj_surface_v1::WpLinuxDrmSyncobjSurfaceV1,
    /// The buffers it was given, as the compositor knows them.
    buffers: buffers::Buffers,
    /// Its first configure has come; until then it must not draw.
    pub configured: bool,
    /// The size it is, in logical pixels.
    pub size: (f32, f32),
    /// A popup's window geometry, the box in its surface that the
    /// compositor places and sizes (logical pixels): the surface is bigger
    /// by the room its shadows draw in. `None` is all of it.
    geometry: Option<[i32; 4]>,
    /// How much wider and higher its surface is than its window geometry.
    around: (f32, f32),
    /// Physical pixels per logical one.
    pub scale: f32,
    /// A frame callback is out: the last frame is not shown yet.
    pub frame_pending: bool,
    /// The callback that says so.
    frame: Option<wl_callback::WlCallback>,
    /// What the compositor last said of a window, as of its last configure.
    pub states: States,
    /// A window the compositor does not decorate, which draws its own title bar.
    pub csd: bool,
    pending_states: States,
    pending_size: (i32, i32),
    /// Where the compositor last put a popup, against its parent's
    /// window geometry.
    placed: Option<(i32, i32)>,
    default_size: (f32, f32),
    fractional_scale: Option<f32>,
    buffer_scale: i32,
    /// What the input method should know of it, while what is focused in it takes what one composes.
    ime: Option<ImeState>,
}

impl Window {
    /// Its window geometry's size, what the compositor sizes and places
    /// (logical pixels): the surface less the room around it.
    pub fn inner_size(&self) -> (f32, f32) {
        (self.size.0 - self.around.0, self.size.1 - self.around.1)
    }
}

struct Seat {
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    touch: Option<wl_touch::WlTouch>,
    /// The fingers down: their ids, the surface each touched, where it last
    /// was, and the serial of its going down.
    touches: Vec<(i32, WindowId, (f32, f32), u32)>,
    gestures: Option<zwp_pointer_gestures_v1::ZwpPointerGesturesV1>,
    pinch: Option<zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1>,
    cursor_device: Option<wp_cursor_shape_device_v1::WpCursorShapeDeviceV1>,
    /// The serial of the pointer's last entering, which setting its look needs.
    enter_serial: u32,
    pointer_window: Option<WindowId>,
    keyboard_window: Option<WindowId>,
    cursor: Cursor,
    xkb: Option<xkb::State>,
    mods: Mods,
    /// The serial of the last key or button pressed, which taking the clipboard needs.
    input_serial: u32,
    /// The serial of the last button pressed or finger put down, which
    /// having the compositor take the pointer (to move or resize a window,
    /// or to carry what is dragged out of it) needs: a key pressed since
    /// is not what holds the pointer down.
    press_serial: u32,
    /// What the wheel or touchpad moved in the pointer's frame so far, and
    /// whether it stopped.
    axis: (f32, f32),
    axis_stop: bool,
    /// Whether what came in this frame is a wheel's notches.
    axis_wheel: bool,
    /// Keys repeat this many times a second, after this many milliseconds held.
    repeat_rate: i32,
    repeat_delay: i32,
    /// The key held, and when it repeats next.
    repeat: Option<(u32, Instant)>,
}

pub(crate) struct State {
    compositor: wl_compositor::WlCompositor,
    wm_base: xdg_wm_base::XdgWmBase,
    dmabuf: zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    syncobjs: wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1,
    feedback: buffers::Feedback,
    decorations: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    dialogs: Option<xdg_wm_dialog_v1::XdgWmDialogV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    fractional: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    cursor_shapes: Option<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1>,
    data_manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    registry: wl_registry::WlRegistry,
    xdg_outputs: Option<zxdg_output_manager_v1::ZxdgOutputManagerV1>,
    screens: Vec<output::Screen>,
    seat: Seat,
    clipboard: clipboard::Clipboard,
    ime: ime::Ime,
    windows: Vec<(WindowId, Window)>,
    next_id: WindowId,
    events: Vec<(WindowId, Event)>,
    /// The `wl_display.sync` a roundtrip waits for, until it is answered.
    sync: Option<wl_callback::WlCallback>,
}

pub(crate) struct Platform {
    conn: Connection,
    socket: UnixStream,
    display: wl_display::WlDisplay,
    state: State,
    waker: Waker,
    /// What was sent did not all fit in the socket: the rest goes when it
    /// can take more.
    unsent: bool,
}

/// What the registry offered when the program started: name, interface
/// and version of each global.
struct Globals(Vec<(u32, String, u32)>);

impl Globals {
    /// Binds the first global of `T`'s interface, at `max` at most; none
    /// if there is none, or none of `min` at least.
    fn bind<T: ProxyType>(
        &self,
        registry: &wl_registry::WlRegistry,
        min: u32,
        max: u32,
    ) -> Option<T> {
        let wanted = T::interface().name;
        let (name, _, offered) = self.0.iter().find(|g| g.1 == wanted && g.2 >= min)?;
        Some(registry.bind(*name, max.min(*offered)))
    }

    /// The same, for a global the library cannot do without.
    fn need<T: ProxyType>(
        &self,
        registry: &wl_registry::WlRegistry,
        min: u32,
        max: u32,
    ) -> crate::Result<T> {
        self.bind(registry, min, max).ok_or_else(|| {
            let name = T::interface().name;
            crate::Error::missing(format!("the compositor has no {name} (version {min})"))
        })
    }
}

/// The compositor's socket: the one `WAYLAND_SOCKET` hands over, or the
/// one `WAYLAND_DISPLAY` names (under `XDG_RUNTIME_DIR` unless it is a
/// whole path), as libwayland finds it.
fn open_socket() -> std::io::Result<UnixStream> {
    use std::os::fd::FromRawFd;
    if let Some(fd) = std::env::var("WAYLAND_SOCKET")
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
    {
        // SAFETY: the program was started with this descriptor to talk to
        // the compositor on, which nothing else takes. Programs it starts
        // are not to find it, as libwayland has it; this runs before the
        // library starts any thread of its own.
        unsafe { std::env::remove_var("WAYLAND_SOCKET") };
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
        return Ok(UnixStream::from(fd));
    }
    let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
    let path = std::path::PathBuf::from(&display);
    let path = if path.is_absolute() {
        path
    } else {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "XDG_RUNTIME_DIR is not set")
        })?;
        std::path::Path::new(&runtime).join(display)
    };
    UnixStream::connect(path)
}

fn lost(why: &str) -> crate::Error {
    crate::Error::Wayland(why.into())
}

impl Platform {
    pub fn connect() -> crate::Result<Self> {
        let socket = open_socket().map_err(crate::Error::Connect)?;
        let conn = Connection::new();
        let display = wl_display::WlDisplay::from_proxy(conn.display());
        let registry = display.get_registry();
        // What the registry offers comes first, before any state to give
        // it to: it is read by itself.
        let mut offered = Vec::new();
        let done = display.sync();
        'globals: loop {
            send_all(&conn, &socket)?;
            wait(&socket, rustix::event::PollFlags::IN)?;
            recv(&conn, &socket)?;
            while let Some(raw) = conn.next_event()? {
                if raw.proxy() == done.proxy() {
                    break 'globals;
                }
                if let Some(protocols::wayland::client::Event::WlRegistry(
                    _,
                    wl_registry::Event::Global {
                        name,
                        interface,
                        version,
                    },
                )) = protocols::wayland::client::Event::decode(&raw)?
                {
                    offered.push((name, interface, version));
                }
            }
        }
        ext::connected(
            conn.clone(),
            registry.clone(),
            offered
                .iter()
                .map(|(name, interface, version)| Global {
                    name: *name,
                    interface: interface.clone(),
                    version: *version,
                })
                .collect(),
        );
        let globals = Globals(offered);
        let r = &registry;
        let compositor = globals.need(r, 4, 6)?;
        // Version 3 is where popups can be moved.
        let wm_base = globals.need(r, 3, 6)?;
        // Windows' pictures go only as dmabufs, each with its timeline:
        // the compositor is oriel, which has both.
        let dmabuf: zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1 = globals.need(r, 4, 4)?;
        let syncobjs = globals.need(r, 1, 1)?;
        dmabuf.get_default_feedback();
        let seat: Option<wl_seat::WlSeat> = globals.bind(r, 1, 7);
        let data_manager: Option<wl_data_device_manager::WlDataDeviceManager> =
            globals.bind(r, 1, 3);
        let text_inputs: Option<zwp_text_input_manager_v3::ZwpTextInputManagerV3> =
            globals.bind(r, 1, 1);
        let mut clipboard = clipboard::Clipboard::default();
        let mut ime = ime::Ime::default();
        if let Some(seat) = &seat {
            clipboard.device = data_manager.as_ref().map(|m| m.get_data_device(seat));
            ime.text_input = text_inputs.as_ref().map(|m| m.get_text_input(seat));
        }
        let state = State {
            compositor,
            wm_base,
            dmabuf,
            syncobjs,
            feedback: buffers::Feedback::default(),
            // ORIEL_UI_CSD=1 draws the title bar itself even where the
            // compositor would, to see how it looks elsewhere.
            decorations: globals
                .bind(r, 1, 1)
                .filter(|_| std::env::var_os("ORIEL_UI_CSD").is_none()),
            dialogs: globals.bind(r, 1, 1),
            viewporter: globals.bind(r, 1, 1),
            fractional: globals.bind(r, 1, 1),
            cursor_shapes: globals.bind(r, 1, 1),
            data_manager,
            // Bound before the screens, which each ask it for where they are.
            xdg_outputs: globals.bind(r, 1, 3),
            registry: registry.clone(),
            screens: Vec::new(),
            clipboard,
            ime,
            seat: Seat {
                seat,
                pointer: None,
                keyboard: None,
                touch: None,
                touches: Vec::new(),
                gestures: globals.bind(r, 1, 3),
                pinch: None,
                cursor_device: None,
                enter_serial: 0,
                pointer_window: None,
                keyboard_window: None,
                cursor: Cursor::Default,
                xkb: None,
                mods: Mods::default(),
                input_serial: 0,
                press_serial: 0,
                repeat_rate: 25,
                repeat_delay: 600,
                axis: (0.0, 0.0),
                axis_stop: false,
                axis_wheel: false,
                repeat: None,
            },
            windows: Vec::new(),
            next_id: 1,
            events: Vec::new(),
            sync: None,
        };
        let mut platform = Self {
            conn,
            socket,
            display,
            state,
            waker: Waker::new().map_err(crate::Error::io("making an eventfd"))?,
            unsent: false,
        };
        let outputs = globals.0.iter().filter(|g| g.1 == output::INTERFACE);
        for (name, _, version) in outputs {
            platform.state.add_output(*name, *version);
        }
        // The seat's capabilities and the screens, so that input works and
        // layer surfaces can be put on a screen from the start; and what
        // it reads.
        platform.roundtrip()?;
        if platform.state.feedback.main_device.is_none() {
            return Err(crate::Error::missing(
                "the compositor did not say which GPU it draws with",
            ));
        }
        Ok(platform)
    }

    /// Sends everything, and handles what comes until the compositor has
    /// answered all of it.
    fn roundtrip(&mut self) -> crate::Result<()> {
        self.state.sync = Some(self.display.sync());
        while self.state.sync.is_some() {
            send_all(&self.conn, &self.socket)?;
            wait(&self.socket, rustix::event::PollFlags::IN)?;
            recv(&self.conn, &self.socket)?;
            self.read_events()?;
        }
        Ok(())
    }

    /// Handles every event that has come.
    fn read_events(&mut self) -> crate::Result<()> {
        while let Some(raw) = self.conn.next_event()? {
            self.state.handle(&raw)?;
        }
        Ok(())
    }

    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }

    /// Window `id`'s surface.
    pub fn surface(&self, id: WindowId) -> Option<wl_surface::WlSurface> {
        self.window(id).map(|w| w.surface.clone())
    }

    /// The device the compositor draws with, as a `dev_t`.
    pub fn main_device(&self) -> u64 {
        self.state.feedback.main_device.unwrap_or_default()
    }

    /// The modifiers the compositor reads ARGB8888 with, best first.
    pub fn modifiers(&self) -> &[u64] {
        &self.state.feedback.modifiers
    }

    /// Attaches and commits the picture `h` says was drawn for window
    /// `id`, with whatever else was asked of the surface since its last
    /// commit.
    pub fn present(&mut self, id: WindowId, h: &crate::gpu::Handoff) {
        self.state.present(id, h);
    }

    /// Whether the compositor can be told to show only part of window
    /// `id`'s buffers, which can then be bigger than it.
    pub fn crops(&self, id: WindowId) -> bool {
        self.state.window(id).is_some_and(|w| w.viewport.is_some())
    }

    /// The window's buffers are gone (the device that drew them was lost):
    /// the compositor forgets them too, and keeps showing what it shows.
    pub fn forget_buffers(&mut self, id: WindowId) {
        if let Some(w) = self.state.window_mut(id) {
            w.buffers.destroy();
        }
    }

    /// A window, of `parent`'s if that is a window (the compositor keeps it
    /// above that one), a modal dialog of it if `modal`, and decorated by
    /// the compositor unless `own` (it draws its title bar itself).
    pub fn create_window(
        &mut self,
        title: &str,
        app_id: &str,
        size: (f32, f32),
        parent: Option<WindowId>,
        modal: bool,
        own: bool,
    ) -> WindowId {
        let s = &mut self.state;
        let parent = parent.and_then(|p| match &s.window(p)?.role {
            Role::Toplevel { toplevel, .. } => Some(toplevel.clone()),
            _ => None,
        });
        let (id, surface) = s.new_surface();
        let xdg = s.wm_base.get_xdg_surface(&surface);
        let toplevel = xdg.get_toplevel();
        toplevel.set_title(title);
        if !app_id.is_empty() {
            toplevel.set_app_id(app_id);
        }
        if let Some(p) = &parent {
            toplevel.set_parent(Some(p));
        }
        let dialog = s.dialogs.as_ref().filter(|_| modal).map(|m| {
            let d = m.get_xdg_dialog(&toplevel);
            d.set_modal();
            d
        });
        let decoration = s.decorations.as_ref().map(|m| {
            let d = m.get_toplevel_decoration(&toplevel);
            d.set_mode(match own {
                true => zxdg_toplevel_decoration_v1::Mode::ClientSide,
                false => zxdg_toplevel_decoration_v1::Mode::ServerSide,
            });
            d
        });
        // Until the compositor says it decorates it, it is decorated here
        // (or by the view, if `own`).
        let csd = own || decoration.is_none();
        s.add_window(
            id,
            surface,
            Some(xdg),
            Role::Toplevel {
                toplevel,
                decoration,
                dialog,
            },
            size,
        );
        if let Some(w) = s.window_mut(id) {
            w.csd = csd;
        }
        id
    }

    /// A surface given `role` for `window`, `size` big wherever the
    /// compositor leaves it to the surface. An error if the role cannot be
    /// given (`SurfaceRole::give`), and there is no surface then.
    pub fn create_given(
        &mut self,
        role: Rc<dyn SurfaceRole>,
        window: WindowRef,
        size: (f32, f32),
    ) -> crate::Result<WindowId> {
        let s = &mut self.state;
        let (id, surface) = s.new_surface();
        if let Err(e) = role.give(&surface, window) {
            surface.destroy();
            return Err(e);
        }
        s.add_window(id, surface, None, Role::Given { role, window }, size);
        Ok(id)
    }

    pub fn outputs(&self) -> Vec<Output> {
        let ready = self.state.screens.iter().filter(|s| s.ready);
        ready.map(|s| s.info.clone()).collect()
    }

    /// Lets the user move the window with the pointer that is pressed now
    /// (the serial is that press's).
    pub fn start_move(&self, id: WindowId) {
        if let (Some(t), Some(seat)) = (self.toplevel(id), &self.state.seat.seat) {
            t.r#move(seat, self.state.seat.press_serial);
        }
    }

    /// Lets the user resize the window by `edge` with the pointer pressed now.
    pub fn start_resize(&self, id: WindowId, edge: Edge) {
        use xdg_toplevel::ResizeEdge as R;
        let edge = match edge {
            Edge::Top => R::Top,
            Edge::Bottom => R::Bottom,
            Edge::Left => R::Left,
            Edge::Right => R::Right,
            Edge::TopLeft => R::TopLeft,
            Edge::TopRight => R::TopRight,
            Edge::BottomLeft => R::BottomLeft,
            Edge::BottomRight => R::BottomRight,
        };
        if let (Some(t), Some(seat)) = (self.toplevel(id), &self.state.seat.seat) {
            t.resize(seat, self.state.seat.press_serial, edge);
        }
    }

    /// A popup of window `parent`, `size` big, put against `anchor` (logical
    /// pixels of the parent) as `placement` says. With `grab` it takes the
    /// pointer and keyboard, so the last key or button pressed must have
    /// opened it, and the compositor closes it (`Event::Close`) on a click
    /// in another program. Without `input` the pointer goes through it.
    pub fn create_popup(
        &mut self,
        parent: WindowId,
        anchor: [i32; 4],
        size: (f32, f32),
        placement: Placement,
        grab: bool,
        input: bool,
    ) -> Option<WindowId> {
        let s = &mut self.state;
        let p = s.window(parent)?;
        let (parent_xdg, parent_role) = match &p.role {
            Role::Given { role, window } => (None, Some((role.clone(), *window))),
            _ => (p.xdg.clone(), None),
        };
        let (id, surface) = s.new_surface();
        let xdg = s.wm_base.get_xdg_surface(&surface);
        let positioner = s.positioner(parent, anchor, size, placement);
        // A popup of a surface with a role of a crate's own is made
        // without a parent and given to it, as layer-shell has it.
        let popup = xdg.get_popup(parent_xdg.as_ref(), &positioner);
        positioner.destroy();
        if let Some((role, window)) = parent_role
            && !role.adopt(window, &popup)
        {
            log::warn!("a surface of that role has no popups");
            popup.destroy();
            xdg.destroy();
            surface.destroy();
            return None;
        }
        if grab && let Some(seat) = &s.seat.seat {
            popup.grab(seat, s.seat.input_serial);
        }
        if !input {
            let none = s.compositor.create_region();
            surface.set_input_region(Some(&none));
            none.destroy();
        }
        s.add_window(id, surface, Some(xdg), Role::Popup { popup, parent }, size);
        Some(id)
    }

    /// Where the compositor last put a popup's box, in logical pixels of
    /// its parent's surface (as its anchor is given); `None` until it has.
    pub fn popup_place(&self, id: WindowId) -> Option<(i32, i32)> {
        let w = self.state.window(id)?;
        let Role::Popup { parent, .. } = &w.role else {
            return None;
        };
        let (x, y) = w.placed?;
        let [gx, gy, ..] = self
            .state
            .window(*parent)
            .and_then(|p| p.geometry)
            .unwrap_or_default();
        Some((x + gx, y + gy))
    }

    /// Moves a popup to a new anchor or gives it a new size.
    pub fn reposition_popup(
        &mut self,
        id: WindowId,
        anchor: [i32; 4],
        size: (f32, f32),
        placement: Placement,
    ) {
        let s = &mut self.state;
        let Some(&Role::Popup { parent, .. }) = s.window(id).map(|w| &w.role) else {
            return;
        };
        let positioner = s.positioner(parent, anchor, size, placement);
        if let Some(w) = s.window_mut(id)
            && let Role::Popup { popup, .. } = &w.role
        {
            w.default_size = size;
            popup.reposition(&positioner, 0);
        }
        positioner.destroy();
    }

    /// Where a popup's (or a window's) box is in its surface, `size` big
    /// (logical pixels): the window geometry the compositor places, the
    /// rest being room for its shadows. With `reach`, only the box and as
    /// far around it as that (within the surface, for a window's edges
    /// that resize it) takes the pointer, so that a press on its shadow is
    /// for what is under it. It holds from the surface's next commit, with
    /// the frame drawn so.
    pub fn set_content(
        &mut self,
        id: WindowId,
        content: [i32; 4],
        size: (f32, f32),
        reach: Option<i32>,
    ) {
        let s = &mut self.state;
        let Some(w) = s.window_mut(id) else {
            return;
        };
        if w.geometry == Some(content)
            && w.around == (size.0 - content[2] as f32, size.1 - content[3] as f32)
        {
            return;
        }
        let [x, y, cw, ch] = content;
        if let Some(xdg) = &w.xdg {
            xdg.set_window_geometry(x, y, cw.max(1), ch.max(1));
        }
        w.geometry = Some(content);
        w.around = (size.0 - cw as f32, size.1 - ch as f32);
        if let Some(d) = reach {
            let (x0, y0) = ((x - d).max(0), (y - d).max(0));
            let x1 = (x + cw + d).min(size.0.round() as i32);
            let y1 = (y + ch + d).min(size.1.round() as i32);
            let region = s.compositor.create_region();
            region.add(x0, y0, x1 - x0, y1 - y0);
            if let Some(w) = s.window(id) {
                w.surface.set_input_region(Some(&region));
            }
            region.destroy();
        }
        s.update(id);
    }

    fn toplevel(&self, id: WindowId) -> Option<&xdg_toplevel::XdgToplevel> {
        match &self.window(id)?.role {
            Role::Toplevel { toplevel, .. } => Some(toplevel),
            _ => None,
        }
    }

    pub fn set_title(&self, id: WindowId, title: &str) {
        if let Some(t) = self.toplevel(id) {
            t.set_title(title);
        }
    }

    /// The smallest and largest the window may be made (logical pixels;
    /// 0 is no limit). They hold from the window's next commit.
    pub fn set_size_limits(&self, id: WindowId, min: (f32, f32), max: (f32, f32)) {
        if let Some(t) = self.toplevel(id) {
            t.set_min_size(min.0.round() as i32, min.1.round() as i32);
            t.set_max_size(max.0.round() as i32, max.1.round() as i32);
        }
    }

    pub fn set_maximized(&self, id: WindowId, on: bool) {
        if let Some(t) = self.toplevel(id) {
            if on {
                t.set_maximized()
            } else {
                t.unset_maximized()
            }
        }
    }

    pub fn set_fullscreen(&self, id: WindowId, on: bool) {
        if let Some(t) = self.toplevel(id) {
            if on {
                t.set_fullscreen(None)
            } else {
                t.unset_fullscreen()
            }
        }
    }

    pub fn minimize(&self, id: WindowId) {
        if let Some(t) = self.toplevel(id) {
            t.set_minimized();
        }
    }

    /// Call after what draws into the window is gone, and after its popups.
    pub fn destroy_window(&mut self, id: WindowId) {
        let Some(i) = self.state.windows.iter().position(|(w, _)| *w == id) else {
            return;
        };
        let (_, mut w) = self.state.windows.remove(i);
        if let Some(v) = w.viewport {
            v.destroy();
        }
        if let Some(f) = w.fractional {
            f.destroy();
        }
        w.buffers.destroy();
        w.syncobj.destroy();
        match w.role {
            Role::Toplevel {
                toplevel,
                decoration,
                dialog,
            } => {
                if let Some(d) = decoration {
                    d.destroy();
                }
                if let Some(d) = dialog {
                    d.destroy();
                }
                toplevel.destroy();
            }
            Role::Popup { popup, .. } => popup.destroy(),
            Role::Given { role, window } => role.gone(window),
            Role::Icon => {}
        }
        if let Some(x) = w.xdg {
            x.destroy();
        }
        w.surface.destroy();
        let seat = &mut self.state.seat;
        if seat.pointer_window == Some(id) {
            seat.pointer_window = None;
        }
        if seat.keyboard_window == Some(id) {
            seat.keyboard_window = None;
            seat.repeat = None;
        }
        self.state.sync_ime();
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.state
            .windows
            .iter()
            .find(|(w, _)| *w == id)
            .map(|(_, w)| w)
    }

    /// Asks to be told when the frame about to be presented is shown.
    pub fn request_frame(&mut self, id: WindowId) {
        if let Some(w) = self.state.window_mut(id) {
            w.frame = Some(w.surface.frame());
            w.frame_pending = true;
        }
    }

    /// A frame asked for was never drawn, so nothing will say it was
    /// shown: the window may be drawn without waiting for that.
    pub fn forget_frame(&mut self, id: WindowId) {
        if let Some(w) = self.state.window_mut(id) {
            w.frame_pending = false;
        }
    }

    /// The pointer's look while over the window it is in.
    pub fn set_cursor(&mut self, cursor: Cursor) {
        let seat = &mut self.state.seat;
        if seat.cursor != cursor {
            seat.cursor = cursor;
            seat.apply_cursor();
        }
    }

    /// What the input method should know of window `id`: `None` when
    /// nothing in it that it could write into is focused. It is told by
    /// `sync_ime`.
    pub fn set_ime(&mut self, id: WindowId, ime: Option<ImeState>) {
        if let Some(w) = self.state.window_mut(id) {
            w.ime = ime;
        }
    }

    /// Tells the input method what changed of what it should know.
    pub fn sync_ime(&mut self) {
        self.state.sync_ime();
    }

    /// Puts what the program copied on the clipboard.
    pub fn set_clipboard(&mut self, content: Rc<crate::dnd::Content>) {
        self.state.set_clipboard(content);
    }

    /// What surface `window` would take where a drag over it is now
    /// (`Event::DropEnter`, `DropMove`): what the compositor shows, and
    /// what the program it comes from is told.
    pub fn accept_drop(&mut self, window: WindowId, take: Option<crate::dnd::Take>) {
        self.state.accept_drop(window, take);
    }

    /// Has the compositor carry what the user began to drag out of surface
    /// `window`, with the mouse or the finger that pressed it; the pointer
    /// is the compositor's until it is over, which the `Give` is told.
    /// `icon` is the surface that shows it (`create_icon`), which comes
    /// as `Event::Close` when it is no longer wanted.
    pub fn start_drag(
        &mut self,
        window: WindowId,
        out: crate::ui::DragOut,
        icon: Option<WindowId>,
    ) {
        self.state.start_drag(window, out, icon);
    }

    /// A surface for the picture of what is dragged out (`start_drag`),
    /// `size` big at `scale`, which the pointer holds at `hold` from its
    /// top left corner. It waits for nothing to be drawn, takes no input,
    /// and stays that size.
    pub fn create_icon(
        &mut self,
        size: (f32, f32),
        hold: (f32, f32),
        scale: f32,
    ) -> Option<WindowId> {
        let s = &mut self.state;
        s.data_manager.as_ref()?;
        let (id, surface) = s.new_surface();
        s.add_window(id, surface, None, Role::Icon, size);
        let w = s.window_mut(id)?;
        // With its first picture, which is put so that the pointer is
        // there in it; a compositor too old to be told puts its corner at
        // the pointer.
        if w.surface.version() >= 5 {
            w.surface
                .offset(-hold.0.round() as i32, -hold.1.round() as i32);
        }
        w.configured = true;
        match &w.viewport {
            Some(v) => {
                w.scale = scale;
                v.set_destination(
                    size.0.round().max(1.0) as i32,
                    size.1.round().max(1.0) as i32,
                );
            }
            None => {
                w.scale = scale.round().max(1.0);
                w.surface.set_buffer_scale(w.scale as i32);
            }
        }
        Some(id)
    }

    /// Sends what was asked, waits for the compositor (at most `timeout`,
    /// if one is given, or until one of `waits` is readable) and returns
    /// what it said.
    pub fn dispatch(
        &mut self,
        timeout: Option<Duration>,
        waits: &[BorrowedFd],
    ) -> crate::Result<Vec<(WindowId, Event)>> {
        use rustix::event::{PollFd, PollFlags};
        self.state.start_reads();
        self.state.repeat_key(Instant::now());
        if !self.state.events.is_empty() {
            return Ok(std::mem::take(&mut self.state.events));
        }
        self.send()?;
        let now = Instant::now();
        let repeat = self
            .state
            .seat
            .repeat
            .map(|(_, at)| at.saturating_duration_since(now));
        let timeout = match (timeout, repeat) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let (from_compositor, writable, woken, read) = {
            let socket = match self.unsent {
                true => PollFlags::IN | PollFlags::OUT,
                false => PollFlags::IN,
            };
            let waker = self.waker.fd();
            let mut fds = vec![
                PollFd::new(&self.socket, socket),
                PollFd::new(&waker, PollFlags::IN),
            ];
            for r in &self.state.clipboard.reads {
                fds.push(PollFd::new(&r.fd, PollFlags::IN));
            }
            let pipes = fds.len();
            for w in waits {
                fds.push(PollFd::new(w, PollFlags::IN));
            }
            let ts = timeout.map(|t| rustix::time::Timespec {
                tv_sec: t.as_secs() as i64,
                tv_nsec: t.subsec_nanos() as i64,
            });
            match rustix::event::poll(&mut fds, ts.as_ref()) {
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(e) => return Err(crate::Error::io("waiting on the compositor")(e.into())),
            }
            let ready = |f: &PollFd| !f.revents().is_empty();
            let socket = fds[0].revents();
            (
                socket.intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR),
                socket.contains(PollFlags::OUT),
                ready(&fds[1]),
                fds[2..pipes].iter().any(ready),
            )
        };
        if writable {
            self.send()?;
        }
        if from_compositor {
            recv(&self.conn, &self.socket)?;
        }
        if read {
            self.state.read_pipes();
        }
        if woken {
            let mut buf = [0u8; 8];
            let _ = rustix::io::read(self.waker.fd(), &mut buf);
            self.state.events.push((0, Event::Wake));
        }
        self.read_events()?;
        self.state.repeat_key(Instant::now());
        Ok(std::mem::take(&mut self.state.events))
    }

    /// Sends as much of what was asked as the socket takes now.
    fn send(&mut self) -> crate::Result<()> {
        let all = self
            .conn
            .flush(&self.socket)
            .map_err(crate::Error::io("writing to the compositor"))?;
        self.unsent = !all;
        // The compositor has the pipes it was given (the connection sent
        // copies of them): ours of their write ends go.
        self.state.clipboard.sent_fds.clear();
        Ok(())
    }

    /// Sends what is left to send, waiting for the socket if it is full.
    pub fn flush(&self) -> crate::Result<()> {
        send_all(&self.conn, &self.socket)
    }
}

/// Sends everything queued on `conn`, waiting while the socket is full.
fn send_all(conn: &Connection, socket: &UnixStream) -> crate::Result<()> {
    while !conn
        .flush(socket)
        .map_err(crate::Error::io("writing to the compositor"))?
    {
        wait(socket, rustix::event::PollFlags::OUT)?;
    }
    Ok(())
}

/// Waits until the socket is ready as `flags` say.
fn wait(socket: &UnixStream, flags: rustix::event::PollFlags) -> crate::Result<()> {
    let mut fds = [rustix::event::PollFd::new(socket, flags)];
    match rustix::event::poll(&mut fds, None) {
        Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
        Err(e) => Err(crate::Error::io("waiting on the compositor")(e.into())),
    }
}

/// Reads once from the socket, without blocking.
fn recv(conn: &Connection, socket: &UnixStream) -> crate::Result<()> {
    match conn.recv(socket) {
        Ok(0) => Err(lost("the compositor closed the connection")),
        Ok(_) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(crate::Error::io("reading from the compositor")(e)),
    }
}

impl State {
    /// A surface, and an id for it, before its role.
    fn new_surface(&mut self) -> (WindowId, wl_surface::WlSurface) {
        let id = self.next_id;
        self.next_id += 1;
        let surface = self.compositor.create_surface();
        (id, surface)
    }

    fn add_window(
        &mut self,
        id: WindowId,
        surface: wl_surface::WlSurface,
        xdg: Option<xdg_surface::XdgSurface>,
        role: Role,
        size: (f32, f32),
    ) {
        let viewport = self.viewporter.as_ref().map(|v| v.get_viewport(&surface));
        let fractional = self
            .fractional
            .as_ref()
            .map(|f| f.get_fractional_scale(&surface));
        let syncobj = self.syncobjs.get_surface(&surface);
        // The first commit, with no buffer, asks for the first configure;
        // a role may be configured without it (a lock surface), and not
        // commit until it has acknowledged that.
        let commits_first = match &role {
            Role::Given { role, .. } => role.commits_first(),
            _ => true,
        };
        if commits_first {
            surface.commit();
        }
        self.windows.push((
            id,
            Window {
                surface,
                xdg,
                role,
                viewport,
                fractional,
                syncobj,
                buffers: buffers::Buffers::default(),
                configured: false,
                size,
                geometry: None,
                around: (0.0, 0.0),
                scale: 1.0,
                frame_pending: false,
                frame: None,
                states: States::default(),
                csd: false,
                pending_states: States::default(),
                pending_size: (0, 0),
                placed: None,
                default_size: size,
                fractional_scale: None,
                buffer_scale: 1,
                ime: None,
            },
        ));
    }

    /// Where to put a popup `size` big (its window geometry) against
    /// `anchor`, in the surface of `parent`, whose window geometry that is
    /// measured from for the compositor.
    fn positioner(
        &self,
        parent: WindowId,
        [x, y, w, h]: [i32; 4],
        size: (f32, f32),
        placement: Placement,
    ) -> xdg_positioner::XdgPositioner {
        use xdg_positioner::{Anchor, ConstraintAdjustment as Adjust, Gravity};
        let [gx, gy, ..] = self
            .window(parent)
            .and_then(|w| w.geometry)
            .unwrap_or_default();
        let p = self.wm_base.create_positioner();
        p.set_size(size.0.ceil().max(1.0) as i32, size.1.ceil().max(1.0) as i32);
        p.set_anchor_rect(x - gx, y - gy, w.max(1), h.max(1));
        let (anchor, gravity, adjust) = match placement {
            Placement::Below => (Anchor::BottomLeft, Gravity::BottomRight, Adjust::FLIP_Y),
            Placement::Above => (Anchor::TopLeft, Gravity::TopRight, Adjust::FLIP_Y),
            Placement::AboveCentered => (Anchor::Top, Gravity::Top, Adjust::FLIP_Y),
            Placement::RightCentered => (Anchor::Right, Gravity::Right, Adjust::FLIP_X),
            Placement::Right => (Anchor::TopRight, Gravity::BottomRight, Adjust::FLIP_X),
            Placement::Left => (Anchor::TopLeft, Gravity::BottomLeft, Adjust::FLIP_X),
        };
        p.set_anchor(anchor);
        p.set_gravity(gravity);
        p.set_constraint_adjustment(adjust | Adjust::SLIDE_X | Adjust::SLIDE_Y);
        p
    }

    fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.iter().find(|(w, _)| *w == id).map(|(_, w)| w)
    }

    fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.windows
            .iter_mut()
            .find(|(w, _)| *w == id)
            .map(|(_, w)| w)
    }

    /// Works out the window's size and scale after a configure or a new
    /// scale, and tells the compositor how its buffer maps to it.
    fn update(&mut self, id: WindowId) {
        let has_viewport;
        let changed;
        {
            let Some(w) = self.window_mut(id) else {
                return;
            };
            // What the compositor leaves to it (0) is the size it asked for.
            let pick = |given: i32, own: f32| if given > 0 { given as f32 } else { own };
            let size = (
                pick(w.pending_size.0, w.default_size.0) + w.around.0,
                pick(w.pending_size.1, w.default_size.1) + w.around.1,
            );
            let scale = w.fractional_scale.unwrap_or(w.buffer_scale as f32);
            has_viewport = w.viewport.is_some();
            // Without viewporter only whole scales can be shown.
            let scale = if has_viewport {
                scale
            } else {
                scale.round().max(1.0)
            };
            changed =
                size != w.size || scale != w.scale || !w.configured || w.states != w.pending_states;
            w.states = w.pending_states;
            w.size = size;
            w.scale = scale;
            if let Some(v) = &w.viewport {
                // A layer surface held to two edges is 0 that way until the
                // compositor says how big, and a viewport may not be 0.
                let (dw, dh) = (size.0.round() as i32, size.1.round() as i32);
                if dw > 0 && dh > 0 {
                    v.set_destination(dw, dh);
                }
            } else {
                w.surface.set_buffer_scale(scale as i32);
            }
        }
        if changed {
            self.events.push((id, Event::Changed));
        }
    }
}

impl State {
    /// A key event for evdev code `key`, as the keymap and modifiers make it now.
    fn key_event(&mut self, key: u32, pressed: bool, repeated: bool) {
        let s = &self.seat;
        let (Some(id), Some(st)) = (s.keyboard_window, &s.xkb) else {
            return;
        };
        // Evdev codes are 8 below xkb's.
        let code = xkb::Keycode::new(key + 8);
        let sym = st.key_get_one_sym(code);
        let mut text = st.key_get_utf8(code);
        if text.chars().all(char::is_control) {
            text.clear();
        }
        self.events.push((
            id,
            Event::Key {
                sym,
                text,
                pressed,
                repeated,
                mods: s.mods,
            },
        ));
    }

    /// Presses the held key again if it is time.
    fn repeat_key(&mut self, now: Instant) {
        let Some((key, at)) = self.seat.repeat else {
            return;
        };
        if now < at {
            return;
        }
        let interval = Duration::from_secs(1) / self.seat.repeat_rate.max(1) as u32;
        self.seat.repeat = Some((key, (at + interval).max(now)));
        self.key_event(key, true, true);
    }
}

impl Seat {
    fn apply_cursor(&self) {
        if let Some(d) = &self.cursor_device {
            let shape = match self.cursor {
                Cursor::Default => Shape::Default,
                Cursor::Pointer => Shape::Pointer,
                Cursor::Text => Shape::Text,
                Cursor::Move => Shape::Move,
                Cursor::Grab => Shape::Grab,
                Cursor::Grabbing => Shape::Grabbing,
                Cursor::NotAllowed => Shape::NotAllowed,
                Cursor::ResizeN => Shape::NResize,
                Cursor::ResizeS => Shape::SResize,
                Cursor::ResizeE => Shape::EResize,
                Cursor::ResizeW => Shape::WResize,
                Cursor::ResizeNe => Shape::NeResize,
                Cursor::ResizeNw => Shape::NwResize,
                Cursor::ResizeSe => Shape::SeResize,
                Cursor::ResizeSw => Shape::SwResize,
                Cursor::ColResize => Shape::ColResize,
                Cursor::RowResize => Shape::RowResize,
            };
            d.set_shape(self.enter_serial, shape);
        }
    }
}

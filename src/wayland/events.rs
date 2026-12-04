//! What the compositor says, one event at a time: each is decoded as the
//! protocol it is of (the generated `Event` enum of each), and handled
//! by the object it was sent to, which is found among the library's own
//! (`State::windows`, the seat, the screens…). Events for objects the
//! library did not make, or that say nothing it needs, are let go of.

use std::time::{Duration, Instant};

use super::role::Said;

use protocols::fractional_scale_v1::client::{self as fractional, wp_fractional_scale_v1};
use protocols::pointer_gestures_v1::client::{self as gestures, zwp_pointer_gesture_pinch_v1};
use protocols::wayland::client::{
    self as core, wl_callback, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_surface, wl_touch,
};
use protocols::xdg_decoration::client::{self as decoration, zxdg_toplevel_decoration_v1};
use protocols::xdg_shell::client::{self as xdg, xdg_popup, xdg_surface, xdg_toplevel};
use wire::{ConnectionError, RawEvent};
use xkbcommon::xkb;

use super::{Cursor, Event, Mods, Phase, State, States, Window, WindowId};

/// How far the compositor tells a notch of the wheel as, in pixels.
const TOLD_NOTCH: f32 = 15.0;

impl State {
    /// Handles one event, of whatever protocol it is.
    pub(super) fn handle(&mut self, raw: &RawEvent) -> Result<(), ConnectionError> {
        // An object a crate outside listens to is its own.
        if super::ext::deliver(raw) {
            // What it said of a surface with a role of its own.
            self.said();
            return Ok(());
        }
        if let Some(e) = core::Event::decode(raw)? {
            self.core(e);
        } else if let Some(e) = xdg::Event::decode(raw)? {
            self.xdg(e);
        } else if let Some(e) = protocols::linux_dmabuf::client::Event::decode(raw)? {
            self.dmabuf(e);
        } else if let Some(e) = protocols::text_input_v3::client::Event::decode(raw)? {
            self.text_input(e);
        } else if let Some(e) = protocols::xdg_output_v1::client::Event::decode(raw)? {
            self.xdg_output(e);
        } else if let Some(e) = fractional::Event::decode(raw)? {
            let fractional::Event::WpFractionalScaleV1(f, e) = e;
            let wp_fractional_scale_v1::Event::PreferredScale { scale } = e;
            if let Some((id, w)) = self.find(|w| w.fractional.as_ref() == Some(&f)) {
                w.fractional_scale = Some(scale as f32 / 120.0);
                self.update(id);
            }
        } else if let Some(e) = decoration::Event::decode(raw)? {
            let decoration::Event::ZxdgToplevelDecorationV1(d, e) = e;
            let zxdg_toplevel_decoration_v1::Event::Configure { mode } = e;
            self.decoration(&d, mode);
        } else if let Some(gestures::Event::ZwpPointerGesturePinchV1(_, e)) =
            gestures::Event::decode(raw)?
        {
            self.pinch(e);
        }
        Ok(())
    }

    /// The window a predicate picks, with its id.
    pub(super) fn find(&mut self, f: impl Fn(&Window) -> bool) -> Option<(WindowId, &mut Window)> {
        self.windows
            .iter_mut()
            .find(|(_, w)| f(w))
            .map(|(id, w)| (*id, w))
    }

    /// The window whose surface it is.
    pub(super) fn window_of(&self, surface: &wl_surface::WlSurface) -> Option<WindowId> {
        let found = self.windows.iter().find(|(_, w)| w.surface == *surface);
        found.map(|(id, _)| *id)
    }

    fn core(&mut self, event: core::Event) {
        use core::Event as E;
        match event {
            E::WlRegistry(_, e) => match e {
                // Of the globals that come and go later, only screens are followed.
                wl_registry::Event::Global {
                    name,
                    interface,
                    version,
                } => {
                    if interface == super::output::INTERFACE {
                        self.add_output(name, version);
                    }
                    super::ext::global_changed(
                        Some(super::Global {
                            name,
                            interface,
                            version,
                        }),
                        None,
                    );
                }
                wl_registry::Event::GlobalRemove { name } => {
                    self.remove_output(name);
                    super::ext::global_changed(None, Some(name));
                }
            },
            E::WlCallback(cb, wl_callback::Event::Done { .. }) => {
                if self.sync.as_ref() == Some(&cb) {
                    self.sync = None;
                } else if let Some((id, w)) = self.find(|w| w.frame.as_ref() == Some(&cb)) {
                    w.frame = None;
                    w.frame_pending = false;
                    self.events.push((id, Event::Frame));
                }
            }
            E::WlSurface(surface, wl_surface::Event::PreferredBufferScale { factor }) => {
                if let Some((id, w)) = self.find(|w| w.surface == surface) {
                    w.buffer_scale = factor.max(1);
                    self.update(id);
                }
            }
            E::WlSeat(seat, wl_seat::Event::Capabilities { capabilities }) => {
                self.capabilities(&seat, capabilities)
            }
            E::WlPointer(_, e) => self.pointer(e),
            E::WlKeyboard(_, e) => self.keyboard(e),
            E::WlTouch(_, e) => self.touch(e),
            E::WlOutput(output, e) => self.output(&output, e),
            E::WlDataDevice(_, e) => self.data_device(e),
            E::WlDataOffer(offer, e) => self.data_offer(&offer, e),
            E::WlDataSource(source, e) => self.data_source(&source, e),
            _ => {}
        }
    }

    fn xdg(&mut self, event: xdg::Event) {
        use xdg::Event as E;
        match event {
            E::XdgWmBase(base, e) => {
                let xdg::xdg_wm_base::Event::Ping { serial } = e;
                base.pong(serial);
            }
            E::XdgSurface(xdg, xdg_surface::Event::Configure { serial }) => {
                xdg.ack_configure(serial);
                if let Some((id, _)) = self.find(|w| w.xdg.as_ref() == Some(&xdg)) {
                    self.update(id);
                    if let Some(w) = self.window_mut(id) {
                        w.configured = true;
                    }
                }
            }
            E::XdgPopup(popup, e) => {
                let ours = |w: &Window| matches!(&w.role, super::Role::Popup { popup: p, .. } if *p == popup);
                let Some((id, w)) = self.find(ours) else {
                    return;
                };
                match e {
                    xdg_popup::Event::Configure {
                        x,
                        y,
                        width,
                        height,
                    } => {
                        w.pending_size = (width, height);
                        w.placed = Some((x, y));
                    }
                    xdg_popup::Event::PopupDone => self.events.push((id, Event::Close)),
                    _ => {}
                }
            }
            E::XdgToplevel(toplevel, e) => {
                let ours = |w: &Window| matches!(&w.role, super::Role::Toplevel { toplevel: t, .. } if *t == toplevel);
                let Some((id, w)) = self.find(ours) else {
                    return;
                };
                match e {
                    xdg_toplevel::Event::Configure {
                        width,
                        height,
                        states,
                    } => {
                        w.pending_size = (width, height);
                        let mut st = States::default();
                        for v in states.as_chunks::<4>().0 {
                            use xdg_toplevel::State as S;
                            match S::from_raw(u32::from_ne_bytes(*v)) {
                                Some(S::Maximized) => st.maximized = true,
                                Some(S::Fullscreen) => st.fullscreen = true,
                                Some(S::Activated) => st.activated = true,
                                _ => {}
                            }
                        }
                        w.pending_states = st;
                    }
                    xdg_toplevel::Event::Close => self.events.push((id, Event::Close)),
                    _ => {}
                }
            }
        }
    }

    /// Whether the compositor decorates a window, which holds from the
    /// configure that follows.
    fn decoration(
        &mut self,
        d: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        mode: zxdg_toplevel_decoration_v1::Mode,
    ) {
        let ours = |w: &Window| matches!(&w.role, super::Role::Toplevel { decoration: Some(x), .. } if x == d);
        let Some((id, w)) = self.find(ours) else {
            return;
        };
        let csd = mode != zxdg_toplevel_decoration_v1::Mode::ServerSide;
        if csd != w.csd {
            w.csd = csd;
            if w.configured {
                self.events.push((id, Event::Changed));
            }
        }
    }

    /// Takes in what crates said of surfaces with roles of their own
    /// (`role::configured`, `role::closed`).
    fn said(&mut self) {
        for (surface, said) in super::role::take_said() {
            let Some((id, w)) = self.find(|w| w.surface == surface) else {
                continue;
            };
            match said {
                Said::Configured(width, height) => {
                    w.pending_size = (width as i32, height as i32);
                    self.update(id);
                    if let Some(w) = self.window_mut(id) {
                        w.configured = true;
                    }
                }
                Said::Closed => self.events.push((id, Event::Close)),
            }
        }
    }

    fn capabilities(&mut self, seat: &wl_seat::WlSeat, caps: wl_seat::Capability) {
        let s = &mut self.seat;
        let pointer = caps.contains(wl_seat::Capability::POINTER);
        if pointer && s.pointer.is_none() {
            let p = seat.get_pointer();
            s.cursor_device = self.cursor_shapes.as_ref().map(|m| m.get_pointer(&p));
            s.pinch = s.gestures.as_ref().map(|g| g.get_pinch_gesture(&p));
            s.pointer = Some(p);
        } else if !pointer && let Some(p) = s.pointer.take() {
            if let Some(d) = s.cursor_device.take() {
                d.destroy();
            }
            if let Some(g) = s.pinch.take() {
                g.destroy();
            }
            p.release();
        }
        let touch = caps.contains(wl_seat::Capability::TOUCH);
        if touch && s.touch.is_none() {
            s.touch = Some(seat.get_touch());
        } else if !touch && let Some(t) = s.touch.take() {
            t.release();
        }
        let keyboard = caps.contains(wl_seat::Capability::KEYBOARD);
        if keyboard && s.keyboard.is_none() {
            s.keyboard = Some(seat.get_keyboard());
        } else if !keyboard && let Some(k) = s.keyboard.take() {
            // As if it left: no key is held any more, and none repeats.
            s.repeat = None;
            k.release();
            if let Some(id) = s.keyboard_window.take() {
                self.events.push((id, Event::Focus(false)));
            }
        }
    }

    fn pointer(&mut self, event: wl_pointer::Event) {
        use wl_pointer::Event as E;
        match event {
            E::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                let window = self.window_of(&surface);
                let s = &mut self.seat;
                s.enter_serial = serial;
                s.pointer_window = window;
                s.cursor = Cursor::Default;
                s.apply_cursor();
                if let Some(id) = window {
                    let (x, y) = (surface_x.to_f64() as f32, surface_y.to_f64() as f32);
                    self.events.push((id, Event::PointerMove { x, y }));
                }
            }
            E::Leave { .. } => {
                if let Some(id) = self.seat.pointer_window.take() {
                    self.events.push((id, Event::PointerLeave));
                }
            }
            E::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if let Some(id) = self.seat.pointer_window {
                    let (x, y) = (surface_x.to_f64() as f32, surface_y.to_f64() as f32);
                    self.events.push((id, Event::PointerMove { x, y }));
                }
            }
            E::Button {
                serial,
                button,
                state,
                ..
            } => {
                let s = &mut self.seat;
                if let Some(id) = s.pointer_window {
                    let pressed = state == wl_pointer::ButtonState::Pressed;
                    if pressed {
                        s.input_serial = serial;
                        s.press_serial = serial;
                    }
                    let mods = s.mods;
                    let event = Event::Button {
                        button,
                        pressed,
                        mods,
                    };
                    self.events.push((id, event));
                    if pressed {
                        self.drag_never_began();
                    }
                }
            }
            E::Axis { axis, value, .. } => {
                let v = value.to_f64() as f32;
                let s = &mut self.seat;
                match axis {
                    wl_pointer::Axis::VerticalScroll => s.axis.1 += v,
                    wl_pointer::Axis::HorizontalScroll => s.axis.0 += v,
                }
            }
            E::AxisSource { axis_source } => {
                self.seat.axis_wheel = axis_source == wl_pointer::AxisSource::Wheel;
            }
            E::AxisStop { .. } => self.seat.axis_stop = true,
            // What came in the frame goes as one.
            E::Frame => {
                let s = &mut self.seat;
                let (mut dx, mut dy) = std::mem::take(&mut s.axis);
                let stop = std::mem::take(&mut s.axis_stop);
                // A wheel's notch is told as some 15 pixels, too little a
                // way for one turn of it, so it goes as far as `NOTCH`
                // says; a touchpad's moves are as far as the fingers went,
                // and stay so.
                let mut notches = (0.0, 0.0);
                if std::mem::take(&mut s.axis_wheel) {
                    notches = (dx / TOLD_NOTCH, dy / TOLD_NOTCH);
                    dx = notches.0 * crate::input::NOTCH;
                    dy = notches.1 * crate::input::NOTCH;
                }
                if let Some(id) = s.pointer_window {
                    if dx != 0.0 || dy != 0.0 {
                        self.events.push((id, Event::Scroll { dx, dy, notches }));
                    }
                    if stop {
                        self.events.push((id, Event::ScrollStop));
                    }
                }
            }
            _ => {}
        }
    }

    /// Passes a finger's event on to the surface it touched.
    fn finger(&mut self, id: i32, phase: Phase, at: Option<(f32, f32)>) {
        let s = &mut self.seat;
        let Some(i) = s.touches.iter().position(|t| t.0 == id) else {
            return;
        };
        if let Some(at) = at {
            s.touches[i].2 = at;
        }
        let (_, window, (x, y), _) = s.touches[i];
        if matches!(phase, Phase::End | Phase::Cancel) {
            s.touches.remove(i);
        }
        self.events.push((window, Event::Touch { id, phase, x, y }));
    }

    fn touch(&mut self, event: wl_touch::Event) {
        let at = |x: wire::Fixed, y: wire::Fixed| (x.to_f64() as f32, y.to_f64() as f32);
        match event {
            wl_touch::Event::Down {
                serial,
                surface,
                id,
                x,
                y,
                ..
            } => {
                let Some(window) = self.window_of(&surface) else {
                    return;
                };
                let s = &mut self.seat;
                s.input_serial = serial;
                s.press_serial = serial;
                s.touches.retain(|t| t.0 != id);
                s.touches.push((id, window, at(x, y), serial));
                self.finger(id, Phase::Begin, None);
            }
            wl_touch::Event::Motion { id, x, y, .. } => {
                self.finger(id, Phase::Update, Some(at(x, y)))
            }
            wl_touch::Event::Up { id, .. } => self.finger(id, Phase::End, None),
            wl_touch::Event::Cancel => {
                let ids: Vec<i32> = self.seat.touches.iter().map(|t| t.0).collect();
                for id in ids {
                    self.finger(id, Phase::Cancel, None);
                }
            }
            _ => {}
        }
    }

    fn pinch(&mut self, event: zwp_pointer_gesture_pinch_v1::Event) {
        use zwp_pointer_gesture_pinch_v1::Event as E;
        let Some(window) = self.seat.pointer_window else {
            return;
        };
        let still = |phase| Event::Pinch {
            phase,
            dx: 0.0,
            dy: 0.0,
            scale: 1.0,
            rotation: 0.0,
        };
        let event = match event {
            E::Begin { fingers, .. } if fingers >= 2 => still(Phase::Begin),
            E::Update {
                dx,
                dy,
                scale,
                rotation,
                ..
            } => Event::Pinch {
                phase: Phase::Update,
                dx: dx.to_f64() as f32,
                dy: dy.to_f64() as f32,
                scale: scale.to_f64() as f32,
                rotation: rotation.to_f64() as f32,
            },
            E::End { cancelled, .. } if cancelled != 0 => still(Phase::Cancel),
            E::End { .. } => still(Phase::End),
            _ => return,
        };
        self.events.push((window, event));
    }

    fn keyboard(&mut self, event: wl_keyboard::Event) {
        use wl_keyboard::Event as E;
        let s = &mut self.seat;
        match event {
            E::Keymap {
                format: wl_keyboard::KeymapFormat::XkbV1,
                fd,
                size,
            } => {
                let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
                // SAFETY: the compositor gave the keymap in this file, `size` long.
                let keymap = unsafe {
                    xkb::Keymap::new_from_fd(
                        &ctx,
                        fd,
                        size as usize,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    )
                };
                match keymap {
                    Ok(Some(km)) => s.xkb = Some(xkb::State::new(&km)),
                    _ => log::error!("cannot compile the keyboard's keymap"),
                }
            }
            E::Enter { surface, .. } => {
                let window = self.window_of(&surface);
                self.seat.keyboard_window = window;
                if let Some(id) = window {
                    self.events.push((id, Event::Focus(true)));
                }
            }
            E::Leave { .. } => {
                s.repeat = None;
                if let Some(id) = s.keyboard_window.take() {
                    self.events.push((id, Event::Focus(false)));
                }
            }
            E::RepeatInfo { rate, delay } => {
                s.repeat_rate = rate;
                s.repeat_delay = delay;
                // A rate of none says keys do not repeat.
                if rate <= 0 {
                    s.repeat = None;
                }
            }
            E::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(st) = &mut s.xkb {
                    st.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                    let on = |name: &str| st.mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE);
                    s.mods = Mods {
                        ctrl: on(xkb::MOD_NAME_CTRL),
                        shift: on(xkb::MOD_NAME_SHIFT),
                        alt: on(xkb::MOD_NAME_ALT),
                        logo: on(xkb::MOD_NAME_LOGO),
                    };
                }
            }
            E::Key {
                serial, key, state, ..
            } => {
                let pressed = state == wl_keyboard::KeyState::Pressed;
                if pressed {
                    s.input_serial = serial;
                    let repeats = s
                        .xkb
                        .as_ref()
                        .is_some_and(|st| st.get_keymap().key_repeats(xkb::Keycode::new(key + 8)));
                    if repeats && s.repeat_rate > 0 {
                        let delay = Duration::from_millis(s.repeat_delay.max(0) as u64);
                        s.repeat = Some((key, Instant::now() + delay));
                    }
                } else if s.repeat.is_some_and(|(k, _)| k == key) {
                    s.repeat = None;
                }
                self.key_event(key, pressed, false);
            }
            _ => {}
        }
    }
}

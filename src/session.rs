//! A view kept up with no window, and acted on as a user would act on it:
//! for tests of what a view does when pressed, typed into or scrolled, and
//! for pictures of it afterwards.
//!
//! A `Session` makes a view as a window would and keeps it until dropped.
//! The pointer, the keys, the wheel and fingers are given to it by its
//! methods, which go to the same `Ui` a window's events go to, so what is
//! hovered, pressed and focused is as it would be there. `Session::new`
//! needs no GPU: it lays out and answers input, and the program looks at
//! its own signals. `Offscreen::session` is the same on a device, and
//! `picture` then draws what the view shows now.
//!
//! Time is the thread's own while a session lives (`time::Own`): it stands
//! still between the calls, so two clicks one after the other are a double
//! click, and nothing animates, coasts or times out until `advance` or
//! `settle` moves it on, a frame at a time and without waiting.
//!
//! There is no compositor, so what only one gives is not there: popups and
//! tooltips are surfaces of their own and are neither shown nor given
//! input, and there is no title bar. The view has a window all the same
//! (`current_window`), whose `state()` is the size asked for and whether
//! it has the keyboard, but what is asked of it or of the app
//! (`open_window`, `quit`, a `WindowRef`'s requests) is carried out by
//! nobody. The clipboard is the session's own.

use std::rc::Rc;
use std::time::{Duration, Instant};

use xkbcommon::xkb::{self, Keysym, keysyms};

use crate::app::{self, WindowRef, WindowState};
use crate::clipboard;
use crate::dispatch::Waker;
use crate::dnd::{Content, Offer};
use crate::geom::Vec2;
use crate::image::Images;
use crate::input::{self, Cursor, Mods};
use crate::offscreen::{Offscreen, Picture, Shot};
use crate::reactive::{self, Scope};
use crate::text::{GlyphUpload, TextSystem};
use crate::theme::{follow_ink, from_theme};
use crate::ui::{Button, Fit, Frame, Phase, Response, Ui};
use crate::view::{El, col, kind};
use crate::{anim, dispatch, task, time, tree};

/// The time between the frames a view is moved on by.
const STEP: Duration = Duration::from_millis(16);
/// How long, of its own time, a view is given to come to rest: one that
/// never does (a `clock()`) is left as it is by then.
const REST: Duration = Duration::from_secs(5);
/// How long, of real time, the decoding of images is waited for.
const DECODING: Duration = Duration::from_secs(10);

/// What views are laid out and painted with, besides a device: the glyph
/// atlases and the images.
pub(crate) struct Stage {
    pub text: TextSystem,
    /// Glyphs to copy into the atlases with the next picture drawn.
    pub uploads: Vec<GlyphUpload>,
    pub images: Images,
    /// What the images' workers wake when one is decoded.
    waker: Waker,
    /// Something draws what is laid out here; where nothing does, what was
    /// rasterized for it is dropped rather than kept for a device.
    drawn: bool,
}

impl Stage {
    pub fn new(drawn: bool) -> crate::Result<Self> {
        let waker = Waker::new().map_err(crate::Error::io("making an eventfd"))?;
        Ok(Self {
            text: TextSystem::new(),
            uploads: Vec::new(),
            images: Images::new(waker.clone()),
            waker,
            drawn,
        })
    }

    /// One pass of the loop at the time it is now, and the frame painted.
    fn pass(&mut self, ui: &mut Ui, shot: Shot) -> Frame {
        let now = time::now();
        task::frame();
        anim::tick(now);
        dispatch::run_posted();
        task::run(now);
        crate::gpu::tell_idle();
        ui.tick(now);
        reactive::flush();
        let fit = Fit::Window(shot.size.0, shot.size.1);
        let mut frame = ui.frame(fit, shot.scale, &mut self.text, &mut self.images);
        // The pictures it shows are waited for where they are first asked
        // for, so that a picture of it has them.
        let waiting = Instant::now();
        while self.images.loading() && waiting.elapsed() < DECODING {
            self.waker.wait(DECODING.saturating_sub(waiting.elapsed()));
            if self.images.poll() {
                ui.redraw();
                frame = ui.frame(fit, shot.scale, &mut self.text, &mut self.images);
            }
        }
        self.text.take_uploads(&mut self.uploads);
        if !self.drawn {
            self.uploads.clear();
            self.images.uploads.clear();
        }
        frame
    }
}

/// Where a session's views are laid out: on a stage of its own that
/// nothing draws, or on a device's.
enum On<'a> {
    Own(Box<Stage>),
    Device(&'a mut Offscreen),
}

impl On<'_> {
    fn stage(&mut self) -> &mut Stage {
        match self {
            On::Own(stage) => stage,
            On::Device(off) => &mut off.stage,
        }
    }
}

/// A view shown in a window that is not there, until this is dropped. It
/// stays on the thread it was made on, whose signals the view reads.
pub struct Session<'a> {
    on: On<'a>,
    scope: Scope,
    /// What `current_window` gave the view: a window no compositor has.
    window: WindowRef,
    ui: Ui,
    shot: Shot,
    /// What the view shows now, as the last pass painted it.
    frame: Frame,
    time: time::Own,
    /// What was last copied, which a paste gives back.
    clipboard: Option<Rc<Content>>,
}

impl Session<'static> {
    /// What `view` makes, in a window as big as `shot` says, with no device:
    /// it is laid out and answers input, and `picture` fails.
    pub fn new<K: kind::Kind>(shot: Shot, view: impl FnOnce() -> El<K>) -> crate::Result<Self> {
        Ok(Self::make(
            On::Own(Box::new(Stage::new(false)?)),
            shot,
            view,
        ))
    }
}

impl<'a> Session<'a> {
    /// The same on `off`'s device, for pictures.
    pub(crate) fn on<K: kind::Kind>(
        off: &'a mut Offscreen,
        shot: Shot,
        view: impl FnOnce() -> El<K>,
    ) -> Self {
        Self::make(On::Device(off), shot, view)
    }

    /// Makes the view in a scope of its own, as a window's is, on the
    /// theme's background, and lets it come to what `shot` asks for.
    fn make<K: kind::Kind>(mut on: On<'a>, shot: Shot, view: impl FnOnce() -> El<K>) -> Self {
        clipboard::show(None);
        // Before the view is made, so that its timers go by this time.
        let time = time::Own::new();
        let scope = Scope::root().run(Scope::new);
        // A window of its own, as big as the shot and with the keyboard,
        // for the view to ask what it would ask a real one.
        let window = app::made_up(
            scope,
            WindowState {
                size: shot.size,
                active: true,
                ..WindowState::default()
            },
        );
        let content = app::building(window, || scope.run(|| view().any()));
        let inside = content.id();
        let root = scope.run(|| {
            let background = shot.background;
            let themed = from_theme(|t| t.background);
            let root = col()
                .background(move || background.unwrap_or_else(themed))
                .child(content.grow());
            follow_ink(root.id());
            root.any()
        });
        let mut ui = Ui::with_view(root, inside);
        // The window has the keyboard, so that what is focused shows it.
        ui.keyboard_focus(true);
        let frame = on.stage().pass(&mut ui, shot);
        let mut session = Self {
            on,
            scope,
            window,
            ui,
            shot,
            frame,
            time,
            clipboard: clipboard::take_given(),
        };
        match shot.after {
            Some(after) => session.advance(after),
            None => session.settle(),
        }
        session
    }

    /// Runs `f` with the session's clipboard as the thread's, and keeps
    /// what it put there: other sessions on the thread have their own.
    fn with_clipboard(&mut self, f: impl FnOnce(&mut Self)) {
        clipboard::show(self.clipboard_offer());
        f(self);
        if let Some(content) = clipboard::take_given() {
            self.clipboard = Some(content);
        }
    }

    fn pass(&mut self) {
        self.frame = self.on.stage().pass(&mut self.ui, self.shot);
    }

    /// Moves time on a frame at a time until `end`, or, `to_rest`, until
    /// nothing moves by itself if that is sooner.
    fn go(&mut self, end: Instant, to_rest: bool) {
        loop {
            let now = time::now();
            let moving = anim::running() || task::wants_frame() || self.ui.animating();
            if now >= end || (to_rest && !moving) {
                return;
            }
            self.time.advance(STEP.min(end - now));
            self.pass();
        }
    }

    /// Lets `time` pass: animations, timers, long presses and coasting go
    /// on as they would over it, without its being waited for.
    pub fn advance(&mut self, time: Duration) {
        self.with_clipboard(|s| s.go(time::now() + time, false));
    }

    /// Lets time pass until nothing animates or coasts any more, five
    /// seconds at most. Timers that are not yet due are not waited for;
    /// `advance` goes past them.
    pub fn settle(&mut self) {
        self.with_clipboard(|s| s.go(time::now() + REST, true));
    }

    /// Gives the view an input, does what it asked for, and lays out and
    /// paints what it changed, at the time it is.
    fn input(&mut self, act: impl FnOnce(&mut Ui, &mut TextSystem) -> Response) {
        self.with_clipboard(|s| {
            let r = act(&mut s.ui, &mut s.on.stage().text);
            if let Some(copied) = r.copy {
                clipboard::copied(copied);
            }
            reactive::flush();
            s.pass();
        });
    }

    /// The mouse moved to `(x, y)`, in logical pixels from the window's
    /// top left corner.
    pub fn pointer_move(&mut self, x: f32, y: f32) {
        self.input(|ui, text| ui.pointer_move(x, y, text));
    }

    /// The mouse left the window.
    pub fn pointer_leave(&mut self) {
        self.input(|ui, _| ui.pointer_leave());
    }

    /// A button of the mouse went down where the mouse is.
    pub fn press(&mut self, button: Button) {
        self.input(|ui, text| ui.mouse_button(button, true, text));
    }

    /// A button of the mouse came up where the mouse is.
    pub fn release(&mut self, button: Button) {
        self.input(|ui, text| ui.mouse_button(button, false, text));
    }

    /// The mouse moved to `(x, y)` and its left button went down and came
    /// up there. A second one at once and in the same place is a double
    /// click; `advance` between them keeps them apart.
    pub fn click(&mut self, x: f32, y: f32) {
        self.pointer_move(x, y);
        self.press(Button::Left);
        self.release(Button::Left);
    }

    /// The wheel turned, or two fingers moved on the touchpad, by this
    /// many logical pixels, over where the mouse is. What it scrolls
    /// follows smoothly: `settle` lets it come to rest.
    pub fn scroll(&mut self, dx: f32, dy: f32) {
        self.input(|ui, _| ui.scroll(dx, dy, time::now()));
    }

    /// A mouse's wheel turned by this many notches (down and to the right
    /// positive) over where the mouse is, as far as a window scrolls for
    /// them.
    pub fn wheel(&mut self, x: f32, y: f32) {
        let (dx, dy) = (x * input::NOTCH, y * input::NOTCH);
        self.input(|ui, _| ui.scroll_notched(dx, dy, Vec2::new(x, y), time::now()));
    }

    /// The fingers left the touchpad, ending the scroll they made, which
    /// coasts if it was fast.
    pub fn scroll_stop(&mut self) {
        self.input(|ui, _| ui.scroll_stop(time::now()));
    }

    /// A finger touched, moved, was lifted or was taken away at `(x, y)`;
    /// `finger` tells the fingers that touch at once apart.
    pub fn touch(&mut self, finger: i32, phase: Phase, x: f32, y: f32) {
        let phase = match phase {
            Phase::Start => input::Phase::Begin,
            Phase::Update => input::Phase::Update,
            Phase::End => input::Phase::End,
            Phase::Cancel => input::Phase::Cancel,
        };
        self.input(|ui, text| ui.touch(finger, phase, x, y, time::now(), text));
    }

    /// A key was pressed and let go with `mods` held. It types what its
    /// keysym stands for, as a keyboard's would, unless Ctrl is held.
    pub fn key(&mut self, sym: Keysym, mods: Mods) {
        let mut text = match mods.ctrl {
            true => String::new(),
            false => xkb::keysym_to_utf8(sym),
        };
        if text.chars().all(char::is_control) {
            text.clear();
        }
        self.stroke(sym, &text, mods);
    }

    /// The keys that type `text` were pressed one after the other, a line
    /// break being Return.
    pub fn type_text(&mut self, text: &str) {
        let mut buf = [0; 4];
        for c in text.chars() {
            match c {
                '\n' => self.stroke(Keysym::new(keysyms::KEY_Return), "", Mods::default()),
                _ => self.stroke(
                    xkb::utf32_to_keysym(c as u32),
                    c.encode_utf8(&mut buf),
                    Mods::default(),
                ),
            }
        }
    }

    /// One key down and up.
    fn stroke(&mut self, sym: Keysym, text: &str, mods: Mods) {
        for pressed in [true, false] {
            self.input(|ui, ts| ui.key(sym, text, pressed, mods, ts));
        }
    }

    /// The window got or lost the keyboard; it has it from the start.
    pub fn keyboard_focus(&mut self, focused: bool) {
        self.window.tell(|s| s.active = focused);
        self.input(|ui, _| ui.keyboard_focus(focused));
    }

    /// Sends an input-method preedit/commit/delete transaction to the currently
    /// active IME stretch (just as Wayland `text-input-v3` `done` does).
    pub fn ime(
        &mut self,
        preedit: Option<(&str, i32, i32)>,
        commit: Option<&str>,
        delete: (u32, u32),
    ) {
        let Some(state) = self.ui.ime_state() else {
            return;
        };
        let edit = input::ImeEdit::new(
            preedit.map(|(t, b, e)| (t.to_owned(), b, e)),
            commit.map(str::to_owned),
            delete,
        );
        self.input(|ui, _| ui.ime(state.stretch, &edit));
    }

    /// Current IME context reported by the focused element, if IME is active.
    pub fn ime_context(&self) -> Option<input::ImeContext> {
        self.ui.ime_state().map(|s| s.context)
    }

    /// The text of what the view last copied, or of what `set_clipboard`
    /// put there; empty if there is none.
    pub fn clipboard(&self) -> String {
        let content = self.clipboard.as_ref();
        content.and_then(|c| c.as_text()).unwrap_or_default()
    }

    /// Puts something, text or a `Content`, where a paste finds it.
    pub fn set_clipboard(&mut self, content: impl Into<Content>) {
        self.clipboard = Some(Rc::new(content.into()));
        clipboard::show(self.clipboard_offer());
    }

    /// What is on this session's clipboard, if anything is.
    pub fn clipboard_offer(&self) -> Option<Offer> {
        self.clipboard.as_ref().map(clipboard::offer_of)
    }

    /// The cursor the mouse would show where it is.
    pub fn cursor(&self) -> Cursor {
        self.ui.cursor()
    }

    /// A picture of what the view shows now. Only a session of an
    /// `Offscreen` has a device to draw one with.
    pub fn picture(&mut self) -> crate::Result<Picture> {
        match &mut self.on {
            On::Own(_) => Err(crate::Error::missing(
                "a session with no device draws no pictures",
            )),
            On::Device(off) => off.read(&self.frame, self.shot),
        }
    }

    #[cfg(test)]
    pub(crate) fn animating(&self) -> bool {
        self.ui.animating()
    }

    #[cfg(test)]
    pub(crate) fn needs_frame(&self) -> bool {
        self.ui.needs_frame()
    }

    #[cfg(test)]
    pub(crate) fn frame_instances(&self) -> &[crate::gpu::Instance] {
        &self.frame.instances
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        clipboard::show(None);
        self.window.forget();
        self.scope.dispose();
        tree::with(|t| t.remove(self.ui.root));
        reactive::flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reactive::signal;
    use crate::style::Color;
    use crate::view::{input, row, scroll, text};
    use crate::{Curve, animate, sleep, spawn_local};

    fn shot() -> Shot {
        Shot::new(200.0, 100.0)
    }

    #[test]
    fn a_click_and_a_key_reach_the_view() {
        let n = signal(0);
        let mut s = Session::new(shot(), move || {
            col().child(
                row()
                    .size(50.0, 30.0)
                    .on_click(move |_| n.update(|n| *n += 1)),
            )
        })
        .unwrap();
        s.click(20.0, 20.0);
        assert_eq!(n.get(), 1);
        assert_eq!(s.cursor(), Cursor::Pointer);
        s.click(150.0, 90.0);
        assert_eq!(n.get(), 1, "beside it");
        // Tab goes to it and Return clicks it.
        s.key(Keysym::new(keysyms::KEY_Tab), Mods::default());
        s.key(Keysym::new(keysyms::KEY_Return), Mods::default());
        assert_eq!(n.get(), 2);
    }

    #[test]
    fn clicks_are_counted_by_the_sessions_time() {
        let counts = signal(Vec::new());
        let mut s = Session::new(shot(), move || {
            row()
                .size(50.0, 30.0)
                .on_click(move |c| counts.update(|v| v.push(c.count)))
        })
        .unwrap();
        s.click(10.0, 10.0);
        s.click(10.0, 10.0);
        s.advance(Duration::from_secs(1));
        s.click(10.0, 10.0);
        assert_eq!(counts.get(), [1, 2, 1]);
    }

    #[test]
    fn the_view_has_a_window_as_big_as_the_shot() {
        let (seen, held) = (signal(None), signal(None));
        let mut s = Session::new(shot(), move || {
            let window = crate::current_window().expect("a window");
            held.set(Some(window));
            crate::effect(move || seen.set(Some(window.state())));
            row().w(move || window.state().size.0 / 2.0).h(10.0)
        })
        .unwrap();
        let state = seen.get().unwrap();
        assert_eq!(state.size, (200.0, 100.0));
        assert!(state.active && !state.maximized);
        assert_eq!(crate::current_window(), None, "only while the view is made");
        s.keyboard_focus(false);
        assert!(!seen.get().unwrap().active);
        let window = held.get().unwrap();
        assert!(window.is_open());
        drop(s);
        assert!(!window.is_open(), "it went with the session");
        assert_eq!(window.state(), WindowState::default());
    }

    #[test]
    fn a_long_press_needs_time_to_pass() {
        let held = signal(false);
        let mut s = Session::new(shot(), move || {
            row()
                .size(50.0, 30.0)
                .on_long_press(move |_| held.set(true))
        })
        .unwrap();
        s.touch(0, Phase::Start, 10.0, 10.0);
        s.settle();
        assert!(!held.get(), "nothing moves, so no time passed");
        s.advance(Duration::from_secs(1));
        assert!(held.get());
        s.touch(0, Phase::End, 10.0, 10.0);
    }

    #[test]
    fn typing_copying_and_pasting() {
        let value = signal(String::new());
        let mut s = Session::new(shot(), move || {
            col().child(input(value).on_change(move |v| value.set(v)).w(150.0))
        })
        .unwrap();
        s.click(20.0, 10.0);
        s.type_text("héllo");
        assert_eq!(value.get(), "héllo");
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        s.key(Keysym::new(keysyms::KEY_a), ctrl);
        s.key(Keysym::new(keysyms::KEY_c), ctrl);
        assert_eq!(s.clipboard(), "héllo");
        s.key(Keysym::new(keysyms::KEY_End), Mods::default());
        s.set_clipboard(" there");
        s.key(Keysym::new(keysyms::KEY_v), ctrl);
        assert_eq!(value.get(), "héllo there");
    }

    const CTRL: Mods = Mods {
        ctrl: true,
        alt: false,
        shift: false,
        logo: false,
    };

    #[test]
    fn a_paste_with_no_text_takes_nothing_away() {
        let value = signal(String::from("keep"));
        let mut s = Session::new(shot(), move || {
            col().child(input(value).on_change(move |v| value.set(v)).w(150.0))
        })
        .unwrap();
        s.click(20.0, 10.0);
        s.key(Keysym::new(keysyms::KEY_a), CTRL);
        s.key(Keysym::new(keysyms::KEY_v), CTRL);
        s.set_clipboard(Content::new().bytes(crate::Mime::PNG, b"x".as_slice()));
        s.key(Keysym::new(keysyms::KEY_v), CTRL);
        assert_eq!(value.get(), "keep");
        assert_eq!(s.clipboard(), "");
    }

    #[test]
    fn what_the_program_copies_for_a_key_is_not_lost_to_the_inputs_text() {
        let value = signal(String::from("plain"));
        let mut s = Session::new(shot(), move || {
            col()
                .child(input(value).on_change(move |v| value.set(v)).w(150.0))
                .on_key(|k| {
                    if k.ctrl(Keysym::new(keysyms::KEY_c)) {
                        crate::set_clipboard(Content::new().text("rich").value(7_u32));
                    }
                    false
                })
        })
        .unwrap();
        s.click(20.0, 10.0);
        s.key(Keysym::new(keysyms::KEY_a), CTRL);
        s.key(Keysym::new(keysyms::KEY_c), CTRL);
        assert_eq!(s.clipboard(), "rich");
        assert_eq!(
            s.clipboard_offer().unwrap().value::<u32>().as_deref(),
            Some(&7)
        );
        // Another key's copy is not held back by it.
        s.key(Keysym::new(keysyms::KEY_x), CTRL);
        assert_eq!(s.clipboard(), "plain");
    }

    #[test]
    fn each_session_has_its_own_clipboard_whatever_the_input() {
        let seen = signal(Vec::new());
        let mut a = Session::new(shot(), move || {
            row().size(80.0, 30.0).on_click(move |_| {
                let text = crate::clipboard().map(|o| o.types().len());
                seen.update(|s| s.push(text));
            })
        })
        .unwrap();
        a.set_clipboard(Content::new().bytes(crate::Mime::PNG, b"x".as_slice()));
        let mut b = Session::new(shot(), row).unwrap();
        a.click(20.0, 15.0);
        b.pointer_move(1.0, 1.0);
        a.touch(1, Phase::Start, 20.0, 15.0);
        b.pointer_move(2.0, 2.0);
        a.touch(1, Phase::End, 20.0, 15.0);
        assert_eq!(seen.get(), [Some(1), Some(1)]);
        assert!(b.clipboard_offer().is_none());
    }

    #[test]
    fn timers_and_animations_go_by_the_sessions_time() {
        let done = signal(false);
        let x = signal(0.0);
        let mut s = Session::new(shot(), move || {
            let on = signal(false);
            let at = animate(
                move || if on.get() { 80.0 } else { 0.0 },
                Curve::Linear(Duration::from_millis(320)),
            );
            crate::effect(move || x.set(at.get()));
            spawn_local(async move {
                sleep(Duration::from_secs(30)).await;
                done.set(true);
            });
            row()
                .size(50.0, 30.0)
                .on_click(move |_| on.set(true))
                .child(text("go"))
        })
        .unwrap();
        s.click(10.0, 10.0);
        assert_eq!(x.get(), 0.0, "no time has passed");
        s.advance(Duration::from_millis(160));
        assert!((x.get() - 40.0).abs() < 1.0, "{}", x.get());
        s.settle();
        assert_eq!(x.get(), 80.0);
        assert!(!done.get());
        s.advance(Duration::from_secs(30));
        assert!(done.get(), "half a minute, without waiting for it");
    }

    #[test]
    fn the_wheel_scrolls_what_is_under_the_mouse() {
        let at = signal(0.0);
        let mut s = Session::new(shot(), move || {
            scroll()
                .w_full()
                .h_full()
                .on_scroll(move |s| at.set(s.offset))
                .child(row().h(1000.0).background(Color::WHITE))
        })
        .unwrap();
        s.pointer_move(50.0, 50.0);
        s.scroll(0.0, 120.0);
        s.settle();
        assert!(at.get() > 0.0);
        assert!(s.picture().is_err(), "no device");
    }

    #[test]
    fn custom_text_client_tracks_scope_and_reset_ime() {
        #[derive(Clone, Default)]
        struct SlotState {
            slot: u64,
            texts: [String; 2],
            preedits: [Option<String>; 2],
            ended: Vec<u64>,
        }

        struct MultiSlotClient(crate::Signal<SlotState>);

        impl crate::TextClient for MultiSlotClient {
            fn context(&self) -> Option<crate::ImeContext> {
                self.0.with_untracked(|st| {
                    let t = &st.texts[st.slot as usize];
                    Some(
                        crate::ImeContext::new(crate::Rect::new(12.0, 24.0, 2.0, 18.0))
                            .scope(st.slot)
                            .multiline(true)
                            .surrounding(crate::surrounding(t, t.len(), t.len())),
                    )
                })
            }

            fn apply(&self, scope: u64, edit: &crate::ImeEdit) {
                self.0.update(|st| {
                    let slot = scope as usize;
                    if edit.is_empty() {
                        st.ended.push(scope);
                    }
                    if let Some(c) = &edit.commit {
                        st.texts[slot].push_str(c);
                    }
                    st.preedits[slot] = edit.preedit.as_ref().map(|p| p.text.clone());
                });
            }
        }

        let state = signal(SlotState::default());
        let host: crate::NodeRef<kind::Div> = crate::NodeRef::new();
        let mut s = Session::new(shot(), move || {
            col().padding(10.0).child(
                col()
                    .node_ref(host)
                    .size(160.0, 80.0)
                    .autofocus()
                    .text_client(MultiSlotClient(state))
                    .on_pointer_down(move |ev| {
                        if ev.local.y > 40.0 {
                            state.update(|st| st.slot = 1);
                        } else {
                            host.reset_ime();
                        }
                        true
                    }),
            )
        })
        .unwrap();

        let ctx = s
            .ime_context()
            .expect("focused custom client exposes IME context");
        assert_eq!(ctx.scope, 0);
        // Window-space rect translates local (12, 24) by host content origin (10, 10) -> (22, 34).
        assert_eq!(s.ui.ime_state().unwrap().rect, [22, 34, 2, 18]);

        // Compose preedit on slot 0.
        s.ime(Some(("ni", 2, 2)), None, (0, 0));
        assert_eq!(
            state.with(|st| st.preedits.clone()),
            [Some("ni".into()), None]
        );

        // Clicking inside slot 0 calls `host.reset_ime()`, cancelling active composition.
        s.click(20.0, 20.0);
        assert_eq!(
            state.with(|st| (st.preedits.clone(), st.ended.clone())),
            ([None, None], vec![0])
        );

        // Compose again on slot 0, then click lower half to switch `scope` to 1: what is
        // composed in slot 0 ends, and it is slot 0 that is told.
        s.ime(Some(("hao", 3, 3)), None, (0, 0));
        assert_eq!(
            state.with(|st| st.preedits.clone()),
            [Some("hao".into()), None]
        );
        s.click(20.0, 65.0);
        assert_eq!(
            state.with(|st| (st.slot, st.preedits.clone(), st.ended.clone())),
            (1, [None, None], vec![0, 0])
        );

        // Committing now writes cleanly into slot 1, leaving slot 0 untouched.
        s.ime(None, Some("好"), (0, 0));
        assert_eq!(
            state.with(|st| st.texts.clone()),
            [String::new(), String::from("好")]
        );
    }

    #[test]
    fn what_ending_a_composition_changes_is_drawn_in_the_same_frame() {
        struct Client(crate::Signal<bool>);

        impl crate::TextClient for Client {
            fn context(&self) -> Option<crate::ImeContext> {
                Some(crate::ImeContext::new(crate::Rect::new(0.0, 0.0, 1.0, 1.0)))
            }

            fn apply(&self, _: u64, edit: &crate::ImeEdit) {
                self.0.set(edit.preedit.is_some());
            }
        }

        let mark = Color::hex(0x00ff01);
        let composing = signal(false);
        let host: crate::NodeRef<kind::Canvas> = crate::NodeRef::new();
        let mut s = Session::new(shot(), move || {
            crate::canvas(move |cx| {
                if composing.get() {
                    cx.fill(crate::Rect::new(0.0, 0.0, 9.0, 9.0), 0.0, mark);
                }
            })
            .node_ref(host)
            .size(50.0, 50.0)
            .autofocus()
            .text_client(Client(composing))
        })
        .unwrap();
        let marked = |s: &Session| {
            s.frame_instances()
                .iter()
                .any(|i| i.fill == mark.to_array())
        };

        s.ime(Some(("ni", 2, 2)), None, (0, 0));
        assert!(marked(&s));
        host.reset_ime();
        s.advance(STEP);
        assert!(!marked(&s));
    }

    #[test]
    fn a_composition_reset_while_laid_out_is_ended_by_the_next_frame() {
        struct Client;

        impl crate::TextClient for Client {
            fn context(&self) -> Option<crate::ImeContext> {
                Some(crate::ImeContext::new(crate::Rect::new(0.0, 0.0, 1.0, 1.0)))
            }

            fn apply(&self, _: u64, _: &crate::ImeEdit) {}
        }

        let wide = signal(50.0);
        let host: crate::NodeRef<kind::Canvas> = crate::NodeRef::new();
        let mut s = Session::new(shot(), move || {
            col().child(
                crate::scroll()
                    .size(move || wide.get(), 20.0)
                    .on_scroll(move |_| host.reset_ime())
                    .child(
                        crate::canvas(|_| {})
                            .node_ref(host)
                            .w_full()
                            .h(move || wide.get())
                            .no_shrink()
                            .autofocus()
                            .text_client(Client),
                    ),
            )
        })
        .unwrap();
        s.advance(STEP);
        assert!(!s.needs_frame());
        let before = s.ui.ime_state().unwrap().stretch;
        // Both told of in one frame: the box that it scrolls further, the
        // canvas that it is another size.
        wide.set(60.0);
        s.advance(STEP);
        assert!(s.needs_frame());
        s.advance(STEP);
        assert_ne!(s.ui.ime_state().unwrap().stretch, before);
    }

    #[test]
    fn pointer_capture_immediate_press_counts_clicks_and_wheel_stop() {
        let log: Rc<std::cell::RefCell<Vec<String>>> = Rc::new(std::cell::RefCell::new(Vec::new()));
        let l1 = log.clone();
        let l2 = log.clone();
        let l3 = log.clone();
        let l4 = log.clone();

        let mut s = Session::new(shot(), move || {
            row()
                .size(60.0, 40.0)
                .on_pointer_down(move |ev| {
                    l1.borrow_mut().push(format!("down:{}", ev.count));
                    true
                })
                .on_pointer_move(move |ev| {
                    l2.borrow_mut()
                        .push(format!("move:{:.0},{:.0}", ev.local.x, ev.local.y));
                })
                .on_pointer_up(move |ev| {
                    l3.borrow_mut()
                        .push(format!("up:{:.0},{:.0}", ev.local.x, ev.local.y));
                })
                .on_wheel(move |w| {
                    l4.borrow_mut()
                        .push(format!("wheel:{}:{}", w.delta.y as i32, w.stopped));
                    true
                })
        })
        .unwrap();

        // Immediate down without moving past MOUSE_SLOP, then dragging far outside (180, 90) stays captured!
        s.pointer_move(10.0, 10.0);
        log.borrow_mut().clear();
        s.press(Button::Left);
        assert_eq!(*log.borrow(), vec!["down:1"]);
        s.pointer_move(180.0, 90.0);
        s.release(Button::Left);
        assert_eq!(*log.borrow(), vec!["down:1", "move:180,90", "up:180,90"]);

        // Consecutive clicks at the same spot increment count 1 -> 2 -> 3.
        log.borrow_mut().clear();
        s.pointer_move(15.0, 15.0);
        log.borrow_mut().clear();
        s.press(Button::Left);
        s.release(Button::Left);
        s.press(Button::Left);
        s.release(Button::Left);
        s.press(Button::Left);
        s.release(Button::Left);
        let downs: Vec<String> = log
            .borrow()
            .iter()
            .filter(|e| e.starts_with("down:"))
            .cloned()
            .collect();
        assert_eq!(downs, vec!["down:1", "down:2", "down:3"]);

        // Wheel gesture followed by `scroll_stop` delivers `Wheel { stopped: true, .. }` to the taker.
        log.borrow_mut().clear();
        s.scroll(0.0, 24.0);
        s.scroll_stop();
        assert_eq!(*log.borrow(), vec!["wheel:24:false", "wheel:0:true"]);
    }

    #[test]
    fn rich_multi_mime_clipboard_roundtrips_values_and_async_bytes() {
        #[derive(Debug, PartialEq)]
        struct CustomSlice(u32, String);

        let result: crate::Signal<Option<(u32, String, String, String)>> = signal(None);
        let custom_mime = crate::Mime::new("application/x-test-slice");
        let cm_write = custom_mime.clone();
        let cm_read = custom_mime.clone();

        let mut s = Session::new(shot(), move || {
            col()
                .child(row().size(80.0, 30.0).on_click(move |_| {
                    crate::set_clipboard(
                        Content::new()
                            .value(CustomSlice(7, "in-proc".into()))
                            .bytes(cm_write.clone(), b"{\"k\":7}".as_slice())
                            .bytes(crate::Mime::HTML, b"<b>rich</b>".as_slice())
                            .text("rich"),
                    );
                }))
                .child(row().size(80.0, 30.0).on_click(move |_| {
                    let offer = crate::clipboard().expect("clipboard has offer");
                    assert!(offer.from_here());
                    assert!(offer.has(&cm_read));
                    assert!(offer.has(&crate::Mime::HTML));
                    let val = offer.value::<CustomSlice>().expect("in-process value");
                    let cm = cm_read.clone();
                    spawn_local(async move {
                        let slice_bytes = offer.read(cm).await.unwrap();
                        let html_bytes = offer.read(crate::Mime::HTML).await.unwrap();
                        let plain = offer.text().await.unwrap();
                        result.set(Some((
                            val.0,
                            String::from_utf8(slice_bytes).unwrap(),
                            String::from_utf8(html_bytes).unwrap(),
                            plain,
                        )));
                    });
                }))
        })
        .unwrap();

        // Click copy button.
        s.click(20.0, 15.0);
        assert_eq!(s.clipboard(), "rich");
        assert!(s.clipboard_offer().unwrap().has(&custom_mime));

        // Click paste button and let spawned local task resolve.
        s.click(20.0, 45.0);
        s.advance(Duration::from_millis(16));
        assert_eq!(
            result.get(),
            Some((
                7,
                String::from("{\"k\":7}"),
                String::from("<b>rich</b>"),
                String::from("rich"),
            ))
        );
    }
}

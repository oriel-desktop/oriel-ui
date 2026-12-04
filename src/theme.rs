//! What a program's elements look like as a whole: its colors, sizes and how
//! long things take, as one value (`Theme`) that elements follow.
//!
//! The theme is a signal. Each thread has one of its own, which everything
//! follows unless given another, and a view can give what it makes another
//! (`with_theme`), found through the scope it is made in
//! (`reactive::provide_context`). What follows it is given a closure that
//! reads it (`from_theme`), so changing it paints again only what reads
//! the part that changed, and lays out again only what took a size from it.
//!
//! What the library draws itself follows the theme too: a window's
//! background and its text, the title bar it draws, scroll bars, what is
//! selected and tooltips.

use std::rc::Rc;
use std::time::Duration;

use oriel_ui_palette::Palette;

use crate::reactive::{Scope, Signal, effect, provide_context, signal, untrack, use_context};
use crate::style::{Caret, Color};
use crate::view::{El, IntoValue, Value, kind};

/// The colors, sizes and times a program's elements are made with. Lengths
/// are in logical pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    /// Whether it is dark (light text on dark), for what has to choose
    /// between two pictures.
    pub dark: bool,

    /// What a window shows where nothing else is.
    pub background: Color,
    /// What cards, menus, fields and the like are filled with.
    pub surface: Color,
    pub text: Color,
    /// Text that says less: labels, what is under a title.
    pub text_dim: Color,
    /// Text that says least: hints, what is turned off.
    pub text_faint: Color,
    /// What is chosen, on, or the one thing to press.
    pub accent: Color,
    /// Text on the accent.
    pub accent_text: Color,
    pub link: Color,
    /// What cannot be undone, or went wrong.
    pub danger: Color,
    pub warning: Color,
    /// Focused and unfocused window frames (title bars, borders).
    pub frame: Color,
    pub frame_inactive: Color,

    /// The family text is set in; `None` is the system's sans-serif.
    pub font: Option<Rc<str>>,
    pub text_small: f32,
    pub text_normal: f32,
    pub text_large: f32,

    pub radius_small: f32,
    pub radius: f32,
    pub radius_large: f32,
    pub gap_small: f32,
    pub gap: f32,
    pub pad: f32,
    pub pad_large: f32,

    /// How long what answers the pointer takes (a hover, a press).
    pub fast: Duration,
    /// How long what comes and goes takes (a switch, a menu).
    pub normal: Duration,
    /// How long what moves across a window takes.
    pub slow: Duration,

    /// How an input's cursor looks, unless the input says otherwise.
    pub caret: Caret,
}

impl Theme {
    /// Builds a theme from the shared desktop palette.
    pub fn from_palette(p: Palette) -> Self {
        Self {
            dark: p.dark,
            background: Color::from_rgb(p.background),
            surface: Color::from_rgb(p.surface),
            text: Color::from_rgb(p.text),
            text_dim: Color::from_rgb(p.text_dim),
            text_faint: Color::from_rgb(p.text_faint),
            accent: Color::from_rgb(p.accent),
            accent_text: Color::from_rgb(p.accent_text),
            link: Color::from_rgb(p.link),
            danger: Color::from_rgb(p.danger),
            warning: Color::from_rgb(p.warning),
            frame: Color::from_rgb(p.frame),
            frame_inactive: Color::from_rgb(p.frame_inactive),
            ..Self::sizes()
        }
    }

    /// Resolves `mode` and optional `accent` as stored in `oriel.desk`.
    pub fn from_desk(mode: Option<&str>, accent: Option<&str>) -> Self {
        Self::from_palette(Palette::from_desk(mode, accent))
    }

    /// Light text on dark.
    pub fn dark() -> Self {
        Self::from_palette(Palette::dark())
    }

    /// Dark text on light.
    pub fn light() -> Self {
        Self::from_palette(Palette::light())
    }

    /// What both have alike: all but the colors.
    fn sizes() -> Self {
        Self {
            dark: true,
            background: Color::BLACK,
            surface: Color::BLACK,
            text: Color::WHITE,
            text_dim: Color::WHITE,
            text_faint: Color::WHITE,
            accent: Color::WHITE,
            accent_text: Color::BLACK,
            link: Color::WHITE,
            danger: Color::WHITE,
            warning: Color::WHITE,
            frame: Color::BLACK,
            frame_inactive: Color::BLACK,
            font: None,
            text_small: 12.0,
            text_normal: 14.0,
            text_large: 18.0,
            radius_small: 8.0,
            radius: 14.0,
            radius_large: 22.0,
            gap_small: 4.0,
            gap: 8.0,
            pad: 12.0,
            pad_large: 18.0,
            fast: Duration::from_millis(110),
            normal: Duration::from_millis(190),
            slow: Duration::from_millis(280),
            caret: Caret::default(),
        }
    }

    /// The same with another accent.
    pub fn with_accent(mut self, accent: Color) -> Self {
        self.accent = accent;
        self
    }

    // What is worked out from the colors, as the shell has it: the text's
    // color, faint, laid over what is under it.

    /// Elevated card surface on top of `surface`.
    pub fn card(&self) -> Color {
        if self.dark {
            self.surface.mix(self.text, 0.06)
        } else {
            self.surface.mix(Color::WHITE, 0.9)
        }
    }

    /// Recessed sidebar surface beside `surface`.
    pub fn sidebar(&self) -> Color {
        if self.dark {
            self.surface.mix(Color::BLACK, 0.22)
        } else {
            self.surface.mix(self.text, 0.05)
        }
    }

    /// Subtle opaque border for cards and row dividers.
    pub fn border(&self) -> Color {
        self.card()
            .mix(self.text, if self.dark { 0.1 } else { 0.09 })
    }

    /// Soft accent wash on a card (active sidebar item, subtle badge).
    pub fn accent_subtle(&self) -> Color {
        self.card()
            .mix(self.accent, if self.dark { 0.3 } else { 0.15 })
    }

    /// Legible accent-tinted text on `surface` / `card`.
    pub fn accent_label(&self) -> Color {
        if self.dark {
            self.accent.mix(Color::WHITE, 0.4)
        } else {
            self.accent.mix(Color::BLACK, 0.2)
        }
    }

    /// What something that can be pressed is filled with while it is not.
    pub fn fill(&self) -> Color {
        self.text.alpha(0.06)
    }

    /// Laid over something while the pointer is over it.
    pub fn hover(&self) -> Color {
        self.text.alpha(0.1)
    }

    /// Laid over something while it is pressed.
    pub fn pressed(&self) -> Color {
        self.text.alpha(0.16)
    }

    /// Thin lines: borders, separators.
    pub fn outline(&self) -> Color {
        self.text.alpha(0.12)
    }

    /// The accent, faint: what is chosen in a list.
    pub fn tint(&self) -> Color {
        self.accent.alpha(0.2)
    }

    /// What selected text is painted under.
    pub fn selection(&self) -> Color {
        self.accent.alpha(0.4)
    }

    /// What dims a window under a dialog.
    pub fn scrim(&self) -> Color {
        Color::BLACK.alpha(0.45)
    }

    /// What a scroll bar is painted with (its track takes some of that).
    pub fn scrollbar(&self) -> Color {
        self.text_faint.alpha(0.6)
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

thread_local! {
    /// The thread's own, made in its own scope when first asked for.
    static OWN: std::cell::OnceCell<Signal<Theme>> = const { std::cell::OnceCell::new() };
}

/// What the theme is where it is asked: the one given to the view this is
/// made in (`with_theme`), or the thread's own. Setting it changes it for
/// all that follows it: `theme().set(Theme::light())` at the start of a
/// program, or later, changes the whole program's.
pub fn theme() -> Signal<Theme> {
    use_context::<Signal<Theme>>().unwrap_or_else(|| {
        OWN.with(|o| *o.get_or_init(|| Scope::root().run(|| signal(Theme::default()))))
    })
}

/// A closure that gives what `f` takes from the theme where it is made, for
/// a builder to follow: `.background(from_theme(|t| t.surface))`. It
/// follows the theme the element is made under. It is `Copy`, as `f` has
/// to be, so that one can be given to more than one builder; what wants
/// to capture more reads `theme()` itself (`move || theme.with(|t| …)`).
pub fn from_theme<T: 'static>(
    f: impl Fn(&Theme) -> T + Copy + 'static,
) -> impl Fn() -> T + Copy + 'static {
    let theme = theme();
    move || theme.with(f)
}

/// Makes `view` with another theme, which what it makes follows in place of
/// the one around it: a sidebar in other colors, a part of a window that
/// is light in a dark one. `theme` may be followed, as a closure that
/// reads the theme around it (`move || outer.get().with_accent(…)`, with
/// `outer` taken with `theme()` beforehand) or a signal the program sets.
pub fn with_theme<K: kind::Piece>(
    theme: impl IntoValue<Theme>,
    view: impl FnOnce() -> El<K>,
) -> El<K> {
    let scope = Scope::new();
    scope.run(|| {
        let own = match theme.into_value() {
            Value::Static(t) => signal(t),
            Value::Dynamic(f) => {
                let s = signal(untrack(&f));
                effect(move || {
                    let t = f();
                    s.set_if_changed(t);
                });
                s
            }
        };
        provide_context(own);
        view()
    })
}

/// Has the text under `root` that nothing sets the color of, and the ring
/// round what has the focus, follow the theme where this is called: what a
/// window's or popup's root is given.
pub(crate) fn follow_ink(root: crate::tree::NodeId) {
    let colors = from_theme(|t| (t.text, t.accent.alpha(0.6)));
    effect(move || {
        let (ink, ring) = colors();
        crate::tree::with(|t| {
            if t.get(root).is_some() {
                t.ink.insert(root, ink);
                t.ring.insert(root, ring);
                t.mark_paint(root);
            }
        });
    });
}

impl IntoValue<Theme> for Theme {
    fn into_value(self) -> Value<Theme> {
        Value::Static(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reactive::flush;

    #[test]
    fn a_view_given_a_theme_follows_it_and_others_the_thread_s() {
        let scope = Scope::new();
        scope.run(|| {
            let outer = from_theme(|t| t.dark);
            let (inner, after) = {
                let mut inner = None;
                let el = with_theme(Theme::light(), || {
                    inner = Some(from_theme(|t| t.dark));
                    crate::view::div()
                });
                drop(el);
                (inner.unwrap(), from_theme(|t| t.dark))
            };
            assert!(outer());
            assert!(!inner());
            assert!(after(), "what is made after it is not under it");
        });
        scope.dispose();
    }

    #[test]
    fn a_followed_theme_changes_with_what_it_reads() {
        let scope = Scope::new();
        scope.run(|| {
            let red = Color::hex(0xff0000);
            let outer = theme();
            let mut inner = None;
            drop(with_theme(
                move || outer.get().with_accent(red),
                || {
                    inner = Some(from_theme(|t| (t.accent, t.dark)));
                    crate::view::div()
                },
            ));
            let inner = inner.unwrap();
            assert_eq!(inner(), (red, true));
            let before = outer.get_untracked();
            outer.set(Theme::light());
            flush();
            assert_eq!(inner(), (red, false));
            outer.set(before);
            flush();
        });
        scope.dispose();
    }
}

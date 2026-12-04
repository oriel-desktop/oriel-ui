//! What is on or off: a check box and a switch, each with a label beside it
//! that a click on also turns it.

use oriel_ui::{
    Color, Curve, El, Interaction, IntoValue, Signal, View, animate, from_theme, kind, row, show,
    text, theme,
};

use crate::{Handlers, Prop, dimmed, skin};
use oriel_ui_lucide::{CHECK, icon};

/// What a check box and a switch are both told.
struct Toggle {
    on: Prop<bool>,
    label: Option<Prop<String>>,
    disabled: Prop<bool>,
    on_change: Handlers<bool>,
}

impl Toggle {
    fn new(on: impl IntoValue<bool>) -> Self {
        Toggle {
            on: Prop::new(on),
            label: None,
            disabled: Prop::new(false),
            on_change: Handlers::default(),
        }
    }

    /// The row both are: what shows it on or off (`mark`, made with the
    /// row's states, which it shows), then the label, all of it taking the
    /// click.
    fn el(self, mark: impl FnOnce(Interaction) -> El<kind::Div>) -> El<kind::Div> {
        let Toggle {
            on,
            label,
            disabled,
            on_change,
        } = self;
        let i = Interaction::new();
        row()
            .gap(from_theme(|t| t.gap))
            .items_center()
            .interaction(i)
            .disabled(disabled.follow())
            .opacity(dimmed(&disabled))
            .on_click(move |_| on_change.call(!on.get()))
            .child(mark(i))
            .child(
                label
                    .map(|l| text(l.follow()).any())
                    .unwrap_or_else(|| row().any()),
            )
    }
}

macro_rules! toggle_builders {
    ($t:ident) => {
        impl $t {
            /// Text beside it, which a click on turns it too.
            pub fn label(mut self, l: impl IntoValue<String>) -> Self {
                self.0.label = Some(Prop::new(l));
                self
            }

            /// While true, it shows faintly, and neither the pointer nor
            /// Tab stops at it.
            pub fn disabled(mut self, d: impl IntoValue<bool>) -> Self {
                self.0.disabled = Prop::new(d);
                self
            }

            /// Called with what it is turned to.
            pub fn on_change(mut self, f: impl Fn(bool) + 'static) -> Self {
                self.0.on_change.push(f);
                self
            }

            /// Shows `s` and sets it when turned.
            pub fn bind(self, s: Signal<bool>) -> Self {
                let mut me = self;
                me.0.on = Prop::new(s);
                me.on_change(move |v| s.set(v))
            }
        }
    };
}

/// A check box, made by `checkbox`.
pub struct Checkbox(Toggle);

/// A check box, ticked while `checked`.
pub fn checkbox(checked: impl IntoValue<bool>) -> Checkbox {
    Checkbox(Toggle::new(checked))
}

toggle_builders!(Checkbox);

impl View for Checkbox {
    type Kind = kind::Div;

    fn el(self) -> El<kind::Div> {
        let on = self.0.on.clone();
        let (fill, edge) = (on.follow(), on.follow());
        let theme = theme();
        // Unticked, an empty box in a border; ticked, filled in the accent
        // with the tick on it.
        self.0.el(move |i| {
            row()
                .size(16.0, 16.0)
                .no_shrink()
                .center()
                .radius(4.0)
                .background(move || {
                    let ticked = fill();
                    theme.with(|t| {
                        if ticked {
                            skin::lit(t.accent, t, i)
                        } else {
                            skin::fill(t, i)
                        }
                    })
                })
                .border(1.5, move || {
                    let ticked = edge();
                    theme.with(|t| {
                        if ticked {
                            skin::lit(t.accent, t, i)
                        } else if i.hovered() {
                            t.text_dim
                        } else {
                            t.text_faint
                        }
                    })
                })
                .shadow(move || theme.with(|t| skin::ring_of(i, t)))
                .child(show(on.follow(), move || {
                    icon(CHECK.stroke_width(3.5))
                        .size(12.0, 12.0)
                        .color(from_theme(|t| t.accent_text))
                }))
        })
    }
}

/// A switch, made by `switch`.
pub struct Switch(Toggle);

/// A switch, on while `on`.
pub fn switch(on: impl IntoValue<bool>) -> Switch {
    Switch(Toggle::new(on))
}

toggle_builders!(Switch);

const TRACK: (f32, f32) = (36.0, 20.0);
/// The knob: round, as high as the track inside the gap around it.
const KNOB: f32 = 16.0;

impl View for Switch {
    type Kind = kind::Div;

    fn el(self) -> El<kind::Div> {
        let on = self.0.on.clone();
        let theme = theme();
        let lit = on.follow();
        let at = on.follow();
        let travel = TRACK.0 - KNOB - 4.0;
        let normal = theme.with_untracked(|t| t.normal);
        self.0.el(move |i| {
            // Pressed, the knob widens toward where it would go, its far
            // edge staying where it is.
            const WIDER: f32 = 4.0;
            let w = animate(
                move || if i.pressed() { KNOB + WIDER } else { KNOB },
                Curve::ms(110),
            );
            let x = animate(
                move || match (at(), i.pressed()) {
                    (true, true) => travel - WIDER,
                    (true, false) => travel,
                    (false, _) => 0.0,
                },
                Curve::EaseOut(normal),
            );
            // A pill, in the accent while on, and a white knob in it.
            row()
                .size(TRACK.0, TRACK.1)
                .no_shrink()
                .radius(TRACK.1 / 2.0)
                .background(move || {
                    let on = lit();
                    theme.with(|t| {
                        let c = if on {
                            t.accent
                        } else {
                            t.text_faint.alpha(0.45)
                        };
                        skin::lit(c, t, i)
                    })
                })
                .shadow(move || theme.with(|t| skin::ring_of(i, t)))
                .child(
                    row()
                        .absolute()
                        .top(2.0)
                        .left(2.0)
                        .size(w, KNOB)
                        .radius(KNOB / 2.0)
                        .background(Color::WHITE)
                        .offset_x(x),
                )
        })
    }
}

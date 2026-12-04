//! Buttons: a label in a box that does something when clicked, tapped, or
//! activated with Enter or Space while focused.

use oriel_ui::{
    Color, Edges, El, Interaction, IntoValue, Theme, View, from_theme, kind, row, text, theme,
};

use crate::{Handlers, Prop, dimmed, ring, skin};

/// What a button is for, which says how it looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Variant {
    /// One of several: a faint fill inside a thin border.
    #[default]
    Plain,
    /// The one thing to press: in the accent.
    Primary,
    /// What cannot be undone: in the danger color.
    Danger,
    /// Nothing but its label until the pointer is over it: in toolbars,
    /// beside other text.
    Ghost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Size {
    Small,
    #[default]
    Normal,
}

/// A button, made by `button`.
pub struct Button {
    label: Prop<String>,
    variant: Variant,
    size: Size,
    disabled: Prop<bool>,
    on_click: Handlers<()>,
}

/// A button that shows `label`.
pub fn button(label: impl IntoValue<String>) -> Button {
    Button {
        label: Prop::new(label),
        variant: Variant::Plain,
        size: Size::Normal,
        disabled: Prop::new(false),
        on_click: Handlers::default(),
    }
}

impl Button {
    pub fn variant(mut self, v: Variant) -> Self {
        self.variant = v;
        self
    }

    pub fn primary(self) -> Self {
        self.variant(Variant::Primary)
    }

    pub fn danger(self) -> Self {
        self.variant(Variant::Danger)
    }

    pub fn ghost(self) -> Self {
        self.variant(Variant::Ghost)
    }

    pub fn size(mut self, s: Size) -> Self {
        self.size = s;
        self
    }

    pub fn small(self) -> Self {
        self.size(Size::Small)
    }

    /// While true, it shows faintly, and neither the pointer nor Tab
    /// stops at it.
    pub fn disabled(mut self, d: impl IntoValue<bool>) -> Self {
        self.disabled = Prop::new(d);
        self
    }

    pub fn on_click(mut self, f: impl Fn() + 'static) -> Self {
        self.on_click.push(move |()| f());
        self
    }
}

/// A variant's fill, its border and the color of its label, as the
/// pointer and pressing have them. A ghost has neither fill nor border
/// until the pointer is over it; its border is there all the same, only
/// clear, so that it is the size of the others.
fn colors(t: &Theme, v: Variant, i: Interaction) -> (Color, Color, Color) {
    let strong = |c: Color| (skin::lit(c, t, i), c.mix(Color::BLACK, 0.2), t.accent_text);
    match v {
        Variant::Plain => (skin::fill(t, i), skin::edge(t, i.hovered()), t.text),
        Variant::Ghost if !i.hovered() && !i.pressed() => {
            (Color::TRANSPARENT, Color::TRANSPARENT, t.text)
        }
        Variant::Ghost => (skin::fill(t, i), skin::edge(t, true), t.text),
        Variant::Primary => strong(t.accent),
        Variant::Danger => strong(t.danger),
    }
}

impl View for Button {
    type Kind = kind::Div;

    fn el(self) -> El<kind::Div> {
        let Button {
            label,
            variant,
            size,
            disabled,
            on_click,
        } = self;
        let theme = theme();
        let small = size == Size::Small;
        let (px, py) = if small { (10.0, 3.0) } else { (14.0, 6.0) };
        let font = move || theme.with(|t| if small { t.text_small } else { t.text_normal });
        let i = Interaction::new();
        let c = move |k: usize| {
            move || {
                theme.with(|t| {
                    let (fill, edge, ink) = colors(t, variant, i);
                    [fill, edge, ink][k]
                })
            }
        };
        row()
            .padding(Edges::xy(px, py))
            .center()
            .radius(from_theme(|t| t.radius_small))
            .background(c(0))
            .border(skin::BORDER, c(1))
            .color(c(2))
            .interaction(i)
            .shadow(ring(i))
            .disabled(disabled.follow())
            .opacity(dimmed(&disabled))
            .on_click(move |_| on_click.call(()))
            .child(
                text(label.follow())
                    .nowrap()
                    .font_size(font)
                    .font_weight(500),
            )
    }
}

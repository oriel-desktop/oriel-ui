//! A text area: a multiline input in a frame of a few lines' height, which
//! scrolls when what is typed is longer, keeping the line typed on in view.

use oriel_ui::{
    Edges, El, Interaction, IntoValue, Signal, View, col, from_theme, input, kind, part, scroll,
    text, theme,
};

use crate::{Handlers, Prop, dimmed, skin};

/// How far the text is from the frame, across and down.
const PAD: (f32, f32) = (10.0, 8.0);

/// A text area, made by `textarea`.
pub struct TextArea {
    value: Prop<String>,
    label: Option<Prop<String>>,
    placeholder: Option<Prop<String>>,
    rows: Prop<f32>,
    read_only: Prop<bool>,
    disabled: Prop<bool>,
    max_length: Option<usize>,
    on_change: Handlers<String>,
    on_submit: Handlers<()>,
}

/// A text area showing `value`, four lines high.
pub fn textarea(value: impl IntoValue<String>) -> TextArea {
    TextArea {
        value: Prop::new(value),
        label: None,
        placeholder: None,
        rows: Prop::new(4.0),
        read_only: Prop::new(false),
        disabled: Prop::new(false),
        max_length: None,
        on_change: Handlers::default(),
        on_submit: Handlers::default(),
    }
}

impl TextArea {
    /// What it is for, over it.
    pub fn label(mut self, l: impl IntoValue<String>) -> Self {
        self.label = Some(Prop::new(l));
        self
    }

    /// What it shows faintly while empty.
    pub fn placeholder(mut self, p: impl IntoValue<String>) -> Self {
        self.placeholder = Some(Prop::new(p));
        self
    }

    /// How many lines of the theme's text it shows before it scrolls.
    pub fn rows(mut self, n: impl IntoValue<f32>) -> Self {
        self.rows = Prop::new(n);
        self
    }

    /// While true, what it holds can be selected and copied but not edited.
    pub fn read_only(mut self, r: impl IntoValue<bool>) -> Self {
        self.read_only = Prop::new(r);
        self
    }

    /// While true, it shows faintly and takes neither the pointer nor the
    /// focus.
    pub fn disabled(mut self, d: impl IntoValue<bool>) -> Self {
        self.disabled = Prop::new(d);
        self
    }

    /// At most `n` characters.
    pub fn max_length(mut self, n: usize) -> Self {
        self.max_length = Some(n);
        self
    }

    pub fn on_change(mut self, f: impl Fn(String) + 'static) -> Self {
        self.on_change.push(f);
        self
    }

    /// Called with Ctrl+Enter, since Enter starts a new line.
    pub fn on_submit(mut self, f: impl Fn() + 'static) -> Self {
        self.on_submit.push(move |()| f());
        self
    }

    pub fn bind(mut self, s: Signal<String>) -> Self {
        self.value = Prop::new(s);
        self.on_change(move |v| s.set(v))
    }
}

impl View for TextArea {
    type Kind = kind::Div;

    fn el(self) -> El<kind::Div> {
        let TextArea {
            value,
            label,
            placeholder,
            rows,
            read_only,
            disabled,
            max_length,
            on_change,
            on_submit,
        } = self;
        let theme = theme();
        let i = Interaction::new();
        // The input is at least as tall as the frame, so that a press
        // anywhere in it puts the cursor in the text; the library scrolls
        // the frame to keep its cursor in view as it is typed in and moved.
        let mut field = input(value.follow())
            .multiline()
            .read_only(read_only.follow())
            .padding(Edges::xy(PAD.0, PAD.1))
            .min_h(part(1.0))
            .on_change(move |v| on_change.call(v))
            .on_submit(move || on_submit.call(()));
        if let Some(p) = placeholder {
            field = field.placeholder(p.follow());
        }
        if let Some(n) = max_length {
            field = field.max_length(n);
        }
        let high = rows.follow();
        // A faint fill in a thin border, as a text field is: the border
        // darker under the pointer and in the accent while the focus is in
        // it. The frame is the scrolled box, so the bar is drawn inside it.
        let frame = scroll()
            .interaction(i)
            .h(move || {
                let line = theme.with(|t| t.text_normal) * 1.25;
                high().max(1.0) * line + 2.0 * (PAD.1 + skin::BORDER)
            })
            .radius(from_theme(|t| t.radius_small))
            .background(from_theme(|t| t.fill()))
            .border(skin::BORDER, move || {
                theme.with(|t| {
                    if i.focused() {
                        t.accent
                    } else {
                        skin::edge(t, i.hovered())
                    }
                })
            })
            .child(field);
        let mut el = col()
            .gap(from_theme(|t| t.gap_small))
            .opacity(dimmed(&disabled))
            .disabled(disabled.follow());
        if let Some(l) = label {
            el = el.child(
                text(l.follow())
                    .font_size(from_theme(|t| t.text_small))
                    .color(from_theme(|t| t.text_dim)),
            );
        }
        el.child(frame)
    }
}

#[cfg(test)]
mod tests {
    use oriel_ui::{Keysym, Mods, Session, Shot, signal};

    use super::*;

    #[test]
    fn it_follows_the_line_typed_on() {
        let value = signal(String::new());
        let mut s = Session::new(Shot::new(300.0, 200.0), move || {
            textarea(value).rows(3.0).bind(value).el()
        })
        .unwrap();
        s.click(100.0, 20.0);
        s.type_text("0\n1\n2\n3\n4\n5\n6\n7\n8\n9");
        assert_eq!(value.get(), "0\n1\n2\n3\n4\n5\n6\n7\n8\n9");
        // Scrolled to the end, where it shows the last three lines whole:
        // a click on the top one is on the eighth. Time passes first, so
        // that it is not a double click.
        let line = 14.0 * 1.25;
        s.advance(std::time::Duration::from_secs(1));
        s.click(100.0, 1.0 + PAD.1 / 2.0 + line / 2.0);
        s.key(Keysym::End, Mods::default());
        s.type_text("!");
        assert_eq!(value.get(), "0\n1\n2\n3\n4\n5\n6\n7!\n8\n9");
    }
}

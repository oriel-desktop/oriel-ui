//! A text field: an input in a frame, with a label over it and what is
//! wrong with what was typed under it.

use oriel_ui::{
    Edges, El, IntoValue, Signal, View, col, from_theme, input, kind, show, text, theme,
};

use crate::{Handlers, Prop, dimmed, skin};

/// A text field, made by `text_field`.
pub struct TextField {
    value: Prop<String>,
    label: Option<Prop<String>>,
    placeholder: Option<Prop<String>>,
    error: Option<Prop<Option<String>>>,
    password: Prop<bool>,
    disabled: Prop<bool>,
    autofocus: bool,
    on_change: Handlers<String>,
    on_submit: Handlers<()>,
}

/// A field showing `value`.
pub fn text_field(value: impl IntoValue<String>) -> TextField {
    TextField {
        value: Prop::new(value),
        label: None,
        placeholder: None,
        error: None,
        password: Prop::new(false),
        disabled: Prop::new(false),
        autofocus: false,
        on_change: Handlers::default(),
        on_submit: Handlers::default(),
    }
}

impl TextField {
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

    /// What is wrong with what it holds, if anything: shown under it, and
    /// its frame in the danger color while there is.
    pub fn error(mut self, e: impl Fn() -> Option<String> + 'static) -> Self {
        self.error = Some(Prop::new(e));
        self
    }

    /// Takes the keyboard focus when it is first shown.
    pub fn autofocus(mut self) -> Self {
        self.autofocus = true;
        self
    }

    /// While true, shows dots for what is typed and keeps it from being
    /// copied or given to the input method.
    pub fn password(mut self, on: impl IntoValue<bool>) -> Self {
        self.password = Prop::new(on);
        self
    }

    /// While true, it shows faintly and takes neither the pointer nor the
    /// focus.
    pub fn disabled(mut self, d: impl IntoValue<bool>) -> Self {
        self.disabled = Prop::new(d);
        self
    }

    pub fn on_change(mut self, f: impl Fn(String) + 'static) -> Self {
        self.on_change.push(f);
        self
    }

    /// Called with Enter.
    pub fn on_submit(mut self, f: impl Fn() + 'static) -> Self {
        self.on_submit.push(move |()| f());
        self
    }

    pub fn bind(mut self, s: Signal<String>) -> Self {
        self.value = Prop::new(s);
        self.on_change(move |v| s.set(v))
    }
}

impl View for TextField {
    type Kind = kind::Div;

    fn el(self) -> El<kind::Div> {
        let TextField {
            value,
            label,
            placeholder,
            error,
            password,
            disabled,
            autofocus,
            on_change,
            on_submit,
        } = self;
        let theme = theme();
        let wrong = {
            let error = error.clone();
            move || error.as_ref().is_some_and(|e| e.get().is_some())
        };
        let edge = wrong.clone();
        let hover_edge = wrong.clone();
        let mut field = input(value.follow())
            .password(password.follow())
            .disabled(disabled.follow())
            .padding(Edges::xy(10.0, 8.0))
            .radius(from_theme(|t| t.radius_small))
            // A faint fill in a thin border, as a button is: the border in
            // the danger color while what it holds is wrong, and in the
            // accent while it has the focus.
            .background(from_theme(|t| t.fill()))
            .border(skin::BORDER, move || {
                let wrong = edge();
                theme.with(|t| {
                    if wrong {
                        t.danger
                    } else {
                        skin::edge(t, false)
                    }
                })
            })
            .hover(move |l| {
                if hover_edge() {
                    l
                } else {
                    l.border_color(theme.with(|t| skin::edge(t, true)))
                }
            })
            .focused(move |l| l.border_color(theme.with(|t| t.accent)))
            .on_change(move |v| on_change.call(v))
            .on_submit(move || on_submit.call(()));
        if autofocus {
            field = field.autofocus();
        }
        if let Some(p) = placeholder {
            field = field.placeholder(p.follow());
        }
        let mut el = col()
            .gap(from_theme(|t| t.gap_small))
            .opacity(dimmed(&disabled));
        if let Some(l) = label {
            el = el.child(
                text(l.follow())
                    .font_size(from_theme(|t| t.text_small))
                    .color(from_theme(|t| t.text_dim)),
            );
        }
        el = el.child(field);
        if let Some(e) = error {
            let shown = e.clone();
            el = el.child(show(wrong, move || {
                let e = shown.clone();
                text(move || e.get().unwrap_or_default())
                    .font_size(from_theme(|t| t.text_small))
                    .color(from_theme(|t| t.danger))
            }));
        }
        el
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oriel_ui::{Keysym, Mods, Session, Shot, div, signal};

    use super::*;

    const CTRL: Mods = Mods {
        ctrl: true,
        shift: false,
        alt: false,
        logo: false,
    };

    #[test]
    fn a_field_shown_takes_the_focus_if_asked() {
        let (open, value) = (signal(false), signal(String::new()));
        let mut s = Session::new(Shot::new(300.0, 100.0), move || {
            div().child(oriel_ui::show(
                move || open.get(),
                move || text_field(value).label("Name").bind(value).autofocus().el(),
            ))
        })
        .unwrap();
        s.type_text("no");
        open.set(true);
        s.advance(Duration::from_millis(16));
        s.type_text("yes");
        assert_eq!(value.get(), "yes");
    }

    #[test]
    fn password_follows_a_signal() {
        let value = signal(String::from("hunter2"));
        let hidden = signal(true);
        let mut s = Session::new(Shot::new(300.0, 100.0), move || {
            text_field(value).bind(value).password(hidden).el()
        })
        .unwrap();
        s.click(20.0, 16.0);
        s.key(Keysym::a, CTRL);
        s.key(Keysym::c, CTRL);
        assert_eq!(s.clipboard(), "", "hidden: nothing copied");

        hidden.set(false);
        s.advance(Duration::from_millis(16));
        s.key(Keysym::a, CTRL);
        s.key(Keysym::c, CTRL);
        assert_eq!(s.clipboard(), "hunter2");

        hidden.set(true);
        s.set_clipboard("");
        s.advance(Duration::from_millis(16));
        s.key(Keysym::a, CTRL);
        s.key(Keysym::c, CTRL);
        assert_eq!(s.clipboard(), "", "hidden again: nothing copied");
    }
}

//! Radio buttons: one of a few, all shown, chosen by a click or with the
//! arrows once one has the keyboard's focus.

use std::rc::Rc;

use oriel_ui::{
    El, FocusGroup, Interaction, IntoValue, Signal, View, col, from_theme, kind, row, show, text,
    theme,
};

use crate::{Handlers, Prop, dimmed, skin};

/// A group of radio buttons, made by `radio_group`.
pub struct RadioGroup<T> {
    options: Vec<(T, String)>,
    selected: Prop<T>,
    disabled: Prop<bool>,
    across: bool,
    on_change: Handlers<T>,
}

/// One radio button for each of `options` (a value and its label), the one
/// whose value is `selected` chosen.
pub fn radio_group<T: Clone + PartialEq + 'static>(
    options: impl IntoIterator<Item = (T, impl Into<String>)>,
    selected: impl IntoValue<T>,
) -> RadioGroup<T> {
    RadioGroup {
        options: options.into_iter().map(|(v, l)| (v, l.into())).collect(),
        selected: Prop::new(selected),
        disabled: Prop::new(false),
        across: false,
        on_change: Handlers::default(),
    }
}

impl<T: Clone + PartialEq + 'static> RadioGroup<T> {
    /// Called with the value chosen.
    pub fn on_change(mut self, f: impl Fn(T) + 'static) -> Self {
        self.on_change.push(f);
        self
    }

    /// Shows `s` and sets it when another is chosen.
    pub fn bind(mut self, s: Signal<T>) -> Self {
        self.selected = Prop::new(s);
        self.on_change(move |v| s.set(v))
    }

    pub fn disabled(mut self, d: impl IntoValue<bool>) -> Self {
        self.disabled = Prop::new(d);
        self
    }

    /// Side by side rather than one under another.
    pub fn horizontal(mut self) -> Self {
        self.across = true;
        self
    }
}

impl<T: Clone + PartialEq + 'static> View for RadioGroup<T> {
    type Kind = kind::Div;

    fn el(self) -> El<kind::Div> {
        let RadioGroup {
            options,
            selected,
            disabled,
            across,
            on_change,
        } = self;
        let options = Rc::new(options);
        let theme = theme();
        let choose = move |v: T| on_change.call(v);
        let items = options.iter().map(|(value, label)| {
            let is = {
                let (selected, value) = (selected.clone(), value.clone());
                move || selected.get() == value
            };
            let (edge, dot, tabbed) = (is.clone(), is.clone(), is.clone());
            let choose = choose.clone();
            // The focus coming to one chooses it, as a group of radio
            // buttons has it everywhere, once any is chosen: with none,
            // Tab comes to the first and chooses nothing.
            let arrived = {
                let (options, selected) = (options.clone(), selected.clone());
                let (choose, value) = (choose.clone(), value.clone());
                move |on: bool| {
                    let now = selected.get();
                    if on && now != value && options.iter().any(|(v, _)| *v == now) {
                        choose(value.clone());
                    }
                }
            };
            let value = value.clone();
            let i = Interaction::new();
            row()
                .gap(from_theme(|t| t.gap))
                .items_center()
                .interaction(i)
                .focus_default(tabbed)
                .on_focus(arrived)
                .on_click(move |_| choose(value.clone()))
                .child(
                    // A ring, the chosen one in the accent with a dot in
                    // it: round, as radio buttons have always been.
                    row()
                        .size(16.0, 16.0)
                        .no_shrink()
                        .center()
                        .radius(8.0)
                        .background(move || theme.with(|t| skin::fill(t, i)))
                        .border(1.5, move || {
                            let on = edge();
                            theme.with(|t| match (on, i.hovered()) {
                                (true, _) => skin::lit(t.accent, t, i),
                                (false, true) => t.text_dim,
                                (false, false) => t.text_faint,
                            })
                        })
                        .shadow(move || theme.with(|t| skin::ring_of(i, t)))
                        .child(show(dot, move || {
                            row()
                                .size(8.0, 8.0)
                                .radius(4.0)
                                .background(from_theme(|t| t.accent))
                        })),
                )
                .child(text(label.clone()))
        });
        let group = if across { row() } else { col() };
        // One stop for Tab, the chosen one; the arrows go to the next or
        // the one before, and round.
        let items: Vec<_> = items.collect();
        group
            .gap(from_theme(|t| t.gap_small))
            .disabled(disabled.follow())
            .opacity(dimmed(&disabled))
            .focus_group(FocusGroup::either().wrap())
            .children(items)
    }
}

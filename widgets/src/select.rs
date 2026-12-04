//! A select: one of a list, the chosen one shown, the rest in a menu that
//! opens under it when it is clicked, or Up or Down is pressed on it.

use std::rc::Rc;

use oriel_ui::{
    Color, Edges, El, FocusGroup, Interaction, IntoValue, Keysym, NodeRef, Popup, Shadow, Signal,
    View, col, from_theme, kind, row, scroll, signal, text, theme,
};

use crate::{Handlers, Prop, dimmed, ring, skin};
use oriel_ui_lucide::{CHEVRONS_UP_DOWN, icon};

/// A select, made by `select`.
pub struct Select<T> {
    options: Vec<(T, String)>,
    selected: Prop<T>,
    placeholder: String,
    disabled: Prop<bool>,
    on_change: Handlers<T>,
}

/// A select of `options` (a value and its label), showing the one whose
/// value is `selected`.
pub fn select<T: Clone + PartialEq + 'static>(
    options: impl IntoIterator<Item = (T, impl Into<String>)>,
    selected: impl IntoValue<T>,
) -> Select<T> {
    Select {
        options: options.into_iter().map(|(v, l)| (v, l.into())).collect(),
        selected: Prop::new(selected),
        placeholder: String::new(),
        disabled: Prop::new(false),
        on_change: Handlers::default(),
    }
}

impl<T: Clone + PartialEq + 'static> Select<T> {
    /// Called with the value chosen.
    pub fn on_change(mut self, f: impl Fn(T) + 'static) -> Self {
        self.on_change.push(f);
        self
    }

    pub fn bind(mut self, s: Signal<T>) -> Self {
        self.selected = Prop::new(s);
        self.on_change(move |v| s.set(v))
    }

    /// What it shows while what is selected is none of its options.
    pub fn placeholder(mut self, p: impl Into<String>) -> Self {
        self.placeholder = p.into();
        self
    }

    pub fn disabled(mut self, d: impl IntoValue<bool>) -> Self {
        self.disabled = Prop::new(d);
        self
    }
}

impl<T: Clone + PartialEq + 'static> View for Select<T> {
    type Kind = kind::Div;

    fn el(self) -> El<kind::Div> {
        let Select {
            options,
            selected,
            placeholder,
            disabled,
            on_change,
        } = self;
        let options = Rc::new(options);
        let open = signal(false);
        let me: NodeRef<kind::Div> = NodeRef::new();
        let theme = theme();
        let shown = {
            let (options, selected) = (options.clone(), selected.clone());
            move || {
                let now = selected.get();
                options
                    .iter()
                    .find(|(v, _)| *v == now)
                    .map_or_else(|| placeholder.clone(), |(_, l)| l.clone())
            }
        };
        let menu = {
            let (options, selected) = (options.clone(), selected.clone());
            move || menu(&options, &selected, &on_change, open, me)
        };
        let i = Interaction::new();
        let ring = ring(i);
        row()
            .node_ref(me)
            .gap(from_theme(|t| t.gap))
            .items_center()
            .justify_between()
            .padding(Edges::xy(12.0, 7.0))
            .radius(from_theme(|t| t.radius_small))
            // In a border as a plain button is.
            .background(move || theme.with(|t| skin::fill(t, i)))
            .border(skin::BORDER, move || {
                theme.with(|t| skin::edge(t, i.hovered()))
            })
            .shadow(ring)
            .interaction(i)
            .disabled(disabled.follow())
            .opacity(dimmed(&disabled))
            .on_click(move |_| open.set(true))
            // The arrows bring the menu out, where they then go through it:
            // nothing is chosen until Enter, as what is chosen may take
            // hold at once.
            .on_key(move |k| {
                // With Alt too, as elsewhere.
                let mine =
                    matches!(k.sym, Keysym::Up | Keysym::Down) && !(k.mods.ctrl || k.mods.logo);
                if mine {
                    open.set(true);
                }
                mine
            })
            .popup(Popup::menu(open, menu))
            .child(text(shown).nowrap())
            .child(
                icon(CHEVRONS_UP_DOWN.stroke_width(2.5))
                    .size(12.0, 12.0)
                    .color(from_theme(|t| t.text_dim)),
            )
    }
}

/// The menu of options, at least as wide as the select, the chosen one
/// tinted and focused, so that the arrows go on from it.
fn menu<T: Clone + PartialEq + 'static>(
    options: &Rc<Vec<(T, String)>>,
    selected: &Prop<T>,
    on_change: &Handlers<T>,
    open: Signal<bool>,
    anchor: NodeRef<kind::Div>,
) -> El<kind::Div> {
    let theme = theme();
    let now = selected.get();
    // With none chosen the first has the focus, for the arrows to go from.
    let none = !options.iter().any(|(v, _)| *v == now);
    let width = anchor.bounds().map_or(0.0, |b| b.w);
    let items: Vec<_> = options
        .iter()
        .enumerate()
        .map(|(k, (value, label))| {
            let chosen = *value == now;
            let (value, on_change) = (value.clone(), on_change.clone());
            // Where the pointer or the focus is, faintly filled; the chosen
            // one tinted in the accent.
            let lit = move |l: oriel_ui::Look| l.background(theme.with(|t| t.hover()));
            let mut item = row()
                .padding(Edges::xy(10.0, 5.0))
                .radius(from_theme(|t| (t.radius_small - 4.0).max(2.0)))
                .background(move || {
                    theme.with(|t| if chosen { t.tint() } else { Color::TRANSPARENT })
                })
                .hover(lit)
                .focused(lit)
                .on_click(move |_| {
                    open.set(false);
                    on_change.call(value.clone());
                })
                .child(text(label.clone()).nowrap());
            if chosen || (k == 0 && none) {
                item = item.autofocus();
            }
            item
        })
        .collect();
    col()
        .padding(4.0)
        .min_w(width)
        .radius(from_theme(|t| t.radius_small))
        .background(from_theme(|t| t.surface))
        .border(skin::BORDER, from_theme(|t| t.outline()))
        // The one shadow of the components: a menu is over what is under it.
        .shadow(Shadow::new(0.0, 4.0, 16.0, Color::BLACK.alpha(0.25)))
        .child(
            // A long list (every locale there is) scrolls rather than
            // making a popup taller than any screen, or than the biggest
            // picture the GPU can draw.
            scroll()
                .max_h(MENU_HEIGHT)
                // Up and Down go through the options, and round.
                .focus_group(FocusGroup::vertical().wrap())
                .children(items),
        )
}

/// How tall the menu grows before it scrolls.
const MENU_HEIGHT: f32 = 360.0;

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use oriel_ui::{Mods, Session, Shot, dynamic};

    use super::*;

    /// Laid out with room to spare, as a popup's root is: as big as it
    /// comes out.
    fn menu_of(n: usize) -> (Session<'static>, NodeRef<kind::Div>) {
        let r: NodeRef<kind::Div> = NodeRef::new();
        let s = Session::new(Shot::new(800.0, 4000.0), move || {
            let options: Vec<_> = (0..n).map(|k| (k, format!("option {k}"))).collect();
            let m = menu(
                &Rc::new(options),
                &Prop::new(0),
                &Handlers::default(),
                signal(true),
                NodeRef::new(),
            );
            row().items_start().child(m.node_ref(r))
        })
        .unwrap();
        (s, r)
    }

    #[test]
    fn a_long_menu_scrolls_rather_than_growing() {
        let (_s, r) = menu_of(900);
        let b = r.bounds().unwrap();
        assert!(b.h <= MENU_HEIGHT + 10.0, "{b:?}");
        assert!(b.w > 50.0, "as wide as its options: {b:?}");
    }

    #[test]
    fn a_short_menu_is_as_tall_as_its_options() {
        let (_s, r) = menu_of(3);
        let b = r.bounds().unwrap();
        assert!(b.h > 60.0 && b.h < 150.0, "{b:?}");
    }

    #[test]
    fn the_focus_coming_to_it_does_not_make_it_again() {
        let (made, on) = (Rc::new(Cell::new(0)), signal(false));
        let count = made.clone();
        let mut s = Session::new(Shot::new(200.0, 60.0), move || {
            row().on_focus(move |f| on.set(f)).child(dynamic(move || {
                count.set(count.get() + 1);
                select([("a", "A"), ("b", "B")], || "a").el()
            }))
        })
        .unwrap();
        s.key(Keysym::Tab, Mods::default());
        s.advance(std::time::Duration::from_millis(50));
        assert!(on.get());
        assert_eq!(made.get(), 1);
    }

    /// A session has no popups, so that the menu comes is not seen here.
    #[test]
    fn the_arrows_are_its_own_and_choose_nothing() {
        let (chosen, passed) = (signal("b"), signal(Vec::new()));
        let mut s = Session::new(Shot::new(300.0, 100.0), move || {
            row()
                .on_key(move |k| {
                    passed.update(|p| p.push(k.sym));
                    false
                })
                .child(
                    select([("a", "A"), ("b", "B"), ("c", "C")], move || chosen.get())
                        .on_change(move |v| chosen.set(v)),
                )
        })
        .unwrap();
        let alt = Mods {
            alt: true,
            ..Mods::default()
        };
        s.key(Keysym::Tab, Mods::default());
        for (sym, mods) in [
            (Keysym::Down, Mods::default()),
            (Keysym::Up, Mods::default()),
            (Keysym::Down, alt),
            (Keysym::Left, alt),
            (Keysym::Home, Mods::default()),
        ] {
            s.key(sym, mods);
        }
        assert_eq!(chosen.get(), "b");
        assert_eq!(passed.get(), [Keysym::Tab, Keysym::Left, Keysym::Home]);
    }
}

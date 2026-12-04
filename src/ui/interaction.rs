//! What a program can follow of how the user is acting on an element:
//! whether the pointer is over it, it is pressed, the focus is in it, and
//! whether that focus shows. They are the states `hover`, `active` and
//! `focused` looks are for, as signals, so that what is inside an element
//! (the box of a check box in a row that takes the click) can change with
//! it.

use std::collections::HashMap;

use crate::reactive::{Scope, Signal, signal};
use crate::tree::{self, NodeId};

use super::Ui;

/// The states of an element, as signals, which an element given it with
/// `El::interaction` keeps up to date. `Copy`; read them in a closure a
/// builder follows: `.background(move || if i.hovered() { a } else { b })`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interaction {
    hovered: Signal<bool>,
    pressed: Signal<bool>,
    focused: Signal<bool>,
    focus_visible: Signal<bool>,
}

impl Interaction {
    /// Made in the current scope; all false until given to an element.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Interaction {
            hovered: signal(false),
            pressed: signal(false),
            focused: signal(false),
            focus_visible: signal(false),
        }
    }

    /// The mouse pointer is over it, or over something in it (when its
    /// `hover` look shows). Never while it is disabled.
    pub fn hovered(self) -> bool {
        self.hovered.get()
    }

    /// It is pressed and the pointer is still over it (when its `active`
    /// look shows): it is what takes the press, so it is clickable or
    /// dragged.
    pub fn pressed(self) -> bool {
        self.pressed.get()
    }

    /// The keyboard's focus is on it or on something in it, however it
    /// came there (as `on_focus` says).
    pub fn focused(self) -> bool {
        self.focused.get()
    }

    /// The focus is on it or in it and shows: it came by the keyboard, or
    /// it is on an input, which always shows it (when a `focused` look of
    /// what has it shows). What a ring around a control is drawn by.
    pub fn focus_visible(self) -> bool {
        self.focus_visible.get()
    }

    fn signals(self) -> [Signal<bool>; 4] {
        [self.hovered, self.pressed, self.focused, self.focus_visible]
    }

    fn alive(self) -> bool {
        self.hovered.is_alive()
    }
}

/// The states last told, by node, of those not all false.
pub(super) type Told = HashMap<NodeId, (Interaction, [bool; 4])>;

impl Ui {
    /// Tells the elements followed by an `Interaction` what states they
    /// are in now, where that changed. Called before a frame is laid out
    /// and after it is placed (where the pointer is over may have moved).
    pub(super) fn tell_states(&mut self) {
        let mut now: Told = HashMap::new();
        tree::with(|t| {
            let watched = |id: NodeId| t.get(id).and_then(|n| n.handlers()).and_then(|h| h.watch);
            for id in Self::chain(t, self.mouse.hit) {
                if let Some(w) = watched(id) {
                    let s = &mut now.entry(id).or_insert((w, [false; 4])).1;
                    s[0] = true;
                    s[1] = self.mouse.pressed == Some(id);
                }
            }
            let visible = self.focus.visible
                || self
                    .focus
                    .node
                    .is_some_and(|f| t.get(f).is_some_and(|n| n.input().is_some()));
            for id in Self::chain(t, self.focus.node) {
                if let Some(w) = watched(id) {
                    let s = &mut now.entry(id).or_insert((w, [false; 4])).1;
                    s[2] = true;
                    s[3] = visible;
                }
            }
        });
        let mut tell = Vec::new();
        for (id, &(w, was)) in &self.told {
            if !now.contains_key(id) {
                tell.push((w, was, [false; 4]));
            }
        }
        for (id, &(w, states)) in &now {
            let was = self.told.get(id).map_or([false; 4], |t| t.1);
            if was != states {
                tell.push((w, was, states));
            }
        }
        self.told = now;
        // Set outside the tree, in no scope of the program's: a signal of a
        // view that has gone is not told.
        Scope::root().run(|| {
            for (w, was, states) in tell {
                if !w.alive() {
                    continue;
                }
                for ((s, was), now) in w.signals().into_iter().zip(was).zip(states) {
                    if was != now {
                        s.set_if_changed(now);
                    }
                }
            }
        });
    }
}

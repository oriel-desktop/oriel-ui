//! Taking the mouse from the press.
//!
//! `on_pointer_down` is asked the moment a button goes down, before the
//! gestures compete for it (`gesture.rs`), and one that returns true has
//! the mouse until that button comes up: no gesture hears of the press.
//! Three things keep the two from getting in each other's way:
//!
//! - The nearest goes first, whichever of the two it is. Nodes are asked
//!   from the one under the mouse up, as far as the first that recognizes
//!   something of the same button itself: a button in an editor is clicked
//!   rather than captured by the editor.
//! - The mouse is one node's at a time. While a press has it the other
//!   buttons do nothing, and while the left button is doing something (a
//!   gesture, selecting, a bar) no other button takes the mouse from it.
//! - What took the mouse is told how that ended, once: `on_pointer_up`, or
//!   `on_pointer_cancel` if it was taken away or the node was disabled.
//!   One that is gone by then has no handlers left to tell.

use super::events::{self, PointerButton, Response};
use super::gesture::{self, Button, Device};
use super::{LastClick, Ui};
use crate::geom::{Rect, Vec2};
use crate::tree::{self, NodeId};

/// The press that has the mouse, and the last press as each node that
/// was asked whether it takes the mouse counted it.
#[derive(Default)]
pub(super) struct State {
    /// Its node's `on_pointer_down` took it.
    pub held: Option<Capture>,
    pub last: Vec<LastClick>,
}

/// A press that has the mouse: its button, the node that took it, and how
/// many clicks it made there.
#[derive(Debug, Clone, Copy)]
pub(super) struct Capture {
    button: Button,
    pub node: NodeId,
    count: u32,
}

impl Ui {
    /// A button of the mouse went down: asks those it is over whether they
    /// take the mouse. `None` if none does, and the press goes on to what
    /// else there is for it.
    pub(super) fn press_captures(&mut self, button: Button, pos: Vec2) -> Option<Response> {
        if button != Button::Left && self.left_in_use() {
            return None;
        }
        let asked: Vec<_> = tree::with(|t| {
            let mut asked = Vec::new();
            for id in Self::chain(t, self.mouse.hit) {
                let n = &t.nodes[id];
                // An input has its own use for the left button.
                if button == Button::Left && n.input().is_some() {
                    break;
                }
                if n.handles(|h| &h.pointer_down) {
                    asked.push((id, n.handlers_of(|h| &h.pointer_down), n.placed.rect));
                }
                let recognizes = match button {
                    Button::Left => gesture::takes_mouse(n),
                    other => n.handles(events::clicks_of(other)),
                };
                if recognizes {
                    break;
                }
            }
            asked
        });
        // Each counts its own presses, whoever else was asked of them.
        let mut before = match button {
            Button::Left => std::mem::take(&mut self.capture.last),
            _ => Vec::new(),
        };
        for (node, handlers, bounds) in asked {
            let count = match button {
                Button::Left => {
                    let was = before.iter().position(|c| c.node == node);
                    let mut last = was.map(|i| before.swap_remove(i));
                    let count = events::counted(&mut last, node, pos);
                    self.capture.last.extend(last);
                    count
                }
                _ => 1,
            };
            let press = self.pointer_button(button, pos, bounds, count);
            if !handlers.iter().fold(false, |took, h| h(&press) | took) {
                continue;
            }
            self.capture.held = Some(Capture {
                button,
                node,
                count,
            });
            // Another button still down does not click when it comes up.
            self.mouse.other = None;
            if button == Button::Left {
                if let Some(focus) = tree::with(|t| Self::press_focus(t, Some(node))) {
                    self.focus.visible = false;
                    self.set_focus(focus);
                }
                self.mouse.pressed = Some(node);
            }
            return Some(Response::ran(true));
        }
        None
    }

    /// A button went down or came up while a press has the mouse. `None`
    /// if none has.
    pub(super) fn captured_button(
        &mut self,
        button: Button,
        pressed: bool,
        pos: Vec2,
    ) -> Option<Response> {
        let c = self.capture.held?;
        if pressed || c.button != button {
            return Some(Response::default());
        }
        self.capture.held = None;
        if button == Button::Left {
            self.mouse.pressed = None;
        }
        let found = tree::with(|t| {
            let n = t.get(c.node)?;
            Some((n.handlers_of(|h| &h.pointer_up), n.placed.rect))
        });
        let mut ran = false;
        if let Some((handlers, bounds)) = found {
            let release = self.pointer_button(button, pos, bounds, c.count);
            handlers.iter().for_each(|h| h(&release));
            ran = !handlers.is_empty();
        }
        ran |= self.update_hover();
        Some(Response::ran(ran))
    }

    /// Takes the mouse away from what has it, which is told. Says whether
    /// there was anything to tell.
    pub(super) fn cancel_capture(&mut self) -> bool {
        let Some(c) = self.capture.held.take() else {
            return false;
        };
        if c.button == Button::Left {
            self.mouse.pressed = None;
        }
        let handlers = tree::with(|t| t.get(c.node).map(|n| n.handlers_of(|h| &h.pointer_cancel)));
        events::call(handlers.unwrap_or_default())
    }

    /// Takes the mouse away from what has it if that is gone or disabled.
    pub(super) fn let_go_of_capture(&mut self) -> bool {
        match self.capture.held {
            Some(c) if tree::with(|t| t.get(c.node).is_none() || t.disabled(c.node)) => {
                self.cancel_capture()
            }
            _ => false,
        }
    }

    /// The left button is down and doing something.
    fn left_in_use(&self) -> bool {
        self.mouse_tracked()
            || self.select.node.is_some()
            || self.select.grab.is_some()
            || self.bars.drag.is_some()
    }

    fn pointer_button(&self, button: Button, pos: Vec2, bounds: Rect, count: u32) -> PointerButton {
        PointerButton {
            pos,
            local: pos - bounds.origin(),
            bounds,
            button,
            count,
            mods: self.mods,
            device: Device::Mouse,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use super::*;
    use crate::reactive::signal;
    use crate::session::Session;
    use crate::ui::Phase;
    use crate::ui::tests::Rig;
    use crate::view::{El, col, input, kind, row, text};
    use crate::{Give, Shot};

    #[derive(Clone, Default)]
    struct Log(Rc<RefCell<Vec<String>>>);

    impl Log {
        fn put(&self, what: impl Into<String>) {
            self.0.borrow_mut().push(what.into());
        }

        /// What was put since it was last asked.
        fn take(&self) -> Vec<String> {
            self.0.take()
        }

        /// A handler that puts `what`.
        fn on<E>(&self, what: &'static str) -> impl Fn(&E) + 'static {
            let log = self.clone();
            move |_| log.put(what)
        }

        /// A handler that puts how far a drag is.
        fn on_drag(&self) -> impl Fn(&crate::Drag) + 'static {
            let log = self.clone();
            move |d| log.put(format!("drag {:?}", d.phase))
        }

        /// A box that takes the mouse from the presses of `buttons`, and
        /// puts the presses, how they end, and the moves.
        fn taker(
            &self,
            name: &'static str,
            (w, h): (f32, f32),
            buttons: &'static [Button],
        ) -> El<kind::Div> {
            let [down, moved, up, cancel] = [(); 4].map(|()| self.clone());
            col()
                .size(w, h)
                .on_pointer_down(move |e| {
                    down.put(format!("{name} down {:?} {}", e.button, e.count));
                    buttons.contains(&e.button)
                })
                .on_pointer_move(move |_| moved.put(format!("{name} move")))
                .on_pointer_up(move |e| up.put(format!("{name} up {:?} {}", e.button, e.count)))
                .on_pointer_cancel(move || cancel.put(format!("{name} cancel")))
        }
    }

    const LEFT: &[Button] = &[Button::Left];
    const RIGHT: &[Button] = &[Button::Right];
    const ANY: &[Button] = &[Button::Left, Button::Middle, Button::Right];
    const BIG: (f32, f32) = (180.0, 90.0);
    const SMALL: (f32, f32) = (60.0, 40.0);

    /// A session of what `view` makes, with the mouse at (10, 10).
    fn session(view: impl FnOnce(&Log) -> El<kind::Div>) -> (Session<'static>, Log) {
        let log = Log::default();
        let mut s = Session::new(Shot::new(200.0, 100.0), || view(&log)).unwrap();
        s.pointer_move(10.0, 10.0);
        log.take();
        (s, log)
    }

    fn small() -> El<kind::Div> {
        row().size(SMALL.0, SMALL.1)
    }

    #[test]
    fn a_nearer_click_is_not_captured_by_what_it_is_in() {
        let (mut s, log) = session(|l| {
            l.taker("outer", BIG, ANY)
                .child(small().on_click(l.on("click")))
        });
        s.click(10.0, 10.0);
        assert_eq!(log.take(), ["outer move", "click"]);
        // Beside it, the press is the outer one's.
        s.click(150.0, 80.0);
        assert_eq!(
            log.take(),
            ["outer move", "outer down Left 1", "outer up Left 1"]
        );
    }

    #[test]
    fn a_nearer_drag_is_not_captured_by_what_it_is_in() {
        let (mut s, log) = session(|l| {
            l.taker("outer", BIG, ANY)
                .child(small().on_drag(l.on_drag()))
        });
        s.press(Button::Left);
        s.pointer_move(50.0, 10.0);
        s.release(Button::Left);
        assert_eq!(
            log.take(),
            ["drag Start", "outer move", "drag Update", "drag End"]
        );
    }

    #[test]
    fn a_nearer_drag_out_is_not_captured_by_what_it_is_in() {
        let (mut s, log) = session(|l| {
            let asked = l.clone();
            l.taker("outer", BIG, ANY)
                .child(small().on_drag_out(move |_| {
                    asked.put("asked");
                    Some(Give::new("given"))
                }))
        });
        s.press(Button::Left);
        s.pointer_move(50.0, 10.0);
        assert_eq!(log.take(), ["outer move", "asked"]);
    }

    #[test]
    fn nearer_text_is_selected_rather_than_captured_by_what_it_is_in() {
        let (mut s, log) = session(|l| {
            l.taker("outer", BIG, ANY)
                .child(text("some words to select").selectable())
        });
        s.pointer_move(5.0, 8.0);
        log.take();
        s.press(Button::Left);
        s.pointer_move(60.0, 8.0);
        s.release(Button::Left);
        assert_eq!(log.take(), ["outer move"]);
    }

    #[test]
    fn a_nearer_input_keeps_the_left_button_alone() {
        let (mut s, log) = session(|l| {
            l.taker("outer", BIG, ANY)
                .child(input(signal(String::from("words"))).w(150.0))
        });
        s.click(10.0, 10.0);
        assert_eq!(log.take(), ["outer move"]);
        s.press(Button::Right);
        s.release(Button::Right);
        assert_eq!(log.take(), ["outer down Right 1", "outer up Right 1"]);
    }

    #[test]
    fn each_button_is_told_apart_by_what_is_nearer() {
        // What takes the right click leaves the left button, and the
        // other way about.
        let (mut s, log) = session(|l| {
            l.taker("outer", BIG, ANY).child(
                small()
                    .on_right_click(l.on("right"))
                    .on_middle_click(l.on("middle")),
            )
        });
        for b in [Button::Right, Button::Middle, Button::Left] {
            s.press(b);
            s.release(b);
        }
        assert_eq!(
            log.take(),
            ["right", "middle", "outer down Left 1", "outer up Left 1"]
        );

        let (mut s, log) = session(|l| {
            l.taker("outer", BIG, ANY)
                .child(small().on_click(l.on("click")))
        });
        s.press(Button::Right);
        s.release(Button::Right);
        assert_eq!(log.take(), ["outer down Right 1", "outer up Right 1"]);
    }

    #[test]
    fn what_a_finger_alone_does_leaves_the_mouse() {
        let (mut s, log) = session(|l| {
            l.taker("outer", BIG, ANY)
                .child(small().on_long_press(l.on("held")).on_pinch(l.on("pinch")))
        });
        s.press(Button::Left);
        s.release(Button::Left);
        assert_eq!(log.take(), ["outer down Left 1", "outer up Left 1"]);
    }

    #[test]
    fn a_node_s_own_press_is_asked_before_its_gestures() {
        let (mut s, log) = session(|l| {
            l.taker("a", SMALL, LEFT)
                .on_click(l.on("click"))
                .on_drag(l.on_drag())
                .on_right_click(l.on("right"))
        });
        // Taking it, none of them hears of the press.
        s.press(Button::Left);
        s.pointer_move(40.0, 10.0);
        s.release(Button::Left);
        assert_eq!(log.take(), ["a down Left 1", "a move", "a up Left 1"]);
        // Not taking it, they have it, and the press has no end to tell.
        s.press(Button::Right);
        s.release(Button::Right);
        assert_eq!(log.take(), ["a down Right 1", "right"]);
    }

    #[test]
    fn one_that_does_not_take_the_press_leaves_it_to_those_above() {
        let (mut s, log) = session(|l| {
            l.taker("outer", BIG, ANY)
                .child(l.taker("inner", SMALL, &[]))
        });
        s.press(Button::Left);
        s.release(Button::Left);
        assert_eq!(
            log.take(),
            ["inner down Left 1", "outer down Left 1", "outer up Left 1"]
        );

        // As far as the first with something of its own to do with it.
        let (mut s, log) = session(|l| {
            let inner = l.taker("inner", SMALL, &[]).on_click(l.on("click"));
            l.taker("outer", BIG, ANY).child(inner)
        });
        s.press(Button::Left);
        s.release(Button::Left);
        assert_eq!(log.take(), ["inner down Left 1", "click"]);
    }

    #[test]
    fn other_buttons_do_nothing_while_one_has_the_mouse() {
        for other in [Button::Right, Button::Middle] {
            for buttons in [LEFT, ANY] {
                let (mut s, log) = session(|l| {
                    l.taker("a", SMALL, buttons)
                        .on_right_click(l.on("right"))
                        .on_middle_click(l.on("middle"))
                });
                s.press(Button::Left);
                s.press(other);
                s.release(other);
                assert_eq!(log.take(), ["a down Left 1"]);
                // It still has the mouse, outside itself too.
                s.pointer_move(150.0, 80.0);
                s.release(Button::Left);
                assert_eq!(log.take(), ["a move", "a up Left 1"]);
                // And has let go of it.
                s.pointer_move(160.0, 80.0);
                assert!(log.take().is_empty());
            }
        }
    }

    #[test]
    fn the_left_button_does_nothing_while_another_has_the_mouse() {
        let (mut s, log) = session(|l| {
            l.taker("a", SMALL, RIGHT)
                .on_click(l.on("click"))
                .on_drag(l.on_drag())
        });
        s.press(Button::Right);
        s.press(Button::Left);
        s.pointer_move(40.0, 10.0);
        s.release(Button::Right);
        assert_eq!(log.take(), ["a down Right 1", "a move", "a up Right 1"]);
        s.pointer_move(45.0, 10.0);
        s.release(Button::Left);
        assert_eq!(log.take(), ["a move"]);
    }

    #[test]
    fn a_button_down_before_one_takes_the_mouse_does_not_click() {
        let (mut s, log) = session(|l| l.taker("a", SMALL, LEFT).on_right_click(l.on("right")));
        s.press(Button::Right);
        s.press(Button::Left);
        s.release(Button::Left);
        s.release(Button::Right);
        assert_eq!(
            log.take(),
            ["a down Right 1", "a down Left 1", "a up Left 1"]
        );
    }

    #[test]
    fn no_button_takes_the_mouse_from_a_drag() {
        let (mut s, log) = session(|l| l.taker("a", SMALL, RIGHT).on_drag(l.on_drag()));
        s.press(Button::Left);
        s.pointer_move(30.0, 10.0);
        log.take();
        s.press(Button::Right);
        s.pointer_move(50.0, 10.0);
        s.release(Button::Right);
        s.pointer_move(90.0, 10.0);
        s.release(Button::Left);
        assert_eq!(
            log.take(),
            ["a move", "drag Update", "drag Update", "drag End"]
        );
        // With the drag over, it may.
        s.pointer_move(10.0, 10.0);
        s.press(Button::Right);
        s.release(Button::Right);
        assert_eq!(log.take(), ["a move", "a down Right 1", "a up Right 1"]);
    }

    #[test]
    fn no_button_takes_the_mouse_from_selecting_in_an_input() {
        let (mut s, log) = session(|l| {
            l.taker("outer", BIG, RIGHT)
                .child(input(signal(String::from("words"))).w(150.0))
        });
        s.press(Button::Left);
        s.press(Button::Right);
        s.release(Button::Right);
        s.release(Button::Left);
        assert!(log.take().is_empty());
    }

    #[test]
    fn no_button_takes_the_mouse_from_what_may_be_dragged_out_of_an_input() {
        let (mut s, log) = session(|l| {
            l.taker("outer", BIG, RIGHT)
                .child(input(signal(String::from("words"))).w(150.0))
        });
        // All of it selected, and pressed on again.
        s.click(10.0, 10.0);
        s.click(10.0, 10.0);
        s.click(10.0, 10.0);
        s.advance(Duration::from_secs(1));
        s.press(Button::Left);
        log.take();
        s.press(Button::Right);
        s.release(Button::Right);
        s.release(Button::Left);
        assert!(log.take().is_empty());
    }

    #[test]
    fn no_button_takes_the_mouse_from_a_bar() {
        let (mut s, log) = session(|l| {
            l.taker("outer", (200.0, 100.0), RIGHT).child(
                crate::scroll()
                    .size(200.0, 100.0)
                    .child(row().size(150.0, 1000.0)),
            )
        });
        s.scroll(0.0, 10.0);
        s.pointer_move(198.0, 10.0);
        s.press(Button::Left);
        log.take();
        s.press(Button::Right);
        s.release(Button::Right);
        s.release(Button::Left);
        assert!(log.take().is_empty());
        s.press(Button::Right);
        s.release(Button::Right);
        assert_eq!(log.take(), ["outer down Right 1", "outer up Right 1"]);
    }

    #[test]
    fn one_the_mouse_is_taken_from_is_told_once() {
        // By a modal dialog, or by the compositor moving the window.
        let takes: [fn(&mut Rig); 2] = [
            |r| assert!(r.ui.cancel_pointers().changed),
            |r| assert!(r.ui.cancel_mouse().changed),
        ];
        for take in takes {
            let off = signal(false);
            for disabled in [false, true] {
                let log = Log::default();
                off.set(false);
                let view = log.taker("a", SMALL, LEFT).disabled(move || off.get());
                let mut r = Rig::new(view, (200.0, 100.0));
                r.ui.pointer_move(10.0, 10.0, &mut r.ts);
                r.ui.mouse_button(Button::Left, true, &mut r.ts);
                // Disabled, with nothing having come since.
                off.set(disabled);
                crate::reactive::flush();
                log.take();
                take(&mut r);
                r.ui.mouse_button(Button::Left, false, &mut r.ts);
                r.frame();
                assert_eq!(log.take(), ["a cancel"]);
            }
        }
    }

    #[test]
    fn one_that_is_disabled_is_told_it_lost_the_mouse() {
        for button in [Button::Left, Button::Right] {
            // Told by what comes next, whichever that is: a frame, a move,
            // or the button coming up.
            for next in 0..3 {
                let off = signal(false);
                let (mut s, log) =
                    session(|l| l.taker("a", SMALL, ANY).disabled(move || off.get()));
                s.press(button);
                log.take();
                off.set(true);
                crate::reactive::flush();
                match next {
                    0 => s.advance(Duration::from_millis(32)),
                    1 => s.pointer_move(90.0, 50.0),
                    _ => s.release(button),
                }
                assert_eq!(log.take(), ["a cancel"], "{button:?}, {next}");
                // Once, and nothing after it.
                s.pointer_move(20.0, 20.0);
                s.release(button);
                assert!(log.take().is_empty());
                // Enabled again it may take the mouse again.
                off.set(false);
                s.advance(Duration::from_millis(500));
                s.pointer_move(10.0, 10.0);
                log.take();
                s.press(button);
                s.release(button);
                assert_eq!(
                    log.take(),
                    [format!("a down {button:?} 1"), format!("a up {button:?} 1")]
                );
            }
        }
    }

    #[test]
    fn one_disabled_is_told_by_the_next_event_before_any_frame() {
        let ends: [fn(&mut Rig); 2] = [
            |r| drop(r.ui.pointer_move(90.0, 50.0, &mut r.ts)),
            |r| drop(r.ui.mouse_button(Button::Left, false, &mut r.ts)),
        ];
        for end in ends {
            let off = signal(false);
            let log = Log::default();
            let view = log.taker("a", SMALL, LEFT).disabled(move || off.get());
            let mut r = Rig::new(view, (200.0, 100.0));
            r.ui.pointer_move(10.0, 10.0, &mut r.ts);
            r.ui.mouse_button(Button::Left, true, &mut r.ts);
            log.take();
            off.set(true);
            crate::reactive::flush();
            end(&mut r);
            assert_eq!(log.take(), ["a cancel"]);
        }
    }

    #[test]
    fn one_under_what_is_disabled_is_told_it_lost_the_mouse() {
        let off = signal(false);
        let (mut s, log) = session(|l| {
            col()
                .child(l.taker("a", SMALL, LEFT))
                .disabled(move || off.get())
        });
        s.press(Button::Left);
        off.set(true);
        s.advance(Duration::from_millis(32));
        assert_eq!(log.take(), ["a down Left 1", "a cancel"]);
    }

    #[test]
    fn one_that_is_gone_lets_go_of_the_mouse() {
        let there = signal(true);
        let (mut s, log) = session(|l| {
            let l = l.clone();
            let other = small()
                .on_click(l.on("click"))
                .on_right_click(l.on("right"));
            col().child(other).child(crate::show(
                move || there.get(),
                move || l.taker("a", SMALL, LEFT),
            ))
        });
        s.pointer_move(10.0, 60.0);
        log.take();
        s.press(Button::Left);
        there.set(false);
        s.advance(Duration::from_millis(32));
        assert_eq!(log.take(), ["a down Left 1"]);
        // The mouse is free before the button comes up.
        s.pointer_move(10.0, 10.0);
        s.press(Button::Right);
        s.release(Button::Right);
        assert_eq!(log.take(), ["right"]);
        s.release(Button::Left);
        s.click(10.0, 10.0);
        assert_eq!(log.take(), ["click"]);
    }

    #[test]
    fn the_release_says_how_many_clicks_the_press_was() {
        let (mut s, log) = session(|l| l.taker("a", SMALL, LEFT));
        for n in 1..=3 {
            s.press(Button::Left);
            s.release(Button::Left);
            assert_eq!(
                log.take(),
                [format!("a down Left {n}"), format!("a up Left {n}")]
            );
        }
    }

    #[test]
    fn each_counts_its_own_clicks() {
        let (mut s, log) = session(|l| l.taker("outer", BIG, LEFT).child(l.taker("a", SMALL, &[])));
        for n in 1..=3 {
            s.press(Button::Left);
            s.release(Button::Left);
            assert_eq!(
                log.take(),
                [
                    format!("a down Left {n}"),
                    format!("outer down Left {n}"),
                    format!("outer up Left {n}")
                ]
            );
        }
        // Elsewhere in the outer one, it is another first click of its.
        s.pointer_move(150.0, 80.0);
        log.take();
        s.press(Button::Left);
        assert_eq!(log.take(), ["outer down Left 1"]);
    }

    #[test]
    fn a_finger_takes_nothing_from_the_press() {
        let (mut s, log) = session(|l| l.taker("a", SMALL, ANY).on_click(l.on("tap")));
        s.touch(0, Phase::Start, 10.0, 10.0);
        s.touch(0, Phase::End, 10.0, 10.0);
        assert_eq!(log.take(), ["tap"]);
    }
}

//! The bar along the edge of a scrolled box that shows how far it is
//! scrolled, and that the mouse moves it by.
//!
//! It is drawn over the box's children rather than beside them, so it
//! takes no room and nothing is laid out again for it: a thin bar that
//! grows wider, on a track of its own, while the pointer is over the strip
//! along that edge. There the mouse takes it: pressing on the bar and
//! dragging moves the box as far as the bar goes, and pressing on the
//! track beside it puts the bar's middle there and goes on as a drag. A
//! finger scrolls the box itself, never the bar.
//!
//! How it is shown is the box's `Scrollbar`: by default it comes when the
//! box scrolls, or the pointer moves over the box, and fades out once that
//! has been still for a second; it stays while the pointer is over it or it
//! is dragged. The surface keeps which bars show, and steps their fading at
//! each tick.
//!
//! The keys that scroll are here too: Page Up and Down, Home and End, and
//! the arrow keys the way a box scrolls, for the box nearest above what is
//! focused (or under the pointer, when nothing is) that can go that way.

use std::time::{Duration, Instant};

use xkbcommon::xkb::{Keysym, keysyms};

use super::Ui;
use crate::geom::{Rect, Vec2};
use crate::input::Mods;
use crate::style::Color;
use crate::tree::{self, Axis, NodeId, Placed, Tree};

/// When a scrolled box shows its bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scrollbar {
    /// While it scrolls or the pointer moves over it, fading out a second
    /// after.
    #[default]
    Auto,
    /// Whenever there is more than shows.
    Always,
    /// Never; the wheel, a finger and the keys still scroll it.
    Hidden,
}

/// What a scrolled box keeps of its bar.
#[derive(Debug, Default)]
pub(crate) struct Bar {
    pub mode: Scrollbar,
    /// What it is painted with, if the program said.
    pub color: Option<Color>,
    /// What it is painted with otherwise: the theme's, followed.
    pub themed: Color,
    /// How much of it shows (`Auto`), 0 to 1.
    pub alpha: f32,
    /// Since when it has shown whole; `None` from when it was shown until
    /// the next tick says when that was.
    pub since: Option<Instant>,
    /// Where its box was last scrolled, and how far it could be: when
    /// either changes, it shows. `None` until it is first placed, so that
    /// a box does not show its bar for coming.
    pub placed: Option<(f32, f32)>,
}

/// The bar's thickness, thin and while the pointer is over it, how far it
/// is from the box's edge, and the strip along that edge the mouse takes
/// it in.
const THIN: f32 = 4.0;
const WIDE: f32 = 8.0;
const MARGIN: f32 = 2.0;
const ZONE: f32 = WIDE + 2.0 * MARGIN;
/// It is never shorter than this, unless the box is.
const SHORTEST: f32 = 24.0;
/// How much of what the bar is painted with its track is.
const TRACK: f32 = 0.35;
/// How long it stays once still, and how long it then takes to go.
const IDLE: Duration = Duration::from_millis(1000);
const FADE: Duration = Duration::from_millis(250);
/// How far an arrow key scrolls, and a page key as a part of the box.
const STEP: f32 = 48.0;
const PAGE: f32 = 0.9;

/// Where a box's bar is, in the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Geometry {
    /// The strip along the edge where the mouse takes it.
    pub zone: Rect,
    /// What it moves along, drawn while it is wide.
    pub track: Rect,
    pub thumb: Rect,
    /// Where the track starts the way the box scrolls, how long it is, and
    /// how long the bar is when not past an end.
    start: f32,
    len: f32,
    thumb_len: f32,
}

/// Where the bar of a box placed as `p` is, scrolling along `axis`; none
/// if all of what is in it shows.
pub(super) fn geometry(p: &Placed, axis: Axis, wide: bool) -> Option<Geometry> {
    if p.max_scroll <= 0.5 {
        return None;
    }
    let inner = p.rect.inset(p.border);
    let (start, len) = match axis {
        Axis::Y => (inner.y, inner.h),
        Axis::X => (inner.x, inner.w),
    };
    if len < 1.0 {
        return None;
    }
    let thumb_len = (len * len / (len + p.max_scroll)).clamp(SHORTEST.min(len), len);
    // Past an end, it is shorter by as much, against that end.
    let over = (-p.scroll).max(p.scroll - p.max_scroll).max(0.0);
    let shown = (thumb_len - over).max(8.0_f32.min(thumb_len));
    let at = (len - shown) * (p.scroll / p.max_scroll).clamp(0.0, 1.0);
    let w = if wide { WIDE } else { THIN };
    let (zone, track, thumb) = match axis {
        Axis::Y => {
            let x = inner.x + inner.w - MARGIN - w;
            (
                Rect {
                    x: inner.x + inner.w - ZONE,
                    y: inner.y,
                    w: ZONE,
                    h: inner.h,
                },
                Rect {
                    x,
                    y: inner.y,
                    w,
                    h: inner.h,
                },
                Rect {
                    x,
                    y: inner.y + at,
                    w,
                    h: shown,
                },
            )
        }
        Axis::X => {
            let y = inner.y + inner.h - MARGIN - w;
            (
                Rect {
                    x: inner.x,
                    y: inner.y + inner.h - ZONE,
                    w: inner.w,
                    h: ZONE,
                },
                Rect {
                    x: inner.x,
                    y,
                    w: inner.w,
                    h: w,
                },
                Rect {
                    x: inner.x + at,
                    y,
                    w: shown,
                    h: w,
                },
            )
        }
    };
    Some(Geometry {
        zone,
        track,
        thumb,
        start,
        len,
        thumb_len,
    })
}

/// How much of a box's bar shows, as it is now.
pub(super) fn shown(bar: &Bar) -> f32 {
    match bar.mode {
        Scrollbar::Auto => bar.alpha,
        Scrollbar::Always => 1.0,
        Scrollbar::Hidden => 0.0,
    }
}

/// What a box's bar is painted with: the bar and its track.
pub(super) fn colors(bar: &Bar) -> (Color, Color) {
    let c = bar.color.unwrap_or(bar.themed);
    (c, c.alpha(TRACK))
}

/// The bar of `id` shows from now, if it fades; says whether it did not.
pub(super) fn wake(t: &mut Tree, id: NodeId) -> bool {
    let Some(n) = t.get_mut(id) else {
        return false;
    };
    let can = n.placed.max_scroll > 0.5;
    let Some(s) = n.scroller_mut() else {
        return false;
    };
    if s.bar.mode != Scrollbar::Auto || !can {
        return false;
    }
    let was = s.bar.alpha;
    s.bar.alpha = 1.0;
    s.bar.since = None;
    if was != 1.0 {
        t.mark_paint(id);
    }
    true
}

/// The box placed as `p` was placed again: says whether how far it is
/// scrolled, or can be, changed since, which shows its bar.
pub(super) fn moved(bar: &mut Bar, p: &Placed) -> bool {
    let now = (p.scroll, p.max_scroll);
    let before = bar.placed.replace(now);
    before.is_some_and(|b| b != now)
}

/// Where a key takes a box: so far, so many times as far as it is long,
/// or to an end.
#[derive(Debug, Clone, Copy)]
enum Goes {
    By(f32),
    Pages(f32),
    Start,
    End,
}

/// The bars a surface shows: of which boxes, and which one the mouse is
/// over or drags.
#[derive(Default)]
pub(super) struct State {
    /// The boxes whose bars show, fading when still.
    pub shown: Vec<NodeId>,
    /// The one whose bar the mouse is over.
    pub hover: Option<NodeId>,
    /// The one whose bar it drags.
    pub drag: Option<BarDrag>,
}

/// A drag of a bar: its box, and how far along the bar it was taken.
#[derive(Debug, Clone, Copy)]
pub(super) struct BarDrag {
    pub node: NodeId,
    grab: f32,
}

impl Ui {
    /// The box whose bar the mouse at `pos` would take: the nearest above
    /// what is there whose bar shows and whose strip `pos` is in.
    pub(super) fn bar_at(&self, pos: Vec2) -> Option<NodeId> {
        let hit = self.hit_test(pos.x, pos.y);
        tree::with(|t| {
            Self::path(t, hit).into_iter().find(|&i| {
                let n = &t.nodes[i];
                let (Some(axis), Some(s)) = (n.scroll_axis(), n.scroller()) else {
                    return false;
                };
                shown(&s.bar) > 0.0
                    && n.placed.clip.contains(pos.x, pos.y)
                    && geometry(&n.placed, axis, false)
                        .is_some_and(|g| g.zone.contains(pos.x, pos.y))
            })
        })
    }

    /// The mouse moved to `pos`: the bar under it grows, a dragged one
    /// moves its box, and the bars of the boxes it is over show.
    pub(super) fn bar_pointer(&mut self, pos: Vec2) -> bool {
        if let Some(d) = self.bars.drag {
            return self.drag_bar(d, pos);
        }
        let over = self.bar_at(pos);
        let mut redraw = false;
        if over != self.bars.hover {
            tree::with(|t| {
                for id in [self.bars.hover, over].into_iter().flatten() {
                    t.mark_paint(id);
                }
            });
            self.bars.hover = over;
            redraw = true;
        }
        let boxes: Vec<NodeId> = tree::with(|t| {
            Self::path(t, self.mouse.hit)
                .into_iter()
                .filter(|&i| wake(t, i))
                .collect()
        });
        for id in boxes {
            redraw = true;
            self.show_bar(id);
        }
        redraw
    }

    /// The left button pressed at `pos`: if on a bar, the mouse takes it,
    /// and pressed on its track, the bar goes there first.
    pub(super) fn press_bar(&mut self, pos: Vec2) -> bool {
        let Some(node) = self.bar_at(pos) else {
            return false;
        };
        let Some((g, axis)) = tree::with(|t| {
            let n = t.get_mut(node)?;
            let axis = n.scroll_axis()?;
            // Whatever moved it stops.
            n.scroller_mut()?.motion = None;
            Some((geometry(&n.placed, axis, true)?, axis))
        }) else {
            return false;
        };
        self.scroll.moving.retain(|&n| n != node);
        let along = axis.of(pos);
        let (from, to) = match axis {
            Axis::Y => (g.thumb.y, g.thumb.y + g.thumb.h),
            Axis::X => (g.thumb.x, g.thumb.x + g.thumb.w),
        };
        let grab = if (from..to).contains(&along) {
            along - from
        } else {
            g.thumb_len / 2.0
        };
        let d = BarDrag { node, grab };
        self.bars.drag = Some(d);
        self.bars.hover = Some(node);
        self.drag_bar(d, pos);
        true
    }

    /// The left button let go: says whether it had taken a bar.
    pub(super) fn release_bar(&mut self) -> bool {
        let Some(d) = self.bars.drag.take() else {
            return false;
        };
        tree::with(|t| t.mark_paint(d.node));
        true
    }

    /// Moves the dragged bar's box as far as the bar goes to `pos`.
    fn drag_bar(&mut self, d: BarDrag, pos: Vec2) -> bool {
        tree::with(|t| {
            let Some(n) = t.get_mut(d.node) else {
                return false;
            };
            let Some(axis) = n.scroll_axis() else {
                return false;
            };
            let Some(g) = geometry(&n.placed, axis, true) else {
                return false;
            };
            let room = g.len - g.thumb_len;
            let at = axis.of(pos) - d.grab - g.start;
            let p = &mut n.placed;
            let to = if room > 0.0 {
                (at / room).clamp(0.0, 1.0) * p.max_scroll
            } else {
                0.0
            };
            if to == p.scroll {
                return false;
            }
            p.scroll = to;
            t.mark(d.node);
            true
        })
    }

    /// The bar of `id` shows: its fading is stepped from the next tick.
    pub(super) fn show_bar(&mut self, id: NodeId) {
        if !self.bars.shown.contains(&id) {
            self.bars.shown.push(id);
        }
    }

    /// Steps the fading of the bars that show; says whether one changed.
    pub(super) fn step_bars(&mut self, now: Instant) -> bool {
        let held = [self.bars.hover, self.bars.drag.map(|d| d.node)];
        let mut changed = false;
        self.bars.shown.retain(|&id| {
            tree::with(|t| {
                let Some(s) = t.get_mut(id).and_then(|n| n.scroller_mut()) else {
                    return false;
                };
                let b = &mut s.bar;
                if b.since.is_none() || held.contains(&Some(id)) {
                    b.since = Some(now);
                }
                let idle = now.saturating_duration_since(b.since.unwrap_or(now));
                let alpha = match idle.checked_sub(IDLE) {
                    None => 1.0,
                    Some(gone) => (1.0 - gone.as_secs_f32() / FADE.as_secs_f32()).max(0.0),
                };
                if alpha != b.alpha {
                    b.alpha = alpha;
                    t.mark_paint(id);
                    changed = true;
                }
                alpha > 0.0
            })
        });
        changed
    }

    /// When a bar that shows begins to fade (or is to be told when it was
    /// shown), and whether one fades now, wanting a tick at every frame.
    pub(super) fn bars_due(&self) -> (Option<Instant>, bool) {
        let now = crate::time::now();
        tree::with(|t| {
            let mut due: Option<Instant> = None;
            let mut fading = false;
            for &id in &self.bars.shown {
                let Some(s) = t.get(id).and_then(|n| n.scroller()) else {
                    continue;
                };
                let at = s.bar.since.map_or(now, |s| s + IDLE);
                if at <= now && s.bar.since.is_some() {
                    fading = true;
                } else {
                    due = Some(due.map_or(at, |d| d.min(at)));
                }
            }
            (due, fading)
        })
    }

    /// Page Up and Down, Home and End, and the arrow keys: the nearest box
    /// above what is focused (or under the pointer) that can go that way
    /// goes there, gliding; or, when none above it is such a box, the one
    /// that shows the largest, of those Tab could come to (the page of a
    /// window just opened, with nothing focused). Where that shows all it
    /// has, nothing else goes in its place. Says whether one did.
    #[allow(non_upper_case_globals)]
    pub(super) fn scroll_key(&mut self, sym: Keysym, mods: Mods, now: Instant) -> bool {
        use keysyms::*;
        if mods.ctrl || mods.alt || mods.logo {
            return false;
        }
        // An arrow goes only the way it points; the others whichever way the box does.
        let (axis, goes) = match sym.raw() {
            KEY_Up => (Some(Axis::Y), Goes::By(-STEP)),
            KEY_Down => (Some(Axis::Y), Goes::By(STEP)),
            KEY_Left => (Some(Axis::X), Goes::By(-STEP)),
            KEY_Right => (Some(Axis::X), Goes::By(STEP)),
            KEY_Page_Up => (None, Goes::Pages(-PAGE)),
            KEY_Page_Down => (None, Goes::Pages(PAGE)),
            KEY_Home => (None, Goes::Start),
            KEY_End => (None, Goes::End),
            _ => return false,
        };
        let from = self.focus.node.or(self.mouse.hit);
        let found = tree::with(|t| {
            let boxed = |i: &NodeId| {
                let a = t.get(*i).and_then(|n| n.scroll_axis());
                a.is_some_and(|a| axis.is_none_or(|w| w == a))
            };
            let mut boxes: Vec<NodeId> = Self::path(t, from).into_iter().filter(boxed).collect();
            if boxes.is_empty() {
                let scope = self.tab_scope(t, from);
                let shows = |i: &NodeId| {
                    let p = &t.nodes[*i].placed;
                    let r = p.rect.intersect(&p.clip);
                    r.w.max(0.0) * r.h.max(0.0)
                };
                let there = self.last.order.iter().copied().filter(boxed);
                boxes.extend(
                    there
                        .filter(|&i| shows(&i) > 0.0 && Self::path(t, Some(i)).contains(&scope))
                        .max_by(|a, b| shows(a).total_cmp(&shows(b))),
                );
            }
            boxes.into_iter().find_map(|i| {
                let n = &t.nodes[i];
                let a = n.scroll_axis()?;
                let p = &n.placed;
                if p.max_scroll <= 0.5 {
                    return None;
                }
                let inner = p.rect.inset(p.border);
                let len = match a {
                    Axis::Y => inner.h,
                    Axis::X => inner.w,
                };
                let target = n
                    .scroller()
                    .and_then(|s| s.motion.as_ref())
                    .and_then(|m| m.aim())
                    .unwrap_or(p.scroll);
                let to = match goes {
                    Goes::By(by) => target + by,
                    Goes::Pages(n) => target + len * n,
                    Goes::Start => 0.0,
                    Goes::End => p.max_scroll,
                }
                .clamp(0.0, p.max_scroll);
                ((to - target).abs() > 0.5).then_some((i, to))
            })
        });
        let Some((id, to)) = found else {
            return false;
        };
        self.glide(id, to, now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{BTN_LEFT, Rig};
    use super::*;
    use crate::Scrolled;
    use crate::input::Cursor;
    use crate::reactive::{flush, signal};
    use crate::view::{col, row, scroll};

    const GREEN: Color = Color::rgba(0.0, 1.0, 0.0, 1.0);

    /// A box 200 by 100 with 1000 of rows in it, its bar green; how far it
    /// is scrolled, and how many times what is in it was clicked.
    fn tall(mode: Scrollbar) -> (Rig, crate::Signal<f32>, crate::Signal<u32>) {
        let (at, clicks) = (signal(0.0f32), signal(0u32));
        let view = col().child(
            scroll()
                .size(200.0, 100.0)
                .scrollbar(mode)
                .scrollbar_color(GREEN)
                .on_scroll(move |s: &Scrolled| at.set(s.offset))
                .child(
                    col()
                        .on_click(move |_| clicks.update(|n| *n += 1))
                        .children((0..10).map(|_| row().h(100.0))),
                ),
        );
        (Rig::new(view, (300.0, 300.0)), at, clicks)
    }

    /// The green the bar is painted with: its rects, and its track's.
    fn bars(r: &mut Rig) -> (Vec<[f32; 4]>, usize) {
        let frame = r.frame();
        let green = |a: f32| {
            frame
                .instances
                .iter()
                .filter(move |i| i.fill == GREEN.alpha(a).to_array())
        };
        (green(1.0).map(|i| i.rect).collect(), green(TRACK).count())
    }

    fn press(r: &mut Rig, x: f32, y: f32) {
        r.ui.pointer_move(x, y, &mut r.ts);
        r.ui.button(BTN_LEFT, true, &mut r.ts);
        flush();
    }

    fn release(r: &mut Rig) {
        r.ui.button(BTN_LEFT, false, &mut r.ts);
        flush();
    }

    #[test]
    fn a_bar_shows_while_its_box_scrolls_and_then_fades() {
        let (mut r, at, _) = tall(Scrollbar::Auto);
        assert!(bars(&mut r).0.is_empty(), "not for coming");
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        r.wheel(0.0, 30.0);
        assert!(at.get() > 0.0);
        let (thumb, track) = bars(&mut r);
        assert_eq!((thumb.len(), track), (1, 0), "thin, with no track");
        assert_eq!(thumb[0][2], THIN);
        // The tick the loop does at once says when it was last moved.
        r.ui.tick(r.clock);
        // Still for a second, it fades, and is gone.
        r.clock += IDLE + FADE / 2;
        r.ui.tick(r.clock);
        assert!(bars(&mut r).0.is_empty(), "half gone, so no longer whole");
        r.clock += FADE;
        r.ui.tick(r.clock);
        r.frame();
        assert!(!r.ui.animating());
        // The pointer moving over the box shows it again.
        r.ui.pointer_move(60.0, 50.0, &mut r.ts);
        assert_eq!(bars(&mut r).0.len(), 1);
    }

    #[test]
    fn dragging_the_bar_moves_its_box() {
        let (mut r, at, clicks) = tall(Scrollbar::Always);
        // The bar is 24 long (the shortest), at the top of the strip by
        // the right edge; over it, it is wide and on a track.
        r.ui.pointer_move(195.0, 5.0, &mut r.ts);
        assert_eq!(r.ui.cursor(), Cursor::Default);
        let (thumb, track) = bars(&mut r);
        assert_eq!((thumb[0][2], track), (WIDE, 1));
        // Taken 5 down it, and moved 38: half of the 76 it can go.
        press(&mut r, 195.0, 5.0);
        r.ui.pointer_move(195.0, 43.0, &mut r.ts);
        r.frame();
        assert_eq!(at.get(), 450.0);
        // Out of the window and past the end, it stops at the end.
        r.ui.pointer_move(150.0, 290.0, &mut r.ts);
        r.frame();
        assert_eq!(at.get(), 900.0);
        release(&mut r);
        assert_eq!(clicks.get(), 0, "what is under it is not clicked");
        // Pressed on the track, the bar's middle goes there.
        press(&mut r, 195.0, 50.0);
        r.frame();
        release(&mut r);
        assert_eq!(at.get(), (50.0 - 12.0) / 76.0 * 900.0);
        assert_eq!(clicks.get(), 0);
        // Beside the strip, what is there is clicked.
        r.click(150.0, 50.0);
        assert_eq!(clicks.get(), 1);
    }

    #[test]
    fn a_hidden_bar_is_not_drawn_or_taken() {
        let (mut r, at, clicks) = tall(Scrollbar::Hidden);
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        r.wheel(0.0, 30.0);
        assert!(at.get() > 0.0);
        assert!(bars(&mut r).0.is_empty());
        r.click(195.0, 50.0);
        assert_eq!(clicks.get(), 1);
    }

    #[test]
    fn keys_scroll_the_box_under_the_pointer() {
        let (mut r, at, _) = tall(Scrollbar::Auto);
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        let key = |r: &mut Rig, k: u32| {
            r.ui.key(Keysym::from(k), "", true, Mods::default(), &mut r.ts);
            r.settle();
            at.get()
        };
        assert_eq!(key(&mut r, keysyms::KEY_Page_Down), 90.0);
        assert_eq!(key(&mut r, keysyms::KEY_Down), 90.0 + STEP);
        assert_eq!(key(&mut r, keysyms::KEY_End), 900.0);
        assert_eq!(key(&mut r, keysyms::KEY_Up), 900.0 - STEP);
        assert_eq!(key(&mut r, keysyms::KEY_Home), 0.0);
        assert_eq!(
            key(&mut r, keysyms::KEY_Left),
            0.0,
            "it does not go sideways"
        );
    }

    /// A press of a key, and the glide it starts come to rest.
    fn scrolled_by(r: &mut Rig, sym: u32) {
        r.ui.key(Keysym::from(sym), "", true, Mods::default(), &mut r.ts);
        r.frame();
        r.settle();
    }

    #[test]
    fn with_nothing_focused_the_largest_box_scrolls() {
        let (small, large) = (signal(0.0f32), signal(0.0f32));
        let button = crate::NodeRef::<crate::kind::Div>::new();
        let tall = |at: crate::Signal<f32>, w: f32| {
            scroll()
                .size(w, 100.0)
                .on_scroll(move |s: &Scrolled| at.set(s.offset))
                .child(col().children((0..10).map(|_| row().h(100.0))))
        };
        let view = row()
            .child(row().size(20.0, 20.0).focusable().node_ref(button))
            .child(tall(small, 50.0).child(row().size(20.0, 20.0).focusable()))
            .child(tall(large, 200.0));
        let mut r = Rig::new(view, (300.0, 100.0));
        scrolled_by(&mut r, keysyms::KEY_Page_Down);
        assert_eq!((small.get(), large.get()), (0.0, 90.0));
        // As from what is focused in none.
        button.focus();
        r.frame();
        scrolled_by(&mut r, keysyms::KEY_End);
        assert_eq!((small.get(), large.get()), (0.0, 900.0));
        // Focused in one, it is that one's, and at its end no other's.
        scrolled_by(&mut r, keysyms::KEY_Tab);
        assert_eq!(small.get(), 920.0, "what is focused is shown");
        scrolled_by(&mut r, keysyms::KEY_Home);
        assert_eq!((small.get(), large.get()), (0.0, 900.0));
        scrolled_by(&mut r, keysyms::KEY_Page_Up);
        assert_eq!((small.get(), large.get()), (0.0, 900.0));
    }

    #[test]
    fn a_box_that_shows_all_it_has_leaves_the_keys_to_no_other() {
        let side = signal(0.0f32);
        let button = crate::NodeRef::<crate::kind::Div>::new();
        let view = row()
            .child(
                scroll()
                    .size(50.0, 100.0)
                    .on_scroll(move |s: &Scrolled| side.set(s.offset))
                    .child(col().children((0..10).map(|_| row().h(100.0)))),
            )
            .child(
                scroll()
                    .size(200.0, 100.0)
                    .child(row().size(20.0, 20.0).focusable().node_ref(button)),
            );
        let mut r = Rig::new(view, (300.0, 100.0));
        scrolled_by(&mut r, keysyms::KEY_Page_Down);
        button.focus();
        r.frame();
        scrolled_by(&mut r, keysyms::KEY_Page_Down);
        assert_eq!(side.get(), 0.0);
    }

    #[test]
    fn what_is_under_a_trap_does_not_scroll_by_keys() {
        let at = signal(0.0f32);
        let view = col()
            .child(
                scroll()
                    .size(200.0, 100.0)
                    .on_scroll(move |s: &Scrolled| at.set(s.offset))
                    .child(col().children((0..10).map(|_| row().h(100.0)))),
            )
            .child(row().size(20.0, 20.0).focus_trap());
        let mut r = Rig::new(view, (200.0, 120.0));
        scrolled_by(&mut r, keysyms::KEY_Page_Down);
        assert_eq!(at.get(), 0.0);
    }
}

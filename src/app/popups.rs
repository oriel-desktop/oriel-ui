//! The popups of the app's surfaces: opening, placing and closing the
//! surface each is shown in, and what of the user's input is for them
//! rather than for what it landed on.
//!
//! A frame of a surface says which popups its nodes show (`PopupRequest`),
//! and `sync_popups` makes the surfaces match. A menu has the pointer and
//! keyboard while it is open; the compositor closes it for presses in other
//! programs, and the app for those in its own: a press outside a menu
//! closes it and is for nothing else, and the wheel outside it scrolls
//! nothing. A dropdown is closed by a press outside it and what it is
//! beside, which goes on to where it landed.
//! Escape closes the topmost menu, or a dropdown if what has the keyboard
//! does not take the key.

use std::time::Instant;

use xkbcommon::xkb::Keysym;

use super::{Role, Run, Surface};
use crate::geom::Vec2;
use crate::tree::{self, NodeId, PopupKind, Rect};
use crate::ui::{Fit, PopupRequest, Ui};
use crate::view::{Placed, Placement};
use crate::wayland::{Event, Mods, Phase, WindowId};

impl Run {
    /// The window a surface (a popup, maybe of a popup) belongs to.
    fn window_of(&self, mut id: WindowId) -> WindowId {
        while let Some(i) = self.index(id)
            && let Role::Popup { parent, .. } = self.surfaces[i].role
        {
            id = parent;
        }
        id
    }

    /// Opens, moves and closes the popups of surface `id` to match what its
    /// last frame gave.
    pub(super) fn sync_popups(&mut self, id: WindowId, wanted: Vec<PopupRequest>) {
        let open: Vec<(WindowId, NodeId)> = self
            .surfaces
            .iter()
            .filter_map(|s| match s.role {
                Role::Popup { parent, .. } if parent == id => Some((s.id, s.ui.root)),
                _ => None,
            })
            .collect();
        for &(child, root) in &open {
            if !wanted.iter().any(|p| p.root == root) {
                self.close(child);
            }
        }
        for req in wanted {
            let anchor = anchor_rect(req.anchor);
            match open.iter().find(|&&(_, r)| r == req.root).map(|&(c, _)| c) {
                Some(child) => {
                    if let Some(c) = self.index(child)
                        && let Role::Popup {
                            anchor: a,
                            placement: p,
                            size,
                            ..
                        } = &mut self.surfaces[c].role
                        && (*a != anchor || *p != req.placement)
                    {
                        *a = anchor;
                        *p = req.placement;
                        self.platform
                            .reposition_popup(child, anchor, *size, req.placement);
                    }
                }
                None => {
                    // Laid out once to know its size before it is opened.
                    let scale = self.platform.window(id).map_or(1.0, |w| w.scale);
                    let mut ui = Ui::for_root(req.root);
                    let f = ui.frame(Fit::Content, scale, &mut self.text, &mut self.images);
                    self.take_uploads();
                    ui.redraw();
                    let grab = req.kind == PopupKind::Menu;
                    let input = req.kind != PopupKind::Tooltip;
                    // The compositor is told of its box; its shadows are
                    // room around it in its surface, set when it is drawn.
                    let size = (f.content.w, f.content.h);
                    let Some(child) =
                        self.platform
                            .create_popup(id, anchor, size, req.placement, grab, input)
                    else {
                        continue;
                    };
                    if let Some(surface) = self.platform.surface(child) {
                        crate::wayland::surface_made(ui.root, None, surface);
                    }
                    self.surfaces.push(Surface {
                        id: child,
                        role: Role::Popup {
                            parent: id,
                            anchor,
                            placement: req.placement,
                            size,
                            resized: None,
                            kind: req.kind,
                        },
                        ui,
                        target: None,
                    });
                }
            }
        }
    }

    /// Tells each popup's content where the compositor put it
    /// (`popup_placed`), when that is not what it was last told.
    pub(super) fn tell_placed(&self) {
        for s in &self.surfaces {
            let Role::Popup {
                anchor,
                placement,
                size,
                ..
            } = &s.role
            else {
                continue;
            };
            let Some(at) = self.platform.popup_place(s.id) else {
                continue;
            };
            // As the positioner was told it.
            let size = (size.0.ceil().max(1.0) as i32, size.1.ceil().max(1.0) as i32);
            let now = placed(*anchor, *placement, size, at);
            let root = s.ui.root;
            let told = tree::with(|t| t.popups.iter().find(|p| p.root == root).map(|p| p.placed));
            if let Some(told) = told {
                told.set_if_changed(now);
            }
        }
    }

    /// The user closed a popup without choosing anything in it.
    pub(super) fn dismiss(&mut self, id: WindowId) {
        let Some(i) = self.index(id) else {
            return;
        };
        if !matches!(self.surfaces[i].role, Role::Popup { .. }) {
            return;
        }
        let root = self.surfaces[i].ui.root;
        self.close(id);
        Ui::dismiss(root);
    }

    /// A press in surface `id`, at `at` in it, closes the popups it is not
    /// in, of its own window and of the app's others alike (the compositor
    /// closes them only for presses in other programs, so a press on a
    /// desktop's background, a surface of the same program as the panel
    /// open over it, is the app's to tell), except a dropdown it is on what
    /// that is beside. Returns whether it closed a menu, which the press was
    /// for, then.
    fn press_closes_popups(&mut self, id: WindowId, at: Option<(f32, f32)>) -> bool {
        let chain = self.chain(id);
        let on_owner = |parent: WindowId, [x, y, w, h]: [i32; 4]| {
            parent == id
                && at.is_some_and(|(px, py)| {
                    px >= x as f32 && py >= y as f32 && px < (x + w) as f32 && py < (y + h) as f32
                })
        };
        let closing: Vec<(WindowId, PopupKind)> = self
            .surfaces
            .iter()
            .filter(|s| !chain.contains(&s.id))
            .filter_map(|s| match s.role {
                Role::Popup {
                    parent,
                    anchor,
                    kind,
                    ..
                } => (kind != PopupKind::Dropdown || !on_owner(parent, anchor))
                    .then_some((s.id, kind)),
                _ => None,
            })
            .collect();
        // Those opened last first, so that each is told before what it is
        // of takes it down with itself.
        for &(p, _) in closing.iter().rev() {
            self.dismiss(p);
        }
        closing.iter().any(|&(_, k)| k == PopupKind::Menu)
    }

    /// Surface `id` and the surfaces it is a popup of, nearest first.
    fn chain(&self, id: WindowId) -> Vec<WindowId> {
        let mut chain = vec![id];
        while let Some(i) = self.index(*chain.last().expect("not empty"))
            && let Role::Popup { parent, .. } = self.surfaces[i].role
        {
            chain.push(parent);
        }
        chain
    }

    /// Whether a menu is open that surface `id` is not in (neither that
    /// menu nor a popup of it).
    fn menu_elsewhere(&self, id: WindowId) -> bool {
        let chain = self.chain(id);
        self.surfaces.iter().any(|s| {
            matches!(
                s.role,
                Role::Popup {
                    kind: PopupKind::Menu,
                    ..
                }
            ) && !chain.contains(&s.id)
        })
    }

    /// Whether a popup just laid out, its box at `content` in a surface
    /// `size` big, can be shown: it is, once the compositor has made its
    /// box that size, and the configure that says so draws it again. Its
    /// surface is bigger by the room its shadows draw in, which is told
    /// along with the frame. A window always can.
    pub(super) fn popup_fits(&mut self, i: usize, content: Rect, size: (f32, f32)) -> bool {
        let id = self.surfaces[i].id;
        let Role::Popup {
            anchor,
            placement,
            size: asked,
            resized,
            kind,
            ..
        } = &mut self.surfaces[i].role
        else {
            return true;
        };
        let wanted = (content.w, content.h);
        if *asked != wanted {
            *asked = wanted;
            *resized = Some(Instant::now());
            self.platform
                .reposition_popup(id, *anchor, wanted, *placement);
            return false;
        }
        let (x, y) = (content.x.round() as i32, content.y.round() as i32);
        let geometry = [x, y, content.w.round() as i32, content.h.round() as i32];
        let input = *kind != PopupKind::Tooltip;
        self.platform
            .set_content(id, geometry, size, input.then_some(0));
        let Some(now) = self.platform.window(id).map(|w| w.size) else {
            return false;
        };
        let fits = (now.0 - size.0).abs() + (now.1 - size.1).abs() <= 0.5;
        if fits && let Role::Popup { resized, .. } = &mut self.surfaces[i].role {
            *resized = None;
        }
        fits
    }

    /// Whether an event for surface `id` was for the popups alone: a press
    /// that closed a menu, in a window or a popup alike, Escape closing one, or the
    /// wheel outside an open menu, which scrolls nothing: what the menu is
    /// of stays where it was, rather than taking its element out from
    /// under the menu that points at it.
    pub(super) fn popups_take(&mut self, id: WindowId, event: &Event) -> bool {
        if matches!(event, Event::Scroll { .. }) {
            return self.menu_elsewhere(id);
        }
        let press = matches!(
            event,
            Event::Button { pressed: true, .. }
                | Event::Touch {
                    phase: Phase::Begin,
                    ..
                }
        );
        if press {
            let at = match *event {
                Event::Touch { x, y, .. } => Some((x, y)),
                _ => self.index(id).and_then(|i| self.surfaces[i].ui.pointer()),
            };
            // In a popup too (a menu opened in a drawer that is itself
            // one): the press that closes a menu does nothing else there.
            return self.press_closes_popups(id, at);
        }
        match event {
            Event::Key {
                sym,
                text,
                mods,
                pressed: true,
                ..
            } if *sym == Keysym::Escape => self.escape(id, text, *mods),
            _ => false,
        }
    }

    /// Escape, with the keyboard in surface `id`: it closes the topmost
    /// menu of the window, wherever the keyboard is, or a dropdown if what
    /// has the keyboard leaves it the key. Says whether there was either.
    fn escape(&mut self, id: WindowId, text: &str, mods: Mods) -> bool {
        let window = self.window_of(id);
        let top = self.surfaces.iter().rev().find_map(|s| match s.role {
            Role::Popup { kind, .. }
                if kind != PopupKind::Tooltip && self.window_of(s.id) == window =>
            {
                Some((s.id, kind))
            }
            _ => None,
        });
        match top {
            Some((top, PopupKind::Menu)) => self.dismiss(top),
            Some((top, _)) => {
                // What has the keyboard keeps it either way.
                let taken = self
                    .index(id)
                    .is_some_and(|i| self.surfaces[i].ui.offer_key(Keysym::Escape, text, mods));
                if !taken {
                    self.dismiss(top);
                }
                if let Some(i) = self.index(id) {
                    self.surfaces[i].ui.redraw();
                }
            }
            None => return false,
        }
        true
    }
}

/// An element's rect as a popup's anchor, in whole logical pixels.
fn anchor_rect(r: Rect) -> [i32; 4] {
    let (x0, y0) = (r.x.round() as i32, r.y.round() as i32);
    let (x1, y1) = ((r.x + r.w).round() as i32, (r.y + r.h).round() as i32);
    [x0, y0, (x1 - x0).max(1), (y1 - y0).max(1)]
}

/// Where a popup `size` big was put (`at`) against where it was asked to
/// go (`placement` against `anchor`), all in the parent's logical pixels,
/// worked out as the compositor works out where it would go: on the
/// other side when it is there, and slid the rest of the way.
fn placed(anchor: [i32; 4], placement: Placement, (w, h): (i32, i32), at: (i32, i32)) -> Placed {
    let [ax, ay, aw, ah] = [anchor[0], anchor[1], anchor[2].max(1), anchor[3].max(1)];
    let (x, y) = at;
    // Where it would be, asked for and on the other side.
    let ((wx, wy), (ox, oy), flipped) = match placement {
        Placement::Below => ((ax, ay + ah), (ax, ay - h), y + h <= ay),
        Placement::Above => ((ax, ay - h), (ax, ay + ah), y >= ay + ah),
        Placement::AboveCentered => {
            let cx = ax + aw / 2 - w / 2;
            ((cx, ay - h), (cx, ay + ah), y >= ay + ah)
        }
        Placement::RightCentered => {
            let cy = ay + ah / 2 - h / 2;
            ((ax + aw, cy), (ax - w, cy), x + w <= ax)
        }
        Placement::Right => ((ax + aw, ay), (ax - w, ay), x + w <= ax),
        Placement::Left => ((ax - w, ay), (ax + aw, ay), x >= ax + aw),
    };
    let (ex, ey) = if flipped { (ox, oy) } else { (wx, wy) };
    let side = placement.side();
    Placed {
        moved: Vec2::new((x - ex) as f32, (y - ey) as f32),
        flipped,
        side: if flipped { side.opposite() } else { side },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::Side;

    #[test]
    fn placed_as_asked() {
        let p = placed(
            [100, 200, 30, 30],
            Placement::AboveCentered,
            (80, 40),
            (75, 160),
        );
        assert_eq!(p, Placed::asked(Placement::AboveCentered));
        assert_eq!(p.side, Side::Above);
    }

    #[test]
    fn slid_along_the_edge() {
        // Asked to be over the middle of an icon near the right edge, it
        // was slid 25 to the left.
        let p = placed(
            [100, 200, 30, 30],
            Placement::AboveCentered,
            (80, 40),
            (50, 160),
        );
        assert_eq!(p.moved, Vec2::new(-25.0, 0.0));
        assert!(!p.flipped);
    }

    #[test]
    fn flipped_and_slid() {
        let p = placed(
            [100, 10, 30, 30],
            Placement::AboveCentered,
            (80, 40),
            (70, 40),
        );
        assert!(p.flipped);
        assert_eq!(p.side, Side::Below);
        assert_eq!(p.moved, Vec2::new(-5.0, 0.0));
        let p = placed([300, 50, 120, 22], Placement::Right, (100, 60), (200, 50));
        assert!(p.flipped);
        assert_eq!(p.side, Side::Left);
        assert_eq!(p.moved, Vec2::new(0.0, 0.0));
    }

    #[test]
    fn beside_the_middle() {
        // Beside the middle of an icon of a dock along the left edge.
        let icon = [4, 300, 36, 36];
        let p = placed(icon, Placement::RightCentered, (80, 40), (40, 298));
        assert_eq!(p, Placed::asked(Placement::RightCentered));
        // Slid down off the top of the screen, as it would not fit there.
        let p = placed([4, 0, 36, 36], Placement::RightCentered, (80, 100), (40, 0));
        assert_eq!(p.moved, Vec2::new(0.0, 32.0));
        assert_eq!(p.side, Side::Right);
        // Along the right edge, there is no room to the right: on the left.
        let p = placed(
            [1560, 300, 36, 36],
            Placement::RightCentered,
            (80, 40),
            (1480, 298),
        );
        assert!(p.flipped);
        assert_eq!(p.side, Side::Left);
        assert_eq!(p.moved, Vec2::ZERO);
    }
}

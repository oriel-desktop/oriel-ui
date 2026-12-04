//! What other programs drag over the app's surfaces and drop on them, over
//! `wl_data_device`. A drag that comes over a surface goes to its `Ui` as
//! the types it is offered as, with a `Source` made of its offer
//! (`Event::DropEnter`); each place it moves to goes there too, and what
//! the surface answers it would take there is told to the compositor
//! (`accept`, `set_actions`), so that the pointer shows whether it can be
//! dropped and as what. Dropped, it is what the program reads, as it
//! likes, from pipes as a paste is (`clipboard.rs`): the reads it asks for
//! wait in `READS` until the loop next dispatches, and the offer is
//! finished and destroyed when the program is done with it.
//!
//! The other way, what the user drags out of a surface (`start_drag`) is a
//! `wl_data_source` of the `Give`'s types, which the compositor carries
//! from the press that began it. Whatever asks for a type is written it by
//! a thread of its own, as a copy is, and the `Give` is told how it ended:
//! taken and read (`dnd_finished`, with the action settled by then), or
//! not (`cancelled`). A drag that comes back over the app's own surfaces
//! comes as any other program's does, but for the values it carries
//! (`Content::value`), which its offer is given at once when it has the
//! process's own type (`Mime::here`) while something is being given.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use protocols::wayland::client::wl_data_device_manager::DndAction;
use protocols::wayland::client::wl_data_offer::WlDataOffer;
use protocols::wayland::client::wl_data_source::{self, WlDataSource};
use protocols::wayland::client::wl_surface::WlSurface;

use super::clipboard::{OfferData, send};
use super::{Event, State, WindowId};
use crate::dnd::{Action, Actions, Done, DragEnd, Give, Mime, Offer, Source, Take};
use crate::ui::DragOut;

thread_local! {
    /// Reads the program asked of offers, what was dropped or what is on
    /// the clipboard, for the loop to start.
    static READS: RefCell<Vec<(WlDataOffer, Mime, Done)>> = const { RefCell::new(Vec::new()) };
}

/// Has the loop read `offer` as `mime` the next time it dispatches.
pub(super) fn queue_offer_read(offer: WlDataOffer, mime: Mime, done: Done) {
    READS.with(|r| r.borrow_mut().push((offer, mime, done)));
}

/// A `wl_data_offer` of a drag, as the `Ui` reads it. It is destroyed when
/// the last of it goes, and finished first if the program says so.
struct DragOffer {
    offer: WlDataOffer,
    /// What it says of itself, as it says it.
    data: Rc<OfferData>,
    ended: Cell<bool>,
}

impl Source for DragOffer {
    fn read(&self, mime: &Mime, done: Done) {
        queue_offer_read(self.offer.clone(), mime.clone(), done);
    }

    fn actions(&self) -> Actions {
        if self.offer.version() < 3 {
            return Actions::COPY;
        }
        from_dnd(self.data.source_actions())
    }

    fn action(&self) -> Action {
        if self.offer.version() < 3 {
            return Action::Copy;
        }
        match from_dnd(self.data.action()) {
            a if a.has(Action::Move) => Action::Move,
            a if a.has(Action::Ask) => Action::Ask,
            _ => Action::Copy,
        }
    }

    fn finish(&self, chosen: Option<Action>) {
        if self.offer.version() >= 3 {
            // Finished only as the compositor settled, or as the user
            // chose where it asked them; otherwise it is given up.
            match (self.action(), chosen) {
                (Action::Ask, Some(c)) => {
                    let c = to_dnd(c.into());
                    self.offer.set_actions(c, c);
                    self.offer.finish();
                }
                (Action::Ask, None) => {}
                _ => self.offer.finish(),
            }
        }
        self.end();
    }
}

impl DragOffer {
    fn end(&self) {
        if !self.ended.replace(true) {
            self.offer.destroy();
        }
    }
}

impl Drop for DragOffer {
    fn drop(&mut self) {
        self.end();
    }
}

/// A drag over one of the app's surfaces.
pub(super) struct Drag {
    source: Rc<DragOffer>,
    /// The serial of its entering, which accepting it takes.
    serial: u32,
    window: WindowId,
    /// What the surface last said it would take where the drag is.
    taken: Option<Take>,
}

/// What the user drags out of the app: the source the compositor carries,
/// and what it is of.
pub(super) struct Giving {
    source: WlDataSource,
    give: Give,
    /// The surface that shows it, while that is wanted.
    icon: Option<WindowId>,
    /// Whether the mouse drags it, not a finger.
    mouse: bool,
    /// What the compositor last said would become of it.
    action: DndAction,
    /// It was let go of over something that took it, which may still be
    /// reading it.
    dropped: bool,
}

impl State {
    /// Offers `out` as a drag from surface `window`, begun by the press of
    /// the mouse or of the finger it names. Where it cannot be (no such
    /// press or surface, a compositor too old to say how a drag ends), it
    /// is dropped, which tells it that it was given up. `icon` is the
    /// surface that shows it, closed (`Event::Close`) when it is let go of
    /// or given up.
    pub(super) fn start_drag(&mut self, window: WindowId, out: DragOut, icon: Option<WindowId>) {
        // One that never ended is given up.
        self.end_giving(DragEnd::Cancelled);
        let DragOut { give, finger } = out;
        let seat = &self.seat;
        let serial = match finger {
            Some(id) => seat.touches.iter().find(|t| t.0 == id).map(|t| t.3),
            None => Some(seat.press_serial),
        };
        let origin = self.windows.iter().find(|(id, _)| *id == window);
        let (Some(manager), Some(device), Some(serial), Some((_, origin))) = (
            self.data_manager.as_ref().filter(|m| m.version() >= 3),
            &self.clipboard.device,
            serial,
            origin,
        ) else {
            self.events.extend(icon.map(|i| (i, Event::Close)));
            return;
        };
        let shown = icon.and_then(|i| self.windows.iter().find(|(id, _)| *id == i));
        let source = manager.create_data_source();
        for t in give.content.types() {
            source.offer(&t.to_string());
        }
        source.set_actions(to_dnd(give.allowed()));
        let shown = shown.map(|(_, w)| &w.surface);
        device.start_drag(Some(&source), &origin.surface, shown, serial);
        self.clipboard.giving = Some(Giving {
            source,
            give,
            icon,
            mouse: finger.is_none(),
            action: DndAction::NONE,
            dropped: false,
        });
    }

    /// A button of the mouse was pressed here: while the mouse drags
    /// something out, none is, so the compositor never began the drag (it
    /// says nothing when the press it was to begin from is not one it
    /// knows), and it is given up.
    pub(super) fn drag_never_began(&mut self) {
        if matches!(&self.clipboard.giving, Some(g) if g.mouse && !g.dropped) {
            self.end_giving(DragEnd::Cancelled);
        }
    }

    pub(super) fn drag_enter(
        &mut self,
        serial: u32,
        surface: &WlSurface,
        (x, y): (f64, f64),
        offer: Option<WlDataOffer>,
    ) {
        self.drag_leave();
        let (Some(offer), Some(window)) = (offer, self.window_of(surface)) else {
            return;
        };
        let data = self.offer_data(&offer);
        let types = data.types();
        // Nothing is taken until the surface says so.
        offer.accept(serial, None);
        if offer.version() >= 3 {
            offer.set_actions(DndAction::NONE, DndAction::NONE);
        }
        let source = Rc::new(DragOffer {
            offer,
            data,
            ended: Cell::new(false),
        });
        let types: Vec<Mime> = types.into_iter().map(Mime::new).collect();
        let mut offer = Offer::new(types, source.clone());
        // Offered as this process's own type while it gives something:
        // what it gives, come back, whose values are taken as they are.
        if let Some(g) = &self.clipboard.giving
            && offer.has(&Mime::here())
        {
            offer = offer.here(g.give.content.values());
        }
        let event = Event::DropEnter {
            x: x as f32,
            y: y as f32,
            offer,
        };
        self.events.push((window, event));
        self.clipboard.drag = Some(Drag {
            source,
            serial,
            window,
            taken: None,
        });
    }

    pub(super) fn drag_motion(&mut self, (x, y): (f64, f64)) {
        if let Some(d) = &self.clipboard.drag {
            let event = Event::DropMove {
                x: x as f32,
                y: y as f32,
            };
            self.events.push((d.window, event));
        }
    }

    /// The drag left: the offer goes once the surface lets go of it too.
    pub(super) fn drag_leave(&mut self) {
        if let Some(d) = self.clipboard.drag.take() {
            self.events.push((d.window, Event::DropLeave));
        }
    }

    /// Let go over the surface: if it took it, it is the program's now.
    pub(super) fn drag_drop(&mut self) {
        if let Some(d) = self.clipboard.drag.take() {
            self.events.push((d.window, Event::DropRelease));
        }
    }

    /// What surface `window` would take where the drag over it is now.
    pub(super) fn accept_drop(&mut self, window: WindowId, take: Option<Take>) {
        let Some(d) = self.clipboard.drag.as_mut().filter(|d| d.window == window) else {
            return;
        };
        if d.taken == take {
            return;
        }
        let offer = &d.source.offer;
        offer.accept(d.serial, take.as_ref().map(|t| t.mime.as_str()));
        if offer.version() >= 3 {
            // The preferred one has to be one of them, or none.
            let (actions, preferred) = match &take {
                Some(t) => (to_dnd(t.actions), to_dnd(t.preferred.into())),
                None => (DndAction::NONE, DndAction::NONE),
            };
            offer.set_actions(actions, DndAction(preferred.raw() & actions.raw()));
        }
        d.taken = take;
    }

    /// Starts the reads the program asked for since the last time, and
    /// stops those nothing waits for any more: a program that never writes
    /// would keep their pipes open.
    pub(super) fn start_reads(&mut self) {
        self.clipboard.reads.retain(|r| r.done.wanted());
        for (offer, mime, done) in READS.with(|r| std::mem::take(&mut *r.borrow_mut())) {
            if done.wanted() {
                self.read_offer(&offer, mime.as_str(), done);
            }
        }
    }
}

impl State {
    /// An event of the source of what the user drags out of the app.
    pub(super) fn giving_event(&mut self, source: &WlDataSource, event: wl_data_source::Event) {
        let state = self;
        let Some(g) = state
            .clipboard
            .giving
            .as_mut()
            .filter(|g| g.source == *source)
        else {
            return;
        };
        match event {
            wl_data_source::Event::Send { mime_type, fd } => send(&g.give.content, mime_type, fd),
            wl_data_source::Event::Action { dnd_action } => g.action = dnd_action,
            // Let go of: its picture is not shown any more.
            wl_data_source::Event::DndDropPerformed => {
                g.dropped = true;
                let icon = g.icon.take();
                state.events.extend(icon.map(|i| (i, Event::Close)));
            }
            wl_data_source::Event::DndFinished => {
                let action = if g.action.contains(DndAction::MOVE) {
                    Action::Move
                } else {
                    Action::Copy
                };
                state.end_giving(DragEnd::Dropped(action));
            }
            wl_data_source::Event::Cancelled => state.end_giving(DragEnd::Cancelled),
            _ => {}
        }
    }
}

impl State {
    fn end_giving(&mut self, end: DragEnd) {
        if let Some(mut g) = self.clipboard.giving.take() {
            g.source.destroy();
            self.events.extend(g.icon.map(|i| (i, Event::Close)));
            g.give.end(end);
        }
    }
}

fn from_dnd(a: DndAction) -> Actions {
    [
        (DndAction::COPY, Actions::COPY),
        (DndAction::MOVE, Actions::MOVE),
        (DndAction::ASK, Actions::ASK),
    ]
    .into_iter()
    .filter(|(d, _)| a.contains(*d))
    .fold(Actions::NONE, |all, (_, x)| all | x)
}

fn to_dnd(a: Actions) -> DndAction {
    [
        (DndAction::COPY, Action::Copy),
        (DndAction::MOVE, Action::Move),
        (DndAction::ASK, Action::Ask),
    ]
    .into_iter()
    .filter(|(_, x)| a.has(*x))
    .fold(DndAction::NONE, |all, (d, _)| all | d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_go_both_ways() {
        let a = Actions::COPY | Actions::ASK;
        assert_eq!(from_dnd(to_dnd(a)), a);
        assert_eq!(to_dnd(Actions::NONE), DndAction::NONE);
    }
}

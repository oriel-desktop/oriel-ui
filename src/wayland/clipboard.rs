//! The clipboard, over `wl_data_device`: what the app puts on it is offered
//! as the types it gives, and what another program put there is read from a
//! pipe without blocking, its read end waited on beside the compositor's
//! socket. What the app itself put there is read straight from memory
//! (`clipboard.rs` of the library). What is dropped on the app (`dnd.rs`)
//! is read the same way.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::os::fd::{AsFd, OwnedFd};
use std::rc::Rc;

use protocols::wayland::client::{
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::DndAction,
    wl_data_offer::{self, WlDataOffer},
    wl_data_source::{self, WlDataSource},
};

use super::State;
use super::dnd::{Drag, Giving, queue_offer_read};
use crate::clipboard;
use crate::dnd::{Content, Done, Mime, Offer, Source};

/// The types an offer says it has, as they come in, and, for a drag, what
/// the program it comes from allows and what the compositor chose.
#[derive(Default)]
pub struct OfferData {
    types: RefCell<Vec<String>>,
    source_actions: Cell<DndAction>,
    action: Cell<DndAction>,
}

impl OfferData {
    pub(super) fn types(&self) -> Vec<String> {
        self.types.borrow().clone()
    }

    pub(super) fn source_actions(&self) -> DndAction {
        self.source_actions.get()
    }

    pub(super) fn action(&self) -> DndAction {
        self.action.get()
    }
}

/// What another program is writing to us, while something waits for it.
pub(super) struct Reading {
    pub fd: OwnedFd,
    data: Vec<u8>,
    pub done: Done,
}

/// The offer of what another program put on the clipboard, destroyed once
/// it is not there any more and nothing reads it or keeps it.
pub(super) struct SelectionOffer {
    pub offer: WlDataOffer,
}

impl Source for SelectionOffer {
    fn read(&self, mime: &Mime, done: Done) {
        queue_offer_read(self.offer.clone(), mime.clone(), done);
    }
}

impl Drop for SelectionOffer {
    fn drop(&mut self) {
        self.offer.destroy();
    }
}

#[derive(Default)]
pub(super) struct Clipboard {
    pub device: Option<WlDataDevice>,
    /// What is on the clipboard now, if another program put it there.
    selection: Option<Rc<SelectionOffer>>,
    /// What each offer the compositor made says of itself, while it lives.
    offers: Vec<(WlDataOffer, Rc<OfferData>)>,
    /// What the app put on the clipboard, while it is still there.
    source: Option<(WlDataSource, Rc<Content>)>,
    /// What is being read from other programs, each from a pipe of its own.
    pub reads: Vec<Reading>,
    /// What another program drags over one of the app's surfaces.
    pub(super) drag: Option<Drag>,
    /// What the user drags out of the app.
    pub(super) giving: Option<Giving>,
    /// Write ends of pipes handed to the compositor, to close once the
    /// request carrying them is sent (so that the reader sees the end).
    pub sent_fds: Vec<OwnedFd>,
}

impl State {
    pub(super) fn set_clipboard(&mut self, content: Rc<Content>) {
        let (Some(manager), Some(device)) = (&self.data_manager, &self.clipboard.device) else {
            return;
        };
        let source = manager.create_data_source();
        for t in content.types() {
            source.offer(t.as_str());
        }
        device.set_selection(Some(&source), self.seat.input_serial);
        if let Some((old, _)) = self.clipboard.source.replace((source, content)) {
            old.destroy();
        }
    }

    /// Says what is on the clipboard now.
    fn show_clipboard(&self) {
        let offer = match (&self.clipboard.source, &self.clipboard.selection) {
            (Some((_, content)), _) => Some(clipboard::offer_of(content)),
            (None, Some(sel)) => {
                let types = self.offer_data(&sel.offer).types();
                let types = types.into_iter().map(Mime::new).collect();
                Some(Offer::new(types, sel.clone()))
            }
            (None, None) => None,
        };
        clipboard::show(offer);
    }

    /// Asks `offer` for what it has as `ty`, to be read from a pipe.
    pub(super) fn read_offer(&mut self, offer: &WlDataOffer, ty: &str, done: Done) {
        let pipe = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).ok();
        // Only the read end must not block; the other is the sender's.
        let Some((read, write)) =
            pipe.filter(|(r, _)| rustix::fs::fcntl_setfl(r, rustix::fs::OFlags::NONBLOCK).is_ok())
        else {
            return done.give(None);
        };
        offer.receive(ty, write.as_fd());
        self.clipboard.sent_fds.push(write);
        self.clipboard.reads.push(Reading {
            fd: read,
            data: Vec::new(),
            done,
        });
    }

    /// Reads what has come from other programs; what has all come goes
    /// to what waits for it.
    pub(super) fn read_pipes(&mut self) {
        let mut buf = [0u8; 16 * 1024];
        let mut i = 0;
        while i < self.clipboard.reads.len() {
            let r = &mut self.clipboard.reads[i];
            let done = loop {
                match rustix::io::read(&r.fd, &mut buf) {
                    Ok(0) => break Some(true),
                    Ok(n) => r.data.extend_from_slice(&buf[..n]),
                    Err(rustix::io::Errno::INTR) => {}
                    Err(rustix::io::Errno::AGAIN) => break None,
                    Err(e) => {
                        log::warn!("cannot read what another program sends: {e}");
                        break Some(false);
                    }
                }
            };
            let Some(whole) = done else {
                i += 1;
                continue;
            };
            let r = self.clipboard.reads.remove(i);
            r.done.give(whole.then_some(r.data));
        }
    }
}

impl State {
    /// What `offer` has said of itself.
    pub(super) fn offer_data(&self, offer: &WlDataOffer) -> Rc<OfferData> {
        let found = self.clipboard.offers.iter().find(|(o, _)| o == offer);
        found.map(|(_, d)| d.clone()).unwrap_or_default()
    }

    pub(super) fn data_device(&mut self, event: wl_data_device::Event) {
        match event {
            wl_data_device::Event::DataOffer { id } => {
                // Those destroyed since are forgotten.
                self.clipboard.offers.retain(|(o, _)| o.is_alive());
                self.clipboard.offers.push((id, Rc::default()));
            }
            wl_data_device::Event::Selection { id } => {
                self.clipboard.selection = id.map(|offer| Rc::new(SelectionOffer { offer }));
                self.show_clipboard();
            }
            wl_data_device::Event::Enter {
                serial,
                surface,
                x,
                y,
                id,
            } => self.drag_enter(serial, &surface, (x.to_f64(), y.to_f64()), id),
            wl_data_device::Event::Motion { x, y, .. } => {
                self.drag_motion((x.to_f64(), y.to_f64()))
            }
            wl_data_device::Event::Leave => self.drag_leave(),
            wl_data_device::Event::Drop => self.drag_drop(),
        }
    }

    pub(super) fn data_offer(&mut self, offer: &WlDataOffer, event: wl_data_offer::Event) {
        let Some((_, data)) = self.clipboard.offers.iter().find(|(o, _)| o == offer) else {
            return;
        };
        match event {
            wl_data_offer::Event::Offer { mime_type } => {
                data.types.borrow_mut().push(mime_type);
                if self
                    .clipboard
                    .selection
                    .as_ref()
                    .is_some_and(|s| s.offer == *offer)
                {
                    self.show_clipboard();
                }
            }
            wl_data_offer::Event::SourceActions { source_actions } => {
                data.source_actions.set(source_actions)
            }
            wl_data_offer::Event::Action { dnd_action } => data.action.set(dnd_action),
        }
    }

    /// An event of a source of the app's: what it copied, or what the user
    /// drags out of it (`dnd.rs`).
    pub(super) fn data_source(&mut self, source: &WlDataSource, event: wl_data_source::Event) {
        let copied = self.clipboard.source.as_ref().filter(|(s, _)| s == source);
        let Some((_, content)) = copied else {
            return self.giving_event(source, event);
        };
        match event {
            wl_data_source::Event::Send { mime_type, fd } => send(content, mime_type, fd),
            wl_data_source::Event::Cancelled => {
                source.destroy();
                self.clipboard.source = None;
                self.show_clipboard();
            }
            _ => {}
        }
    }
}

/// Writes `content` as `mime` to the program that asked for it, what was
/// copied or is dragged. A short thread writes it: what reads may take its
/// time, or be this very thread, which must not wait on it.
pub(super) fn send(content: &Content, mime: String, fd: OwnedFd) {
    if let Some(data) = content.data(&Mime::new(mime)) {
        std::thread::spawn(move || {
            let _ = std::fs::File::from(fd).write_all(&data);
        });
    }
}

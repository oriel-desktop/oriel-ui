//! The clipboard, as the program sees it: what is on it (`clipboard`), an
//! `Offer` as what is dropped is, and what the program puts there
//! (`set_clipboard`), a `Content` as what is dragged out has.
//!
//! What is here is the thread's: what is on the clipboard now, and what the
//! program put there that has not yet gone on to whoever keeps the real
//! one (`wayland/clipboard.rs`, or a `Session`, whose clipboard is its
//! own). They take it (`take_given`) and say what is there (`show`). What
//! an input copies goes the same way, and what it pastes is read as the
//! program would read it.

use std::cell::RefCell;
use std::rc::Rc;

use crate::dnd::{Content, Done, Mime, Offer, Source};

#[derive(Default)]
struct Board {
    /// What is on it.
    now: Option<Offer>,
    /// What the program put there and nothing has taken yet.
    given: Option<Rc<Content>>,
}

thread_local! {
    static BOARD: RefCell<Board> = RefCell::default();
}

/// What was there goes only once the board is let go of: the values it
/// carried may be dropped with it, by the program's own code, which may
/// ask for the clipboard.
fn put(board: Board) {
    drop(BOARD.with(|b| b.replace(board)));
}

/// Puts something on the clipboard, text or a `Content` of any types, whose
/// values (`Content::value`) are there for what pastes it in this process.
pub fn set_clipboard(content: impl Into<Content>) {
    let content = Rc::new(content.into());
    put(Board {
        now: Some(offer_of(&content)),
        given: Some(content),
    });
}

/// What is on the clipboard, if anything is.
pub fn clipboard() -> Option<Offer> {
    BOARD.with(|b| b.borrow().now.clone())
}

/// Puts on it what an input or a selected text copied for a key, unless
/// the program put something of its own there for the same key: that says
/// more than the text does.
pub(crate) fn copied(content: Content) {
    if BOARD.with(|b| b.borrow().given.is_none()) {
        set_clipboard(content);
    }
}

/// What the program put there since the last time, to be put on the real
/// clipboard.
pub(crate) fn take_given() -> Option<Rc<Content>> {
    BOARD.with(|b| b.borrow_mut().given.take())
}

/// This is on the clipboard now, in place of whatever the program put there.
pub(crate) fn show(now: Option<Offer>) {
    put(Board { now, given: None });
}

/// What the program put there, as it is read back.
pub(crate) fn offer_of(content: &Rc<Content>) -> Offer {
    Offer::new(content.types(), Rc::new(Own(content.clone()))).here(content.values())
}

/// What this process put there is read from memory: through a pipe it
/// would have to be written by the very thread waiting for it.
struct Own(Rc<Content>);

impl Source for Own {
    fn read(&self, mime: &Mime, done: Done) {
        done.give(self.0.data(mime).map(|d| d.to_vec()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_program_put_there_goes_before_what_an_input_copied() {
        copied("typed".into());
        assert_eq!(take_given().unwrap().as_text().as_deref(), Some("typed"));
        set_clipboard(Content::new().bytes(Mime::HTML, b"<b>rich</b>".as_slice()));
        copied("typed".into());
        assert!(clipboard().unwrap().has(&Mime::HTML));
        assert_eq!(take_given().unwrap().types(), [Mime::HTML]);
        // Taken, it is still what is there.
        assert!(clipboard().unwrap().has(&Mime::HTML));
        show(None);
        assert!(clipboard().is_none());
    }

    #[test]
    fn what_goes_with_what_was_there_may_ask_what_is() {
        struct Asks(Rc<RefCell<Option<bool>>>);
        impl Drop for Asks {
            fn drop(&mut self) {
                *self.0.borrow_mut() = Some(clipboard().is_some());
            }
        }
        let seen = Rc::new(RefCell::new(None));
        set_clipboard(Content::new().value(Asks(seen.clone())));
        drop(take_given());
        assert_eq!(*seen.borrow(), None, "it is still there");
        show(None);
        assert_eq!(*seen.borrow(), Some(false));
    }
}

//! What input is said in, wherever it comes from: the compositor's
//! seat, or a `Session` acting with no window. None of it is Wayland's
//! own, so that what lays out, paints and dispatches needs nothing of it.

use crate::edit::{Preedit, floor_boundary};
use crate::geom::Rect;

/// How far one notch of a mouse's wheel scrolls, in logical pixels: three
/// times the 15 the compositor tells one as (libinput's way of counting),
/// which is too little a way for one turn of it.
pub(crate) const NOTCH: f32 = 45.0;

/// The pointer's look over an element (`El::cursor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    Default,
    /// A hand: something to click.
    Pointer,
    Text,
    /// Something that moves the window (or what is under it) about.
    Move,
    Grab,
    Grabbing,
    NotAllowed,
    /// For dragging an edge or corner, named by where it is.
    ResizeN,
    ResizeS,
    ResizeE,
    ResizeW,
    ResizeNe,
    ResizeNw,
    ResizeSe,
    ResizeSw,
    /// For dragging what divides two panes.
    ColResize,
    RowResize,
}

/// An edge or corner of a window, for the user to drag to resize it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub logo: bool,
}

/// Where a touch or a gesture is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Begin,
    Update,
    End,
    Cancel,
}

/// What an element's [`TextClient`] reports to the input method while focused.
#[derive(Debug, Clone, PartialEq)]
pub struct ImeContext {
    /// Which of the element's texts is written into, for one that has
    /// several (paragraphs, the cells of a table). When it is another, what
    /// was being composed in the one before ends, and the input method
    /// begins anew.
    pub scope: u64,
    /// The text around the cursor; `None` where hidden (a password) or unknown.
    pub surrounding: Option<Surrounding>,
    /// Caret or preedit anchor rectangle in the element's content box (local logical pixels).
    pub cursor_rect: Rect,
    pub multiline: bool,
    /// A password: the input method is told so.
    pub password: bool,
}

impl ImeContext {
    pub const fn new(cursor_rect: Rect) -> Self {
        Self {
            scope: 0,
            surrounding: None,
            cursor_rect,
            multiline: false,
            password: false,
        }
    }

    pub const fn scope(mut self, scope: u64) -> Self {
        self.scope = scope;
        self
    }

    pub fn surrounding(mut self, surrounding: Surrounding) -> Self {
        self.surrounding = Some(surrounding);
        self
    }

    pub const fn multiline(mut self, multiline: bool) -> Self {
        self.multiline = multiline;
        self
    }

    pub const fn password(mut self, password: bool) -> Self {
        self.password = password;
        self
    }
}

/// Bridges a focusable element (such as a rich-text editor host) to system
/// input methods (Wayland `text-input-v3` and headless `Session::ime`).
///
/// Both methods are called outside internal tree borrows so reading or updating
/// reactive signals inside them is safe.
pub trait TextClient {
    /// Current IME context when focused, or `None` while suspended.
    fn context(&self) -> Option<ImeContext>;

    /// Does to the text `scope` what the input method did: the one
    /// `context` named when the input method was told of it, which may not
    /// be the one it names now. An edit with nothing in it
    /// (`edit.is_empty()`) ends what is being composed there, and is all
    /// that comes for a text that is not written into any more.
    fn apply(&self, scope: u64, edit: &ImeEdit);
}

/// The text around a cursor, and the cursor and the selection's other end
/// in it (bytes).
#[derive(Debug, Clone, PartialEq)]
pub struct Surrounding {
    pub text: String,
    pub cursor: i32,
    pub anchor: i32,
}

/// One stretch of writing with an input method: the element written into,
/// which of its texts (`ImeContext::scope`), whether that is told, and a
/// number that is another once something other than the input method ended
/// what it was composing there. What the input method says is for the
/// stretch it was said in, and it begins each with nothing composed. A
/// password hidden again is another stretch, as what was told of it can
/// only be taken back by beginning anew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImeStretch {
    pub element: crate::tree::NodeId,
    pub scope: u64,
    pub told: bool,
    pub number: u32,
}

/// What the input method should know of a window, while something in it
/// takes what it composes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ImeState {
    pub stretch: ImeStretch,
    pub context: ImeContext,
    /// Where the cursor is drawn, in logical pixels of the window.
    pub rect: [i32; 4],
}

/// What an input method did, all at once and in this order: what it was
/// composing goes, the text around the selection is deleted, what it
/// committed is put in place of the selection, and what it composes now
/// is shown at the cursor, the selection going if it is still there. With nothing in it, it composes nothing more.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImeEdit {
    /// How many bytes to delete before and after the selection.
    pub delete: (usize, usize),
    pub commit: Option<String>,
    pub preedit: Option<Preedit>,
}

impl ImeEdit {
    pub fn is_empty(&self) -> bool {
        self.delete == (0, 0) && self.commit.is_none() && self.preedit.is_none()
    }

    /// As text-input-v3 says it: what is composed with where its cursor
    /// begins and ends in it (negative for a cursor that does not show).
    pub fn new(
        preedit: Option<(String, i32, i32)>,
        commit: Option<String>,
        delete: (u32, u32),
    ) -> Self {
        Self {
            delete: (delete.0 as usize, delete.1 as usize),
            commit,
            preedit: preedit
                .filter(|(text, ..)| !text.is_empty())
                .map(|(text, begin, end)| {
                    let at = |i: i32| floor_boundary(&text, i as usize);
                    // Said either way round; half of it alone is a place.
                    let end = if end < 0 { begin } else { end };
                    let cursor = (begin >= 0).then(|| at(begin.min(end))..at(begin.max(end)));
                    Preedit { text, cursor }
                }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_in_what_is_composed() {
        let cursor = |begin, end| {
            let edit = ImeEdit::new(Some(("你好".into(), begin, end)), None, (0, 0));
            edit.preedit.expect("something is composed").cursor
        };
        assert_eq!(cursor(3, 3), Some(3..3));
        assert_eq!(cursor(0, 3), Some(0..3));
        assert_eq!(cursor(6, 3), Some(3..6), "either way round");
        assert_eq!(cursor(-1, -1), None);
        assert_eq!(cursor(3, -1), Some(3..3));
        // Kept to where characters begin, and to the text.
        assert_eq!(cursor(1, 5), Some(0..3));
        assert_eq!(cursor(3, 99), Some(3..6));
    }

    #[test]
    fn nothing_composed_is_an_empty_edit() {
        let edit = ImeEdit::new(Some((String::new(), 0, 0)), None, (0, 0));
        assert_eq!(edit, ImeEdit::default());
    }
}

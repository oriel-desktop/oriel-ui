//! Input methods, over text-input-v3. The app's side of editing is the
//! UI's; this only tells the compositor about what is written into (its
//! text around the cursor, and where the cursor is, so that the candidates
//! show beside it) and passes back what the input method composes and
//! commits.
//!
//! The text input is turned on for one stretch of writing (`ImeStretch`)
//! at a time, and off and on again for another, even in the same window,
//! which is how the input method learns to let go of what it composed in
//! the one before.

use protocols::text_input_v3::client::{
    self as text_input,
    zwp_text_input_v3::{self, ContentHint, ContentPurpose, ZwpTextInputV3},
};

use super::{Event, State, WindowId};

use crate::input::{ImeEdit, ImeState};

#[derive(Default)]
pub(super) struct Ime {
    pub text_input: Option<ZwpTextInputV3>,
    /// The window the text input entered: it only works there.
    entered: Option<WindowId>,
    /// What was last told, while it is on.
    told: Option<ImeState>,
    /// The input method edited the text since then.
    edited: bool,
    /// How many times what was said was committed, and how many of them
    /// when it was last turned on: what the input method did before it
    /// knew of that is not for what it was turned on for.
    commits: u32,
    on_since: u32,
    pending: Pending,
}

/// What comes before `done`.
#[derive(Default)]
struct Pending {
    preedit: Option<(String, i32, i32)>,
    commit: Option<String>,
    delete: (u32, u32),
}

/// Whether the text or the cursor in it changed, and not by the input
/// method, which is to be said with it.
fn changed_otherwise(told: Option<&ImeState>, now: &ImeState, edited: bool) -> bool {
    !edited && told.is_some_and(|t| t.context.surrounding != now.context.surrounding)
}

impl Ime {
    fn commit(&mut self, ti: &ZwpTextInputV3) {
        ti.commit();
        self.commits = self.commits.wrapping_add(1);
    }

    fn turn_off(&mut self, ti: &ZwpTextInputV3) {
        ti.disable();
        self.commit(ti);
        self.told = None;
    }

    fn tell(&mut self, ti: &ZwpTextInputV3, now: ImeState, edited: bool) {
        if self.told.as_ref().is_some_and(|t| t.stretch != now.stretch) {
            self.turn_off(ti);
        }
        let begins = self.told.is_none();
        if begins {
            ti.enable();
        }
        let c = &now.context;
        if let Some(s) = &c.surrounding {
            ti.set_surrounding_text(&s.text, s.cursor, s.anchor);
        }
        if changed_otherwise(self.told.as_ref(), &now, edited) {
            ti.set_text_change_cause(zwp_text_input_v3::ChangeCause::Other);
        }
        let (hint, purpose) = if c.password {
            let hint = ContentHint::SENSITIVE_DATA | ContentHint::HIDDEN_TEXT;
            (hint, ContentPurpose::Password)
        } else {
            let mut hint = ContentHint::COMPLETION | ContentHint::SPELLCHECK;
            if c.multiline {
                hint = hint | ContentHint::MULTILINE;
            }
            (hint, ContentPurpose::Normal)
        };
        ti.set_content_type(hint, purpose);
        let [x, y, w, h] = now.rect;
        ti.set_cursor_rectangle(x, y, w, h);
        self.commit(ti);
        if begins {
            self.on_since = self.commits;
        }
        self.told = Some(now);
    }

    /// Whether what the input method did, knowing of the first `serial`
    /// commits, was done since it was last turned on.
    fn is_since_on(&self, serial: u32) -> bool {
        serial.wrapping_sub(self.on_since) as i32 >= 0
    }
}

impl State {
    /// Turns the input method on or off for the entered window, and tells
    /// it what changed.
    pub(super) fn sync_ime(&mut self) {
        let Some(ti) = self.ime.text_input.clone() else {
            return;
        };
        let window = self.ime.entered.and_then(|id| self.window(id));
        let wanted = window.and_then(|w| w.ime.clone());
        let ime = &mut self.ime;
        let edited = std::mem::take(&mut ime.edited);
        match wanted {
            Some(now) if ime.told.as_ref() != Some(&now) => ime.tell(&ti, now, edited),
            None if ime.told.is_some() => ime.turn_off(&ti),
            _ => {}
        }
    }

    pub(super) fn text_input(&mut self, event: text_input::Event) {
        use zwp_text_input_v3::Event as E;
        let text_input::Event::ZwpTextInputV3(_, event) = event;
        match event {
            E::Enter { surface } => {
                self.ime.entered = self.window_of(&surface);
                self.ime.told = None;
            }
            E::Leave { .. } => {
                let ime = &mut self.ime;
                ime.entered = None;
                ime.told = None;
                // What the input method had not yet said was done is not for the next surface.
                ime.pending = Default::default();
            }
            E::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => self.ime.pending.preedit = text.map(|t| (t, cursor_begin, cursor_end)),
            E::CommitString { text } => self.ime.pending.commit = text,
            E::DeleteSurroundingText {
                before_length,
                after_length,
            } => self.ime.pending.delete = (before_length, after_length),
            E::Done { serial } => {
                let ime = &mut self.ime;
                let p = std::mem::take(&mut ime.pending);
                if let (Some(window), Some(told)) = (ime.entered, &ime.told)
                    && ime.is_since_on(serial)
                {
                    let edit = ImeEdit::new(p.preedit, p.commit, p.delete);
                    self.events.push((window, Event::Ime(told.stretch, edit)));
                    ime.edited = true;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{ImeContext, ImeStretch, Surrounding};
    use crate::tree::NodeId;

    fn state(text: &str) -> ImeState {
        ImeState {
            stretch: ImeStretch {
                element: NodeId::default(),
                scope: 0,
                told: true,
                number: 0,
            },
            context: ImeContext {
                scope: 0,
                surrounding: Some(Surrounding {
                    text: text.into(),
                    cursor: 0,
                    anchor: 0,
                }),
                cursor_rect: crate::geom::Rect::default(),
                multiline: false,
                password: false,
            },
            rect: [0; 4],
        }
    }

    #[test]
    fn only_what_changed_the_text_otherwise_is_told_as_that() {
        let was = state("a");
        let now = state("ab");
        assert!(changed_otherwise(Some(&was), &now, false));
        assert!(!changed_otherwise(Some(&was), &now, true));
        assert!(!changed_otherwise(None, &now, false), "told it anew");
        let mut moved = was.clone();
        moved.rect = [5; 4];
        assert!(!changed_otherwise(Some(&was), &moved, false));
    }

    #[test]
    fn what_was_done_before_it_was_turned_on_is_told_apart() {
        let mut ime = Ime {
            on_since: 5,
            ..Ime::default()
        };
        assert!(!ime.is_since_on(4));
        assert!(ime.is_since_on(5) && ime.is_since_on(6));
        // The count goes round.
        ime.on_since = 0;
        assert!(!ime.is_since_on(u32::MAX));
        ime.on_since = u32::MAX;
        assert!(ime.is_since_on(1));
    }
}

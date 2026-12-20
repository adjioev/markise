//! IME composition state of a session (ADR 0005 §4.4, ADR 0006 §6.3).
//!
//! The state machine is UI-free and shaper-independent: the UI feeds it the IME events of a
//! frame, the view shows [`Composition::look`] (the replaced selection hidden, the preedit at
//! the anchor) and a commit becomes one edit with undo boundaries before and after.
//!
//! Rules:
//! - **Start**: the first non-empty preedit. A non-empty selection becomes `replaced`; it is
//!   not deleted until the commit.
//! - **Clearing is not cancelling**: an empty preedit only removes the preedit from the display
//!   (`Ending`); the anchor and the replaced selection are kept. A preedit with text resumes.
//! - **Commit** in either phase replaces `replaced` (or inserts at the anchor).
//! - **Final cancel**: in `Ending`, a pointer press or a whole frame that delivered no IME event
//!   after the frame that cleared the preedit. A key or text event delivered to the app, focus
//!   loss, a document or mode switch cancel in either phase: egui-winit never delivers the keys
//!   the IME consumed, so a delivered key means the platform is no longer composing. Cancel restores the display; no edit, no undo step.
//! - Any edit of the document while composing (a reload, a menu command) drops the composition:
//!   its positions are not tracked through edits.

use std::ops::Range;

use markise_doc::{DocPos, Selection};

use super::EditorSession;

/// Whether the IME shows a preedit (`Composing`) or has just cleared it (`Ending`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImePhase {
    Composing,
    Ending,
}

/// An IME composition in progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Composition {
    /// Where the preedit is shown and the commit goes.
    pub anchor: DocPos,
    /// The selection the commit replaces (shown hidden until then).
    pub replaced: Option<Range<usize>>,
    /// The preedit text (empty in `Ending`).
    pub preedit: String,
    /// The IME's active range in the preedit, in bytes; the caret is at its end.
    pub cursor: Option<Range<usize>>,
    pub phase: ImePhase,
    /// The document revision the composition belongs to.
    rev: u64,
}

impl Composition {
    /// Byte offset of the caret in the preedit.
    pub fn caret(&self) -> usize {
        self.cursor
            .as_ref()
            .map_or(self.preedit.len(), |c| c.end.min(self.preedit.len()))
    }

    /// What the view shows (absolute source offsets).
    pub fn look(&self) -> markise_layout::CompositionLook {
        markise_layout::CompositionLook {
            anchor: self.anchor.offset,
            virtual_anchor: self.anchor.virt > 0,
            replaced: self.replaced.clone(),
            preedit: self.preedit.clone(),
        }
    }

    /// The selection a commit replaces.
    fn target(&self) -> Selection {
        match &self.replaced {
            Some(r) => Selection::range(r.start, r.end),
            None => Selection::caret_at(self.anchor),
        }
    }
}

/// A character range of `text` → the byte range (clamped to the text).
fn char_range_to_bytes(text: &str, r: Range<usize>) -> Range<usize> {
    let byte = |c: usize| text.char_indices().nth(c).map_or(text.len(), |(b, _)| b);
    let start = byte(r.start);
    start..byte(r.end).max(start)
}

impl EditorSession {
    /// The composition in progress (none once the document changed under it).
    pub fn composition(&self) -> Option<&Composition> {
        self.composition.as_ref().filter(|c| c.rev == self.rev.counter)
    }

    /// Whether the IME shows a preedit: keys and text are the IME's, not commands.
    pub fn is_composing(&self) -> bool {
        self.composition().is_some_and(|c| c.phase == ImePhase::Composing)
    }

    /// An IME preedit (`active_chars`: the IME's active range, in characters). Starts,
    /// updates, ends (`""`) or resumes the composition. Returns `true` when it changed.
    pub fn ime_preedit(&mut self, text: &str, active_chars: Option<Range<usize>>) -> bool {
        self.drop_stale_composition();
        let cursor = active_chars.map(|r| char_range_to_bytes(text, r));
        match (&mut self.composition, text.is_empty()) {
            (None, true) => false,
            (None, false) => {
                self.composition = Some(self.start_composition(text, cursor));
                true
            }
            (Some(c), true) => {
                let changed = c.phase != ImePhase::Ending || !c.preedit.is_empty();
                c.phase = ImePhase::Ending;
                c.preedit.clear();
                c.cursor = None;
                changed
            }
            (Some(c), false) => {
                let changed = c.phase != ImePhase::Composing || c.preedit != text || c.cursor != cursor;
                c.phase = ImePhase::Composing;
                c.preedit = text.to_string();
                c.cursor = cursor;
                changed
            }
        }
    }

    fn start_composition(&self, text: &str, cursor: Option<Range<usize>>) -> Composition {
        let sel = self.selection().primary();
        let replaced = (!sel.is_caret()).then(|| sel.range());
        Composition {
            anchor: sel.start(),
            replaced,
            preedit: text.to_string(),
            cursor,
            phase: ImePhase::Composing,
            rev: self.rev.counter,
        }
    }

    /// An IME commit: ends the composition and selects what the committed text replaces (the
    /// replaced selection, else the anchor). The caller inserts the text as one undo step.
    pub fn ime_commit(&mut self) {
        self.drop_stale_composition();
        if let Some(c) = self.composition.take() {
            self.set_selection(c.target());
        }
    }

    /// The end of a frame; `saw_ime`: the frame delivered an IME event. Cancels an `Ending`
    /// composition after a whole frame without IME events. Returns `true` when it cancelled.
    pub fn ime_end_frame(&mut self, saw_ime: bool) -> bool {
        self.drop_stale_composition();
        let ending = self.composition.as_ref().is_some_and(|c| c.phase == ImePhase::Ending);
        ending && !saw_ime && self.ime_cancel()
    }

    /// A pointer press: cancels an `Ending` composition (a press while the IME composes is the
    /// platform's to resolve). Returns `true` when it cancelled.
    pub fn ime_pointer_press(&mut self) -> bool {
        self.drop_stale_composition();
        match &self.composition {
            Some(c) if c.phase == ImePhase::Ending => self.ime_cancel(),
            _ => false,
        }
    }

    /// A key or text event delivered to the app: the platform IME did not take it, so no
    /// composition is in progress any more (the platform may end one without an empty preedit,
    /// e.g. on an input-source switch). Cancels in either phase; returns `true` when it did.
    pub fn ime_key_input(&mut self) -> bool {
        self.ime_cancel()
    }

    /// Cancels the composition (focus loss, document or mode switch, final cancel): the
    /// replaced selection is shown again; no edit. Returns `true` when there was one.
    pub fn ime_cancel(&mut self) -> bool {
        self.composition.take().is_some()
    }

    fn drop_stale_composition(&mut self) {
        if self.composition.as_ref().is_some_and(|c| c.rev != self.rev.counter) {
            self.composition = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_char_range_becomes_bytes() {
        assert_eq!(char_range_to_bytes("かな", 1..2), 3..6);
        assert_eq!(char_range_to_bytes("かな", 0..9), 0..6);
        assert_eq!(char_range_to_bytes("", 0..0), 0..0);
    }
}

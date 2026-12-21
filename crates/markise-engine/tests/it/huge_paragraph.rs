//! Issue #302: in a paragraph far larger than a layout segment, a keystroke does work
//! proportional to the edit. Counted, not timed (`markise_md::work`): the menus' enablement of
//! every command, typing, Backspace, Enter and the styled-scope commands parse only the
//! segments around the caret (ADR 0002), build no per-line edits for the whole paragraph and
//! copy its lines into a leaf view at most once per state.

use std::sync::Arc;

use markise_doc::segment::SEG_BYTES;
use markise_doc::{DocumentFormat, Selection};
use markise_engine::editor::command::Registry;
use markise_engine::editor::{EditorSession, HistoryLimits, ManualClock};
use markise_md::MarkdownFormat;
use markise_md::work::{Work, work};

/// Lines of the paragraph: about 1.3 MB, eighty times a segment.
const LINES: usize = 20_000;

/// One paragraph of `LINES` soft-broken lines, a strong span in the middle line.
fn paragraph() -> String {
    let mut s = String::new();
    for i in 0..LINES {
        if i == LINES / 2 {
            s.push_str("before **strong words here** after\n");
        } else {
            s.push_str("the quick brown fox jumps over the lazy dog and keeps running\n");
        }
    }
    s
}

fn session(text: &str) -> EditorSession {
    let format: Arc<dyn DocumentFormat> = Arc::new(MarkdownFormat::default());
    EditorSession::with(format, text, HistoryLimits::default(), Box::new(ManualClock::default()))
}

/// The caret inside "strong" of the middle line.
fn caret_in_strong(text: &str) -> usize {
    text.find("strong words").expect("the middle line") + 3
}

/// Asks the enablement and check state of every command, as the menus do after a keystroke.
fn ask_menus(reg: &Registry, s: &EditorSession) {
    for d in reg.describe() {
        let _ = reg.enabled(s, d.id);
        let _ = reg.checked(s, d.id);
    }
}

/// `w` stays far below whole-paragraph work: a few segments of inline parsing, a few edits,
/// at most two copies of the paragraph's lines (the caret's leaf view, shared by the planners).
fn assert_bounded(what: &str, w: Work) {
    assert!(w.inline_bytes <= 16 * SEG_BYTES as u64, "{what}: {w:?}");
    assert!(w.edit_items <= 64, "{what}: {w:?}");
    assert!(w.leaf_lines <= 2 * LINES as u64, "{what}: {w:?}");
}

#[test]
fn menu_enablement_in_a_huge_paragraph_is_bounded() {
    let text = paragraph();
    let mut s = session(&text);
    let reg = Registry::for_format(&MarkdownFormat::default());
    s.set_selection(Selection::caret(caret_in_strong(&text)));
    let before = work();
    ask_menus(&reg, &s);
    assert_bounded("enablement", work().since(before));
    // the probe still answers like the planners: toggles and scope commands apply, a move
    // has no neighbour to swap with
    assert!(reg.enabled(&s, "edit.moveBlockDown").is_err());
    for id in ["block.bulletList", "block.quote", "select.scope", "delete.scope"] {
        assert!(reg.enabled(&s, id).is_ok(), "{id}");
    }
}

#[test]
fn keystrokes_in_a_huge_paragraph_are_bounded() {
    let text = paragraph();
    let mut s = session(&text);
    let reg = Registry::for_format(&MarkdownFormat::default());
    s.set_selection(Selection::caret(caret_in_strong(&text)));
    let before = work();
    s.insert_text("x").unwrap();
    ask_menus(&reg, &s);
    assert_bounded("a letter", work().since(before));
    let before = work();
    s.delete_backward().unwrap();
    ask_menus(&reg, &s);
    assert_bounded("Backspace", work().since(before));
    let before = work();
    s.newline().unwrap();
    ask_menus(&reg, &s);
    assert_bounded("Enter", work().since(before));
    let at = s.text().find("before **").unwrap();
    let split = "before **str**\n\n**ong words here** after";
    assert!(s.text()[at..].starts_with(split), "{:?}", &s.text()[at..at + 60]);
}

#[test]
fn styled_scope_in_a_huge_paragraph_finds_the_span_at_the_caret() {
    let text = paragraph();
    let mut s = session(&text);
    let reg = Registry::for_format(&MarkdownFormat::default());
    let at = caret_in_strong(&text);
    s.set_selection(Selection::caret(at));
    let before = work();
    reg.execute(&mut s, "select.scope", &markise_doc::Params::new())
        .unwrap();
    assert_bounded("Select Styled Scope", work().since(before));
    let r = s.selection().primary().range();
    assert_eq!(&s.text()[r], "strong words here");
}

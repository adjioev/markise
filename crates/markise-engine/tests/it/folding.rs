//! Folding from the editor (issue #291, review of #298): a fold never changes the text and leaves
//! nothing that acts on the text out of sight.

use std::sync::Arc;

use markise_doc::{DocumentFormat, Selection};
use markise_engine::editor::{EditorSession, EditorView, HistoryLimits, ManualClock};
use markise_layout::{DocModel, View};
use markise_md::MarkdownFormat;
use markise_theme::Theme;

const DOC: &str = "## Sec\n\nbody text\n\n## Next\n\nmore\n";

fn editor(text: &str) -> EditorView {
    let format: Arc<dyn DocumentFormat> = Arc::new(MarkdownFormat::default());
    let clock = ManualClock::default();
    let session = EditorSession::with(format, text, HistoryLimits::default(), Box::new(clock));
    let model = DocModel::build(session.doc(), None);
    let view = View::new(session.doc_arc().clone(), model, Theme::light(), 600.0, 1.0);
    EditorView::new(session, view, None)
}

fn at(needle: &str) -> usize {
    DOC.find(needle).unwrap()
}

/// A literal hint in the folded section stays a hint: folding materialises nothing.
#[test]
fn folding_around_a_literal_hint_changes_no_bytes() {
    let mut ed = editor(DOC);
    ed.set_selection(Selection::caret(at("body")));
    for c in ["-", " "] {
        ed.session.insert_text(c).unwrap();
    }
    ed.session.undo();
    ed.sync();
    assert!(!ed.session.hints().is_empty(), "a hint is live");
    let text = ed.session.text().to_string();
    let undo = ed.session.history().undo_len();
    assert!(ed.fold_at_caret());
    assert_eq!(ed.session.text(), text);
    assert_eq!(ed.session.history().undo_len(), undo);
    assert!(!ed.session.hints().is_empty());
    let caret = ed.session.selection().primary().focus.offset;
    assert_eq!(caret, "## Sec".len(), "the caret went to the heading's end");
}

/// A selection with one end in the fold collapses where it shows: nothing hidden is selected.
#[test]
fn a_selection_reaching_into_a_fold_collapses() {
    let mut ed = editor(DOC);
    ed.set_selection(Selection::range(at("text"), at("more")));
    // the heading of the section holding the anchor is the first item
    assert!(ed.toggle_fold(0));
    let s = ed.session.selection().primary();
    assert!(s.is_caret());
    assert_eq!(s.focus.offset, at("more"));
}

/// A composition aimed into the fold is cancelled: its commit would land out of sight.
#[test]
fn a_composition_in_a_fold_is_cancelled() {
    let mut ed = editor(DOC);
    ed.set_selection(Selection::caret(at("text")));
    assert!(ed.session.ime_preedit("ka", None));
    assert!(ed.session.composition().is_some());
    assert!(ed.fold_at_caret());
    assert!(ed.session.composition().is_none());
    assert_eq!(ed.session.text(), DOC);
}

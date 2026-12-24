//! Issue #302: in a huge paragraph the menus' enablement after every keystroke does work
//! independent of the paragraph's size, counted, not timed (`markise_md::work`): no inline
//! parse of the paragraph, no per-line edits, the caret's leaf view built once per state and
//! shared. Running a command keeps whole-paragraph semantics (its bytes are main's), and
//! enablement never contradicts running: a command enabled cheaply either runs or refuses with
//! a reason; a command the full planner accepts is never disabled.

use std::sync::Arc;

use markise_doc::{DocumentFormat, Params, PlanError, PlannerId, Selection};
use markise_engine::editor::command::Registry;
use markise_engine::editor::{EditorSession, HistoryLimits, ManualClock};
use markise_md::MarkdownFormat;
use markise_md::work::{Work, work};

/// Filler line of the generated paragraphs.
const FILL: &str = "the quick brown fox jumps over the lazy dog and keeps running";

/// A paragraph of `n` soft-broken lines with `pair` (two lines) as lines `at` and `at + 1`.
fn paragraph(n: usize, at: usize, pair: [&str; 2]) -> String {
    let mut s = String::new();
    for i in 0..n {
        let line = match i.checked_sub(at) {
            Some(k @ 0..=1) => pair[k],
            _ => FILL,
        };
        s.push_str(line);
        s.push('\n');
    }
    s
}

fn session(text: &str) -> EditorSession {
    let format: Arc<dyn DocumentFormat> = Arc::new(MarkdownFormat::default());
    EditorSession::with(format, text, HistoryLimits::default(), Box::new(ManualClock::default()))
}

fn registry() -> Registry {
    Registry::for_format(&MarkdownFormat::default())
}

/// The offset of `needle` in `text`, plus `skip`.
fn at(text: &str, needle: &str, skip: usize) -> usize {
    text.find(needle).expect("in the text") + skip
}

/// Asks the enablement and check state of every command, as the menus do after a keystroke.
fn ask_menus(reg: &Registry, s: &EditorSession) {
    for d in reg.describe() {
        let _ = reg.enabled(s, d.id);
        let _ = reg.checked(s, d.id);
    }
}

/// Work independent of the paragraph's size: a bounded inline parse (format commands' exact
/// queries stop at 16 KiB), a few edits, a few copies of the caret leaf's line spans (`lines`).
fn assert_cheap(what: &str, w: Work, lines: usize) {
    assert!(w.inline_bytes <= 64 << 10, "{what}: {w:?}");
    assert!(w.edit_items <= 64, "{what}: {w:?}");
    assert!(w.leaf_lines <= 4 * lines as u64, "{what}: {w:?}");
    assert!(w.word_bytes <= 64 << 10, "{what}: {w:?}");
}

/// The menus' work in `s`, asked once.
fn menu_work(reg: &Registry, s: &EditorSession) -> Work {
    let before = work();
    ask_menus(reg, s);
    work().since(before)
}

const LINES: usize = 20_000;

#[test]
fn menu_enablement_in_a_huge_paragraph_is_cheap() {
    let text = paragraph(LINES, LINES / 2, ["before **strong words here** after", FILL]);
    let mut s = session(&text);
    let reg = registry();
    s.set_selection(Selection::caret(at(&text, "strong words", 3)));
    assert_cheap("enablement", menu_work(&reg, &s), LINES);
    // the probe still answers like the planners: toggles and scope commands apply, a move has
    // no neighbour to swap with
    assert!(reg.enabled(&s, "edit.moveBlockDown").is_err());
    for id in [
        "block.bulletList",
        "block.quote",
        "block.codeFence",
        "block.mathBlock",
        "select.scope",
        "delete.scope",
        "review.addComment",
    ] {
        assert!(reg.enabled(&s, id).is_ok(), "{id}");
    }
}

/// Codex review of #309: a selection from one huge paragraph into another; enablement of the
/// block commands asked at both ends does not copy either leaf's lines again and again.
#[test]
fn menu_enablement_across_two_huge_paragraphs_is_cheap() {
    let one = paragraph(LINES, 10, ["first start", FILL]);
    let two = paragraph(LINES, 10, ["second start", FILL]);
    let text = format!("{one}\n{two}");
    let mut s = session(&text);
    let reg = registry();
    let (a, b) = (at(&text, "first start", 2), at(&text, "second start", 3));
    s.set_selection(Selection::range(a, b));
    let before = work();
    for id in ["block.codeFence", "block.mathBlock", "block.quote", "block.heading1"] {
        let _ = reg.enabled(&s, id);
    }
    let w = work().since(before);
    assert!(w.leaf_lines <= 4 * LINES as u64, "{w:?}");
    assert!(reg.enabled(&s, "block.codeFence").is_ok());
    assert_cheap("enablement", menu_work(&reg, &s), 2 * LINES);
}

/// Review marks in the paragraph: the accept / reject / comment commands' enablement does not
/// parse it either.
#[test]
fn menu_enablement_with_review_marks_in_a_huge_paragraph_is_cheap() {
    let text = paragraph(LINES, 100, ["a {>>note<<} here", "and {++added++} there"]);
    let mut s = session(&text);
    let reg = registry();
    s.set_selection(Selection::caret(at(&text, "note", 2)));
    assert_cheap("enablement", menu_work(&reg, &s), LINES);
    assert!(reg.enabled(&s, "review.deleteComment").is_ok());
}

/// A paragraph that is one 1.3 MB line: nothing is parsed or segmented into words for
/// enablement.
#[test]
fn menu_enablement_in_one_huge_line_is_cheap() {
    let text = format!("{}tail\n", "word ".repeat(260_000));
    let mut s = session(&text);
    let reg = registry();
    s.set_selection(Selection::caret(text.len() / 2 + 1));
    assert_cheap("enablement", menu_work(&reg, &s), 1);
    s.insert_text("x").unwrap();
    assert_cheap("after a letter", menu_work(&reg, &s), 1);
}

#[test]
fn keystrokes_in_a_huge_paragraph_keep_enablement_cheap() {
    let text = paragraph(LINES, LINES / 2, ["before **strong words here** after", FILL]);
    let mut s = session(&text);
    let reg = registry();
    s.set_selection(Selection::caret(at(&text, "strong words", 3)));
    let before = work();
    s.insert_text("x").unwrap();
    ask_menus(&reg, &s);
    assert_cheap("a letter", work().since(before), LINES);
    let before = work();
    s.delete_backward().unwrap();
    ask_menus(&reg, &s);
    assert_cheap("Backspace", work().since(before), LINES);
    // Enter splits the strong span with whole-paragraph semantics; the menus stay cheap
    s.newline().unwrap();
    assert_cheap("menus after Enter", menu_work(&reg, &s), LINES);
    let from = at(s.text(), "before **", 0);
    let split = "before **str**\n\n**ong words here** after";
    assert!(s.text()[from..].starts_with(split), "{:?}", &s.text()[from..from + 60]);
}

/// Two lines carrying a construct across the layout's segment border (line 64 of 135: the
/// segments of ADR 0002 hold 64 lines), and a caret in `beta` on the second line.
const STRADDLING: [[&str; 2]; 7] = [
    ["before **alpha", "beta gamma** after"],
    ["before *alpha", "beta gamma* after"],
    ["before `alpha", "beta gamma` after"],
    ["before [alpha", "beta gamma](https://example.com) after"],
    ["before {>>alpha", "beta gamma<<} after"],
    ["before ==alpha", "beta gamma== after"],
    ["before alpha", "[foo]: beta gamma"],
];

/// Planners whose enablement has its own cheap rule (format commands above a size limit,
/// issue #133; review marks, issue #302): it may say yes where running refuses, never no
/// where running applies.
fn decided_cheaply(id: PlannerId) -> bool {
    id.0.starts_with("format.") || id.0.starts_with("review.")
}

/// Every command with a planner: enablement agrees with the full planner (the path a command
/// runs): equal, or for the cheaply decided ones a superset whose extra cases refuse with a
/// reason.
fn assert_enablement_agrees(s: &EditorSession, reg: &Registry, case: &str) {
    let req = s.request(Params::new());
    for d in reg.describe() {
        let Some(pid) = d.planner else { continue };
        let cheap = s.doc().can_plan(pid, &req);
        let full = s.doc().plan(pid, &req);
        if decided_cheaply(pid) {
            assert!(cheap || full.is_err(), "{case}: {} disabled but plans", d.id);
            if cheap && let Err(e) = &full {
                assert!(matches!(e, PlanError::NotApplicable(_)), "{case}: {}: {e:?}", d.id);
            }
        } else {
            assert_eq!(cheap, full.is_ok(), "{case}: {} enablement vs plan {full:?}", d.id);
        }
    }
}

#[test]
fn enablement_agrees_with_running_for_constructs_across_segment_borders() {
    let reg = registry();
    // 135 lines: segmented by line count, below the exact-query limit; 1200 lines: above it
    for n in [135, 1200] {
        for pair in STRADDLING {
            let text = paragraph(n, 63, pair);
            let mut s = session(&text);
            for (needle, skip) in [("beta", 2), ("alpha", 2), ("before", 0)] {
                s.set_selection(Selection::caret(at(&text, needle, skip)));
                assert_enablement_agrees(&s, &reg, &format!("{n} lines, {pair:?} at {needle}"));
            }
        }
    }
}

/// The review's cases: running a command reads the whole paragraph (main's results).
#[test]
fn commands_across_segment_borders_keep_whole_paragraph_results() {
    let reg = registry();
    let text = paragraph(135, 63, ["before **alpha", "beta gamma** after"]);
    let caret = at(&text, "beta", 2);
    // Delete Styled Scope deletes the strong span's content, not the paragraph
    let mut s = session(&text);
    s.set_selection(Selection::caret(caret));
    reg.execute(&mut s, "delete.scope", &Params::new()).unwrap();
    assert_eq!(s.text().len(), text.len() - "alpha\nbeta gamma".len());
    assert!(s.text().contains("before ****"));
    // Enter inside it closes and reopens the span
    let mut s = session(&text);
    s.set_selection(Selection::caret(caret));
    s.newline().unwrap();
    assert!(s.text().contains("alpha\nbe**\n\n**ta gamma** after"), "Enter");
    // Bold shows checked there; at a caret it splits the span around the caret
    let s = session(&text);
    let mut s = s;
    s.set_selection(Selection::caret(caret));
    assert!(reg.checked(&s, "format.strong"));
    reg.execute(&mut s, "format.strong", &Params::new()).unwrap();
    let from = at(s.text(), "before", 0);
    let bold = "before **alpha\nbe****ta gamma** after";
    assert!(s.text()[from..].starts_with(bold), "{:?}", &s.text()[from..from + 40]);

    // Add Comment inside an existing comment is refused, not inserted into it
    for n in [135, 1200] {
        let text = paragraph(n, 63, ["before {>>alpha", "beta gamma<<} after"]);
        let mut s = session(&text);
        s.set_selection(Selection::caret(at(&text, "beta", 2)));
        assert!(reg.execute(&mut s, "review.addComment", &Params::new()).is_err(), "{n}");
        assert_eq!(s.text(), text, "{n}");
    }
    // a line reading like a reference definition inside the paragraph is paragraph text:
    // enabled, and it runs
    for n in [135, 1200] {
        let text = paragraph(n, 63, ["before alpha", "[foo]: beta gamma"]);
        let mut s = session(&text);
        s.set_selection(Selection::caret(at(&text, "beta", 2)));
        assert!(reg.enabled(&s, "review.addComment").is_ok(), "{n}");
        reg.execute(&mut s, "review.addComment", &Params::new()).unwrap();
        assert!(s.text().contains("[foo]: be{>><<}ta gamma"), "{n}");
    }
}

/// Codex round 2: above the exact-query limit Add Comment's cheap enablement must still allow
/// what running allows: a selection that starts inside `**a\b**` is widened to the whole span
/// before the backslash rule applies, so it is enabled and runs.
#[test]
fn add_comment_enablement_allows_a_selection_widened_past_a_backslash() {
    let reg = registry();
    let text = paragraph(1200, 63, ["x **a\\b** tail", FILL]);
    let mut s = session(&text);
    let from = at(&text, "b** tail", 0);
    let to = at(&text, "tail", 4);
    s.set_selection(Selection::range(from, to));
    assert!(reg.enabled(&s, "review.addComment").is_ok(), "enabled");
    reg.execute(&mut s, "review.addComment", &Params::new()).unwrap();
    assert!(s.text().contains("x {==**a\\b** tail==}{>><<}"), "widened");
}

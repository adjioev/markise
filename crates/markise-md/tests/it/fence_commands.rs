//! Code Block and Math Block (issue #308): the planners behind the Paragraph menu's entries.
//! Notation: `‸` caret, `⟦…⟧` selection (anchor at `⟦`), `(v)` after `‸` a virtual caret.

use markise_doc::{DocPos, EditBehavior, FormatDoc, LeafKind, PlanError, PlanRequest, PlannerId, Selection, planners};
use markise_md::{Document, ParseOptions};

const CODE: PlannerId = planners::CODE_FENCE;
const MATH: PlannerId = planners::MATH_BLOCK;

/// `src` without its marks and the selection they show.
fn marked(src: &str) -> (String, Selection) {
    let virt = src.contains("‸(v)");
    let src = src.replace("(v)", "");
    if let Some(c) = src.find('‸') {
        let text = src.replace('‸', "");
        let pos = if virt { DocPos::with_virt(c, 1) } else { DocPos::new(c) };
        return (text, Selection::caret_at(pos));
    }
    let a = src.find('⟦').expect("a caret or a selection");
    let text = src.replace('⟦', "");
    let f = text.find('⟧').expect("selection end");
    (text.replace('⟧', ""), Selection::range(a, f))
}

/// `text` with the selection's marks.
fn show(text: &str, sel: &Selection) -> String {
    let p = sel.primary();
    let (a, f) = (p.anchor.offset, p.focus.offset);
    let mut s = text.to_string();
    if a == f {
        s.insert(a, '‸');
    } else {
        s.insert(a.max(f), '⟧');
        s.insert(a.min(f), '⟦');
    }
    s
}

fn plan_on(d: &Document, id: PlannerId, sel: Selection) -> Result<String, PlanError> {
    let req = PlanRequest::at(sel.clone());
    let plan = d.plan(id, &req);
    assert_eq!(
        d.can_plan(id, &req),
        plan.is_ok() || refused_on_run(&plan),
        "enablement agrees"
    );
    let plan = plan?;
    assert_eq!(plan.steps.len(), 1, "one step: one undo step");
    let out = plan.steps[0].patches.apply_to(d.text());
    let after = plan
        .selection_after
        .clone()
        .unwrap_or_else(|| sel.transform(&plan.steps[0].patches));
    Ok(show(&out, &after))
}

/// Refusals that need the content: enablement does not read it.
fn refused_on_run(plan: &Result<markise_doc::Plan, PlanError>) -> bool {
    matches!(plan, Err(PlanError::NotApplicable(r)) if r.contains("$$") || r.contains("another block"))
}

fn run_with(opts: ParseOptions, src: &str, id: PlannerId) -> Result<String, PlanError> {
    let (text, sel) = marked(src);
    let d = Document::parse(text, opts);
    plan_on(&d, id, sel)
}

fn run(src: &str, id: PlannerId) -> Result<String, PlanError> {
    run_with(ParseOptions::default(), src, id)
}

/// The command turns `src` into `want` (selection shown).
fn check(src: &str, id: PlannerId, want: &str) {
    let got = run(src, id).unwrap_or_else(|e| panic!("{src:?}: {e:?}"));
    assert_eq!(got, want, "from {src:?}");
}

/// The leaf kind at the caret of `shown`.
fn kind_at(shown: &str) -> Option<LeafKind> {
    let (text, sel) = marked(shown);
    let d = Document::parse(text, ParseOptions::default());
    FormatDoc::leaf(&d, sel.primary().focus.offset).map(|l| l.kind)
}

fn is_code(k: Option<LeafKind>) -> bool {
    matches!(k, Some(LeafKind::CodeBlock { .. }))
}

#[test]
fn paragraph_becomes_a_code_block_and_back() {
    check("one\ntw‸o\n", CODE, "```\none\ntw‸o\n```\n");
    assert!(is_code(kind_at("```\none\ntw‸o\n```\n")));
    check("```\none\ntw‸o\n```\n", CODE, "one\ntw‸o\n");
    check("a\n\nb‸\n\nc\n", CODE, "a\n\n```\nb‸\n```\n\nc\n");
    // a caret at the paragraph's start goes inside, one at its end stays before the closer
    check("‸ab\n", CODE, "```\n‸ab\n```\n");
    check("ab‸", CODE, "```\nab‸\n```");
}

#[test]
fn paragraph_becomes_a_math_block_and_back() {
    check("x^‸2\n", MATH, "$$\nx^‸2\n$$\n");
    assert_eq!(kind_at("$$\nx^‸2\n$$\n"), Some(LeafKind::Math));
    check("$$\nx^‸2\n$$\n", MATH, "x^‸2\n");
}

#[test]
fn selection_wraps_whole_lines_across_blocks() {
    check("a\n\nb⟦c\n\nd⟧e\n\nf\n", CODE, "a\n\n```\nb⟦c\n\nd⟧e\n```\n\nf\n");
    // a selection ending at a line start leaves that line out
    check("⟦a\n⟧b\n", CODE, "```\n⟦a\n```\n⟧b\n");
    check("⟦a\n⟧```\nb\n```\n", CODE, "```\n⟦a\n```\n⟧```\nb\n```\n");
    // the lines of a list wrapped whole at the document level
    check("⟦- a\n- b⟧\n", CODE, "```\n⟦- a\n- b⟧\n```\n");
    check("⟦a\nb⟧\n", MATH, "$$\n⟦a\nb⟧\n$$\n");
}

#[test]
fn backticks_in_the_content_get_a_longer_fence_or_tildes() {
    check("⟦a\n```\nx\n```\nb⟧\n", CODE, "~~~\n⟦a\n```\nx\n```\nb⟧\n~~~\n");
    check(
        "⟦a\n~~~~\n```\n~~~~\nb⟧\n",
        CODE,
        "~~~~~\n⟦a\n~~~~\n```\n~~~~\nb⟧\n~~~~~\n",
    );
    // a selected whole block is the block: unfenced
    check("⟦```\nx\n```⟧\n", CODE, "⟦x⟧\n");
    // a code span is not a fence line
    check("use `x`‸\n", CODE, "```\nuse `x`‸\n```\n");
}

#[test]
fn math_refuses_content_with_a_closing_line() {
    let r = run("⟦a\n$$\nb⟧\n", MATH);
    assert!(matches!(r, Err(PlanError::NotApplicable(_))), "{r:?}");
}

#[test]
fn empty_paragraphs_get_an_empty_block() {
    check("‸", CODE, "```\n‸\n```");
    check("a\n\n‸\n\nb\n", CODE, "a\n\n```\n‸\n```\n\nb\n");
    check("‸", MATH, "$$\n‸\n$$");
    // the virtual paragraph after a block
    check("a‸(v)\n", CODE, "a\n\n```\n‸\n```\n");
    // an empty list item and an empty quote line
    check("- ‸\n", CODE, "- ```\n  ‸\n  ```\n");
    check("> ‸\n", CODE, "> ```\n> ‸\n> ```\n");
    assert!(is_code(kind_at("- ```\n  ‸\n  ```\n")));
}

#[test]
fn blocks_go_inside_lists_and_quotes() {
    check("- a‸\n- b\n", CODE, "- ```\n  a‸\n  ```\n- b\n");
    assert!(is_code(kind_at("- ```\n  a‸\n  ```\n- b\n")));
    check("> a\n> b‸\n", CODE, "> ```\n> a\n> b‸\n> ```\n");
    // a lazy continuation line gets the quote's prefix back
    check("> a\nb‸\n", CODE, "> ```\n> a\n> b‸\n> ```\n");
    check("1. x\n   y‸\n", MATH, "1. $$\n   x\n   y‸\n   $$\n");
    check("> - a\n>   b‸\n", CODE, "> - ```\n>   a\n>   b‸\n>   ```\n");
    // selected paragraphs of one item stay in the item
    check("- ⟦a\n\n  b⟧\n", CODE, "- ```\n  ⟦a\n\n  b⟧\n  ```\n");
    // toggled back inside the item
    check("- ```\n  a‸\n  ```\n- b\n", CODE, "- a‸\n- b\n");
    check("> ```\n> a\n> b‸\n> ```\n", CODE, "> a\n> b‸\n");
}

#[test]
fn a_callout_keeps_its_tag_line() {
    check("> [!NOTE]\n> te‸xt\n", CODE, "> [!NOTE]\n> ```\n> te‸xt\n> ```\n");
}

#[test]
fn unfencing_keeps_the_text_apart_from_neighbours() {
    check("a\n```\nb‸\n```\nc\n", CODE, "a\n\nb‸\n\nc\n");
    check("a\n\n```\n---‸\n```\n", CODE, "a\n\n---‸\n");
    // an empty block goes, its line stays
    check("a\n\n```\n‸\n```\n\nb\n", CODE, "a\n\n‸\n\nb\n");
    check("a\n\n```js\n```‸\n", CODE, "a\n\n‸\n");
    // an unclosed fence loses its opener only
    check("```\nx‸\n", CODE, "x‸\n");
}

#[test]
fn not_applicable_where_no_paragraph_is() {
    let off = |src: &str, id| {
        let r = run(src, id);
        assert!(matches!(r, Err(PlanError::NotApplicable(_))), "{src:?}: {r:?}");
    };
    off("# Ti‸tle\n", CODE);
    off("| a | b |\n|---|---|\n| ‸c | d |\n", CODE);
    off("⟦a\n\n| x |\n|---|\n| y‸⟧ |\n", CODE);
    off("---\nt‸: 1\n---\n", CODE);
    off("<div>\nx‸\n</div>\n", MATH);
    // the other kind's block: no conversion
    off("```\nx‸\n```\n", MATH);
    off("$$\nx‸\n$$\n", CODE);
    off("    indented‸\n", CODE);
    off("⟦a\n\n```\nx⟧\n```\n", CODE);
    // task text (#307): literal after its box
    off("- [ ] to‸do\n", CODE);
    off("- [ ] to‸do\n", MATH);
}

#[test]
fn math_block_follows_the_dialect() {
    let opts = ParseOptions {
        math_blocks: false,
        ..ParseOptions::default()
    };
    assert!(run_with(opts.clone(), "x‸\n", MATH).is_err());
    assert!(run_with(opts, "x‸\n", CODE).is_ok());
}

#[test]
fn crlf_documents_get_crlf_lines() {
    check("a‸\r\n", CODE, "```\r\na‸\r\n```\r\n");
}

#[test]
fn check_state_follows_the_caret() {
    let d = Document::parse("```\nx\n```\n\n$$\ny\n$$\n\np\n", ParseOptions::default());
    let at = |o: usize| PlanRequest::at(Selection::caret(o));
    assert!(d.plan_checked(CODE, &at(4)) && !d.plan_checked(MATH, &at(4)));
    assert!(d.plan_checked(MATH, &at(15)) && !d.plan_checked(CODE, &at(15)));
    assert!(!d.plan_checked(CODE, &at(21)) && !d.plan_checked(MATH, &at(21)));
}

#[test]
fn the_rest_of_the_document_keeps_its_bytes() {
    let src = "# T  \n\n* x\n+ y\n\ntext with  \ntrailing‸\n\n> q\n";
    let out = run(src, CODE).unwrap();
    assert_eq!(
        out.replace('‸', ""),
        "# T  \n\n* x\n+ y\n\n```\ntext with  \ntrailing\n```\n\n> q\n"
    );
}

/// Codex review of #309 (P1): a selection ending at a CRLF line boundary leaves the next line
/// out, also when that line opens a code block.
#[test]
fn a_selection_ending_after_crlf_leaves_the_next_line_out() {
    check("⟦a\r\n⟧b\r\n", CODE, "```\r\n⟦a\r\n```\r\n⟧b\r\n");
    check(
        "⟦a\r\n⟧```\r\nx\r\n```\r\n",
        CODE,
        "```\r\n⟦a\r\n```\r\n⟧```\r\nx\r\n```\r\n",
    );
}

/// Codex review of #309: text after the block's container does not become a lazy continuation
/// of the unfenced text; a next list item stays an item of a tight list.
#[test]
fn unfencing_keeps_text_after_the_container_apart() {
    check("> ```\n> x‸\n> ```\noutside\n", CODE, "> x‸\n>\noutside\n");
    check("- ```\n  x‸\n  ```\noutside\n", CODE, "- x‸\n\noutside\n");
    check("- ```\n  x‸\n  ```\n- b\n", CODE, "- x‸\n- b\n");
}

/// Codex review of #309: in a compact `>- a` the block's lines stay in the item.
#[test]
fn compact_quote_markers_keep_the_block_in_the_item() {
    let out = ">- ```\n>   a‸\n>   ```\n";
    check(">- a‸\n", CODE, out);
    let (text, sel) = marked(out);
    let d = Document::parse(text, ParseOptions::default());
    let leaf = FormatDoc::leaf(&d, sel.primary().focus.offset).unwrap();
    assert!(matches!(leaf.kind, LeafKind::CodeBlock { .. }), "{leaf:?}");
    assert_eq!(leaf.containers.len(), 3, "quote, list, item: {leaf:?}");
}

/// Codex review of #309: content that would open a block as text (a fence, math, HTML) is not
/// unfenced: it could swallow the rest of the document.
#[test]
fn unfencing_refuses_content_that_would_open_a_block() {
    for (src, id) in [
        ("~~~\n```\nx‸\n~~~\n\nrest\n", CODE),
        ("$$\n```‸\n$$\n", MATH),
        ("```\n<div>‸\n```\n", CODE),
        ("```\n$$‸\n```\n", CODE),
    ] {
        let r = run(src, id);
        assert!(
            matches!(&r, Err(PlanError::NotApplicable(w)) if w.contains("another block")),
            "{src:?}: {r:?}"
        );
    }
}

/// Codex review of #309 (round 2): the compact `>-` marker is read on the list's own line,
/// not the quote's first line; the shared container prefix serves tables and the virtual
/// paragraph the same way.
#[test]
fn compact_markers_are_read_on_the_items_line() {
    let out = "> intro\n>\n>- ```\n>   a‸\n>   ```\n";
    check("> intro\n>\n>- a‸\n", CODE, out);
    let containers = |shown: &str| {
        let (text, sel) = marked(shown);
        let d = Document::parse(text, ParseOptions::default());
        FormatDoc::leaf(&d, sel.primary().focus.offset).map(|l| l.containers.len())
    };
    assert_eq!(containers(out), Some(3), "quote, list, item");
    // Insert Table in the item: its rows stay in the item
    let (text, sel) = marked("> intro\n>\n>- a‸\n");
    let d = Document::parse(text, ParseOptions::default());
    let plan = d.plan(PlannerId("table.insert"), &PlanRequest::at(sel)).unwrap();
    let after = plan.steps[0].patches.apply_to(d.text());
    let caret = plan.selection_after.unwrap().primary().focus.offset;
    let t = Document::parse(after.clone(), ParseOptions::default());
    let leaf = FormatDoc::leaf(&t, caret).unwrap();
    assert!(matches!(leaf.kind, LeafKind::Table { .. }), "{after:?}");
    assert_eq!(leaf.containers.len(), 3, "{after:?}");
    // typing on the virtual paragraph after a code block of the item: it stays in the item
    let src = "> intro\n>\n>- ```\n>   x\n>   ```\n";
    let d = Document::parse(src, ParseOptions::default());
    let gap = src.len() - 1;
    let req = PlanRequest::at(Selection::caret_at(DocPos::with_virt(gap, 1)));
    let tp = d.on_text(&req, "y");
    let after = tp.step.patches.apply_to(src);
    let t = Document::parse(after.clone(), ParseOptions::default());
    let at = after.find('y').unwrap();
    assert_eq!(
        FormatDoc::leaf(&t, at).map(|l| l.containers.len()),
        Some(3),
        "{after:?}"
    );
}

/// Codex review of #309 (round 2): an unclosed fence's text keeps apart from what follows its
/// container too.
#[test]
fn unclosed_fences_keep_the_next_line_apart() {
    check("> ```\n> x‸\noutside\n", CODE, "> x‸\n>\noutside\n");
}

/// Codex review of #309 (round 2): a block at the document's start whose first line is `---`
/// is not unfenced: it would open front matter that a later `---` closes.
#[test]
fn unfencing_refuses_a_front_matter_opener_at_the_start() {
    let r = run("```\n---\na‸: 1\n```\n\n---\n", CODE);
    assert!(
        matches!(&r, Err(PlanError::NotApplicable(w)) if w.contains("another block")),
        "{r:?}"
    );
    // not at the document's start: unfenced (unfencing_keeps_the_text_apart_from_neighbours)
}

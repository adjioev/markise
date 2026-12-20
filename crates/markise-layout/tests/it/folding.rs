//! The reader's folds (issue #291): a section under its heading, a code block down to its first
//! line. View state by source position, kept through edits, paging and rebuilds.
use std::sync::Arc;

use markise_doc::{FormatDoc, PatchSet};
use markise_layout::block::{NoImages, Prim};
use markise_layout::{DocModel, FoldKind, Paging, View, testing};
use markise_theme::Theme;

fn md(s: &str) -> markise_md::Document {
    markise_md::parse(s)
}

fn view_of(d: &markise_md::Document, paging: Paging) -> View {
    let doc: Arc<dyn FormatDoc> = Arc::new(d.clone());
    let model = Arc::new(DocModel::build_with(d, None, paging));
    View::new(doc, model, Theme::light(), 700.0, 1.0)
}

fn texts(v: &mut View) -> Vec<String> {
    let mut sh = testing::parley();
    v.frame(100_000.0, 0.0, &mut sh, &NoImages)
        .iter()
        .flat_map(|v| v.layout.prims.clone())
        .filter_map(|p| match p {
            Prim::Text { text, .. } => Some(text.text().to_owned()),
            _ => None,
        })
        .collect()
}

fn item_at(v: &View, src: &str, needle: &str) -> usize {
    v.model().item_at_offset(src.find(needle).expect(needle))
}

/// Applies one verbatim patch to the document and the view.
fn edit(d: &mut markise_md::Document, v: &mut View, at: std::ops::Range<usize>, with: &str) {
    let e = d.apply(&PatchSet::single_verbatim(at, with));
    let ch = v.model_mut().apply(d, &e);
    v.apply_change(Arc::new(d.clone()), &ch);
}

const DOC: &str = "# Top\n\nIntro\n\n## One\n\nFirst body\n\n### Deep\n\nDeep body\n\n## Two\n\nSecond body\n";

#[test]
fn a_section_folds_down_to_the_next_heading_of_its_level() {
    let d = md(DOC);
    let mut v = view_of(&d, Paging::Full);
    let one = item_at(&v, DOC, "## One");
    assert_eq!(v.foldable(one), Some(FoldKind::Section));
    assert!(v.toggle_fold(one));
    assert_eq!(v.folded(one), Some(FoldKind::Section));
    let shown = texts(&mut v);
    for gone in ["First body", "Deep", "Deep body"] {
        assert!(!shown.iter().any(|t| t == gone), "{gone} hidden: {shown:?}");
    }
    for kept in ["Top", "Intro", "One", "Two", "Second body"] {
        assert!(shown.iter().any(|t| t == kept), "{kept} shown: {shown:?}");
    }
    assert!(v.toggle_fold(one));
    assert!(texts(&mut v).iter().any(|t| t == "Deep body"));
    // the file never changes
    assert_eq!(d.text(), DOC);
}

#[test]
fn a_top_heading_folds_to_the_end_and_headings_in_blocks_are_no_sections() {
    let d = md(DOC);
    let mut v = view_of(&d, Paging::Full);
    let top = item_at(&v, DOC, "# Top");
    assert!(v.fold_item(top));
    assert_eq!(texts(&mut v), ["Top"]);
    let quoted = md("> # In a quote\n\nText\n");
    let v = view_of(&quoted, Paging::Full);
    assert_eq!(v.foldable(0), None);
}

#[test]
fn a_code_block_folds_to_its_first_line_with_a_note() {
    let src = "Before\n\n```rust\nfn main() {\n    work();\n}\n```\n\nAfter\n";
    let d = md(src);
    let mut v = view_of(&d, Paging::Full);
    let code = item_at(&v, src, "```rust");
    assert_eq!(v.foldable(code), Some(FoldKind::Code));
    texts(&mut v);
    let open = v.total_height();
    assert!(v.toggle_fold(code));
    let shown = texts(&mut v).join("|");
    assert!(shown.contains("fn main() {"), "{shown}");
    assert!(!shown.contains("work();"), "{shown}");
    assert!(shown.contains("2 more lines"), "{shown}");
    assert!(v.total_height() < open, "{} < {open}", v.total_height());
    // a block of one line has nothing to fold
    let one = md("```\nonly\n```\n");
    assert_eq!(view_of(&one, Paging::Full).foldable(0), None);
}

#[test]
fn the_caret_a_find_hit_or_a_jump_into_a_fold_unfolds_it() {
    let d = md(DOC);
    let mut v = view_of(&d, Paging::Full);
    let one = item_at(&v, DOC, "## One");
    v.fold_item(one);
    assert!(v.reveal_offset(DOC.find("Deep body").unwrap()));
    assert_eq!(v.folded(one), None);
    // a jump (outline, link) to a heading in a folded section
    v.fold_item(one);
    let deep = item_at(&v, DOC, "### Deep");
    v.scroll_to_item(deep);
    assert_eq!(v.folded(one), None);
    // the heading line itself stays a place for the caret
    v.fold_item(one);
    assert!(!v.reveal_offset(DOC.find("One").unwrap()));
    assert_eq!(v.folded(one), Some(FoldKind::Section));
    let hidden = DOC.find("First body").unwrap();
    assert_eq!(v.caret_out_of_folds(hidden), Some(DOC.find("\n\nFirst").unwrap()));
}

#[test]
fn a_code_fold_opens_for_a_hit_past_its_first_line() {
    let src = "```\nfirst\nsecond\nthird\n```\n";
    let d = md(src);
    let mut v = view_of(&d, Paging::Full);
    v.fold_item(0);
    assert!(!v.reveal_offset(src.find("first").unwrap()));
    assert!(v.reveal_offset(src.find("third").unwrap()));
    assert_eq!(v.folded(0), None);
}

#[test]
fn folds_follow_edits() {
    let mut d = md(DOC);
    let mut v = view_of(&d, Paging::Full);
    let one = item_at(&v, DOC, "## One");
    v.fold_item(one);
    // typing above moves it
    edit(&mut d, &mut v, 0..0, "Lead\n\n");
    let text = d.text().to_string();
    let one = item_at(&v, &text, "## One");
    assert_eq!(v.folded(one), Some(FoldKind::Section));
    // typing in its heading keeps it
    let at = text.find("One").unwrap() + 3;
    edit(&mut d, &mut v, at..at, " more");
    let text = d.text().to_string();
    assert_eq!(v.folded(item_at(&v, &text, "## One more")), Some(FoldKind::Section));
    // a heading of its level written into it ends it there
    let at = text.find("Deep body").unwrap();
    edit(&mut d, &mut v, at..at, "## Split\n\n");
    let text = d.text().to_string();
    let f = *v.model().cross.view_folds().iter().next().unwrap();
    assert_eq!(f.end, text.find("## Split").unwrap());
    // a heading rewritten as text goes, and its fold with it
    let at = text.find("## One").unwrap();
    edit(&mut d, &mut v, at..at + 3, "");
    assert!(v.model().cross.view_folds().is_empty());
}

#[test]
fn fold_all_unfold_all_and_a_kept_state() {
    let d = md(DOC);
    let mut v = view_of(&d, Paging::Full);
    assert_eq!(v.fold_all_sections(), 4);
    assert_eq!(texts(&mut v), ["Top"]);
    let state = v.fold_state();
    assert!(v.unfold_all());
    assert!(texts(&mut v).iter().any(|t| t == "Second body"));
    assert!(v.restore_folds(&state));
    assert_eq!(texts(&mut v), ["Top"]);
    // the innermost thing at an offset
    v.unfold_all();
    let deep = DOC.find("Deep body").unwrap();
    assert_eq!(v.fold_at(deep), Some(DOC.find("### Deep").unwrap()));
    assert!(v.unfold_at(deep));
    assert!(v.model().cross.view_folds().is_empty());
}

/// A rebuild (an edit the format reports as changing everything) keeps the folds it finds again.
#[test]
fn folds_survive_a_rebuilt_model() {
    let mut d = md(DOC);
    let mut v = view_of(&d, Paging::Full);
    v.fold_all_sections();
    let n = v.model().cross.view_folds().len();
    // a reference definition changes what every item may show: the model is rebuilt
    let end = d.text().len();
    edit(&mut d, &mut v, end..end, "\n[ref]: /x\n");
    assert_eq!(v.model().cross.view_folds().len(), n);
}

fn long_doc(chapters: usize) -> String {
    let mut s = String::new();
    for c in 0..chapters {
        s.push_str(&format!("# Chapter {c}\n\n"));
        for k in 0..6 {
            s.push_str(&format!("## Part {c}.{k}\n\n"));
            for p in 0..6 {
                s.push_str(&format!(
                    "Paragraph {c}.{k}.{p} with some words to wrap around a line.\n\n"
                ));
            }
            s.push_str("```\nline one\nline two\nline three\n```\n\n");
        }
    }
    s
}

/// A paged view counts what the folds hide whichever pages are loaded: its height after folding
/// everything stays near a full model's, and the model still matches a full build.
#[test]
fn a_paged_view_estimates_folded_sections() {
    let src = long_doc(60);
    let d = md(&src);
    let mut paged = view_of(&d, Paging::Paged { tops: 16 });
    let mut full = view_of(&d, Paging::Full);
    let open = paged.total_height();
    paged.fold_all_sections();
    full.fold_all_sections();
    let (a, b) = (paged.total_height(), full.total_height());
    assert!(a < open * 0.1, "folded {a}, open {open}");
    assert!((a - b).abs() / b < 0.25, "paged {a}, full {b}");
    // a part unfolded deep in the document, through its page
    let at = src.find("# Chapter 50").unwrap();
    paged.ensure_offset(at);
    let i = paged.model().item_at_offset(at);
    assert!(paged.unfold_item(i));
    assert!(paged.total_height() > a);
    paged.model().check_against_full(&d).unwrap();
}

/// Typing outside every fold derives nothing.
#[test]
fn typing_outside_the_folds_derives_nothing() {
    let src = format!("Typing here.\n\n{}", long_doc(10));
    let mut d = md(&src);
    let mut v = view_of(&d, Paging::Paged { tops: 16 });
    v.fold_all_sections();
    let mut sh = testing::parley();
    v.frame(800.0, 300.0, &mut sh, &NoImages);
    for at in 6..20 {
        let before = v.disclosure_derivations();
        edit(&mut d, &mut v, at..at, "x");
        assert_eq!(v.disclosure_derivations(), before);
    }
    v.model().check_against_full(&d).unwrap();
}

/// Review of #298: Replace All moves the folds through each of its patches, not their covering
/// range: a fold starting between two replacements stays.
#[test]
fn a_composed_edit_keeps_the_folds_between_its_patches() {
    let src = "foo\n\n## Kept\n\nbody\n\nfoo\n";
    let mut d = md(src);
    let mut v = view_of(&d, Paging::Full);
    assert!(v.fold_item(item_at(&v, src, "## Kept")));
    let second = src.rfind("foo").unwrap();
    let p = PatchSet::new(vec![
        markise_doc::Patch::verbatim(0..3, "barbaz"),
        markise_doc::Patch::verbatim(second..second + 3, "barbaz"),
    ])
    .unwrap();
    let e = d.apply(&p);
    // the patches one by one, each in the text the one before left
    let steps = [(0, 3, 3), (second + 3, second + 6, 3)];
    let ch = v.model_mut().apply_steps(&d, &e, &steps);
    v.apply_change(Arc::new(d.clone()), &ch);
    let text = d.text().to_string();
    let starts: Vec<usize> = v.model().cross.view_folds().iter().map(|f| f.start).collect();
    assert_eq!(starts, [text.find("## Kept").unwrap()]);
}

/// Review of #298: a paste large enough to re-page the model moves the folds once, not twice.
#[test]
fn a_large_paste_moves_the_folds_once() {
    let src = format!("{}## Last\n\nTail\n", "Para\n\n".repeat(40));
    let mut d = md(&src);
    let mut v = view_of(&d, Paging::Paged { tops: 4 });
    let at = src.find("## Last").unwrap();
    v.ensure_offset(at);
    assert!(v.fold_item(v.model().item_at_offset(at)));
    edit(&mut d, &mut v, 0..0, &"Pasted\n\n".repeat(200));
    let text = d.text().to_string();
    let starts: Vec<usize> = v.model().cross.view_folds().iter().map(|f| f.start).collect();
    assert_eq!(starts, [text.find("## Last").unwrap()]);
    v.model().check_against_full(&d).unwrap();
}

/// Review of #298: a folded last section of a text with no final line break hides the end too.
#[test]
fn the_end_of_a_folded_last_section_is_out_of_sight() {
    let src = "# A\n\nlast words";
    let d = md(src);
    let mut v = view_of(&d, Paging::Full);
    assert!(v.fold_item(0));
    assert_eq!(v.caret_out_of_folds(src.len()), Some(3));
    assert!(v.unfold_hiding(src.len()));
}

/// Review of #298: a warm frame reads no code block's lines again for its fold toggle.
#[test]
fn a_warm_frame_reads_no_code_lines() {
    let src = format!("```\n{}```\n", "line\n".repeat(2000));
    let d = md(&src);
    let mut v = view_of(&d, Paging::Full);
    let mut sh = testing::parley();
    v.frame(800.0, 0.0, &mut sh, &NoImages);
    assert_eq!(v.foldable(0), Some(FoldKind::Code));
    let reads = v.fold_line_reads();
    for _ in 0..3 {
        v.frame(800.0, 0.0, &mut sh, &NoImages);
        assert_eq!(v.foldable(0), Some(FoldKind::Code));
    }
    assert_eq!(v.fold_line_reads(), reads);
}

/// Review of #298: Source mode passes a folded body as a unit: a frame lays out a screen's worth,
/// not every item of a huge folded section.
#[test]
fn source_mode_skips_a_huge_fold_as_a_unit() {
    use markise_layout::highlight::NoHighlights;
    use markise_layout::source::{SourceCtx, SourceParams, SourceView};
    let src = format!("## Head\n\n{}## Next\n\nafter\n", "body line\n".repeat(200_000));
    let doc: Arc<dyn FormatDoc> = Arc::new(md(&src));
    let mut sv = SourceView::new(&src, SourceParams::default(), &Theme::light(), 700.0, 1.0);
    let ctx = SourceCtx {
        doc: &doc,
        model: None,
        highlights: &NoHighlights,
    };
    let mut sh = testing::parley();
    sv.frame(600.0, 300.0, &ctx, &mut sh);
    let body = "## Head\n".len()..src.find("## Next").unwrap();
    sv.set_hidden(vec![body]);
    let shown = sv.frame(600.0, 300.0, &ctx, &mut sh);
    assert!(sv.laid_out.len() < 20, "laid out {}", sv.laid_out.len());
    let starts: Vec<usize> = shown.iter().map(|s| s.start).collect();
    assert!(
        starts.iter().any(|&s| s >= src.find("## Next").unwrap() - 1000),
        "{starts:?}"
    );
}

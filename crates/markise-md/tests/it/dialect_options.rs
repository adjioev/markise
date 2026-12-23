//! The extension switches of [`ParseOptions`] and the plain CommonMark / GFM presets
//! (`markise-cli html --commonmark` / `--gfm`).

use markise_md::*;

fn tree(md: &str, opts: ParseOptions) -> String {
    let doc = Document::parse(md, opts);
    assert_eq!(doc.serialize(), md, "round-trip");
    debug_tree(&doc)
}

/// Every extension block reads as CommonMark with the preset.
#[test]
fn commonmark_preset_turns_extension_blocks_off() {
    let md = "---\nk: v\n---\n\n| a |\n|---|\n\n[toc]\n\n[^n]: note\n\n:::box\ntext\n:::\n\n$$\nx\n$$\n\n- [x] done\n";
    let kinds = ["fm", "table", "toc", "fn[", "directive", "math", "li["];
    let has = |tree: &str, kind: &str| tree.lines().any(|l| l.trim_start().starts_with(kind));
    let with = tree(md, ParseOptions::default());
    for kind in kinds {
        assert!(has(&with, kind), "default options: {kind} in\n{with}");
    }
    let without = tree(md, ParseOptions::commonmark());
    for kind in kinds {
        assert!(!has(&without, kind), "commonmark: no {kind} in\n{without}");
    }
    assert!(without.starts_with("hr\nh2s \"k: v\"\n"), "{without}");
}

/// Each switch alone turns its construct off and leaves the others on.
#[test]
fn each_extension_switch_is_independent() {
    let off = |f: fn(&mut ParseOptions)| {
        let mut o = ParseOptions::default();
        f(&mut o);
        o
    };
    let fm = "---\nk: v\n---\n";
    assert!(tree(fm, off(|o| o.front_matter = false)).starts_with("hr\n"));
    let table = "| a |\n|---|\n";
    assert_eq!(tree(table, off(|o| o.tables = false)), "para \"| a |\\n|---|\"\n");
    assert_eq!(tree("[toc]\n", off(|o| o.toc = false)), "para \"[toc]\"\n");
    assert_eq!(
        tree("- [ ] t\n", off(|o| o.task_lists = false)),
        "ul\n  li\n    para \"[ ] t\"\n"
    );
    let fnote = "a[^n]\n\n[^n]: x\n";
    // CommonMark reads `[^n]: x` as a link reference definition, and `[^n]` as its link
    assert_eq!(
        tree(fnote, off(|o| o.footnotes = false)),
        "para \"a[^n]\"\ndef[^n] \"[^n]: x\"\n"
    );
    let dir = ":::box\ntext\n:::\n";
    assert_eq!(
        tree(dir, off(|o| o.directives = false)),
        "para \":::box\\ntext\\n:::\"\n"
    );
    assert_eq!(
        tree("$$\nx\n$$\n", off(|o| o.math_blocks = false)),
        "para \"$$\\nx\\n$$\"\n"
    );
    // the switches leave the rest alone
    assert!(tree(table, off(|o| o.front_matter = false)).starts_with("table1"));
}

#[test]
fn strikethrough_switch() {
    let ctx = inline::InlineContext::default();
    let strike = |o: &ParseOptions| {
        let nodes = inline::parse_inlines("~~s~~", o, &ctx);
        nodes.iter().any(|n| n.kind == inline::InlineKind::Strike)
    };
    assert!(strike(&ParseOptions::default()));
    assert!(strike(&ParseOptions::gfm()));
    assert!(!strike(&ParseOptions::commonmark()));
}

/// The GFM preset is CommonMark plus tables, task lists, strikethrough and bare URLs.
#[test]
fn gfm_preset() {
    let g = ParseOptions::gfm();
    assert!(g.tables && g.task_lists && g.strikethrough && g.auto_links);
    assert!(g.ordered_task_lists && g.single_tilde_strikethrough && !g.table_pipes_in_code);
    assert!(g.literal_task_text);
    let rest = ParseOptions {
        tables: false,
        task_lists: false,
        ordered_task_lists: false,
        strikethrough: false,
        single_tilde_strikethrough: false,
        literal_task_text: false,
        auto_links: false,
        ..g
    };
    assert_eq!(rest, ParseOptions::commonmark());
}

/// CommonMark 4.6, examples 150, 183, 184: the indentation of an HTML block's first line is
/// part of its content, also inside a container.
#[test]
fn html_block_keeps_first_line_indent() {
    let doc = parse("  <div>\n  *x*\n</div>\n");
    assert_eq!(doc.blocks()[0].content(doc.text()), "  <div>\n  *x*\n</div>");
    let quoted = parse(">   <!-- c -->\n");
    assert_eq!(debug_tree(&quoted), "quote\n  html \"  <!-- c -->\"\n");
    // editing next to it re-parses to the same blocks
    let mut d = parse("a\n\n  <div>\n");
    d.edit(0..1, "b");
    assert_eq!(d.blocks(), parse(d.text()).blocks());
    assert_eq!(d.serialize(), "b\n\n  <div>\n");
}

fn cells(md: &str, opts: ParseOptions) -> Vec<Vec<String>> {
    let doc = Document::parse(md, opts);
    let table = &doc.tree()[0];
    assert!(matches!(table.kind, BlockKind::Table { .. }), "{}", debug_tree(&doc));
    let rules = table::CellRules::of(doc.options());
    let rows = table::cell_spans(doc.text(), table, rules);
    let text = |c: &Span| c.slice(doc.text()).to_string();
    rows.iter().map(|r| r.iter().map(text).collect()).collect()
}

/// GFM: only `\|` keeps a pipe in a cell; code spans and (with math off) `$…$` do not.
/// Markise's dialect keeps pipes inside code spans and inline math.
#[test]
fn table_pipes_follow_the_dialect() {
    let md = "| a | b | c |\n|---|---|---|\n| `x|y` | $p|q$ | t |\n";
    let markise = cells(md, ParseOptions::default());
    assert_eq!(markise[1], ["`x|y`", "$p|q$", "t"]);
    let gfm = cells(md, ParseOptions::gfm());
    assert_eq!(gfm[1], ["`x", "y`", "$p", "q$", "t"]);
    // the header is counted the same way: with math on, `$a|b$` is one header cell
    let header = "| $a|b$ | c |\n|---|---|\n";
    assert!(matches!(
        Document::parse(header, ParseOptions::default()).tree()[0].kind,
        BlockKind::Table { .. }
    ));
    let math_off = ParseOptions {
        inline_math: false,
        ..ParseOptions::default()
    };
    assert_eq!(tree(header, math_off), "para \"| $a|b$ | c |\\n|---|---|\"\n");
}

/// Written cells escape exactly the pipes the dialect would split at.
#[test]
fn table_cell_escaping_follows_the_dialect() {
    let gfm = table::CellRules::of(&ParseOptions::gfm());
    assert_eq!(table::escape_cell_with("`a|b` $c|d$", gfm), "`a\\|b` $c\\|d$");
    assert_eq!(table::escape_cell("`a|b` $c|d$"), "`a|b` $c|d$");
}

/// The options of the dialect before 2026-12-23: task boxes on bullet items only and block
/// syntax read after a box.
fn classic_tasks() -> ParseOptions {
    ParseOptions {
        ordered_task_lists: false,
        literal_task_text: false,
        ..ParseOptions::default()
    }
}

/// Ordered list items take a task box in GFM and, since 2026-12-23, in Markise's dialect.
#[test]
fn ordered_task_items_by_default() {
    let md = "1. [x] done\n2) [ ] todo\n";
    let tasks = "ol\n  li[x]\n    para \"done\"\nol\n  li[ ]\n    para \"todo\"\n";
    assert_eq!(tree(md, ParseOptions::gfm()), tasks);
    assert_eq!(tree(md, ParseOptions::default()), tasks);
    assert_eq!(
        tree("1. [x] done\n", classic_tasks()),
        "ol\n  li\n    para \"[x] done\"\n"
    );
    assert_eq!(Document::parse(md, ParseOptions::default()).serialize(), md);
}

fn has_strike(md: &str, opts: &ParseOptions) -> bool {
    let nodes = inline::parse_inlines(md, opts, &inline::InlineContext::default());
    nodes.iter().any(|n| n.kind == inline::InlineKind::Strike)
}

/// GFM: `~x~` is strikethrough as well; runs of different length do not pair; with
/// subscript on (Markise's dialect) a single tilde stays subscript.
#[test]
fn single_tilde_strikethrough_in_gfm_only() {
    assert!(has_strike("~one~", &ParseOptions::gfm()));
    assert!(!has_strike("~one~~", &ParseOptions::gfm()));
    assert!(!has_strike("~one~", &ParseOptions::default()));
    let both = ParseOptions {
        single_tilde_strikethrough: true,
        ..ParseOptions::default()
    };
    assert!(!has_strike("~one~", &both), "subscript keeps the single tilde");
    assert!(has_strike("~~two~~", &both));
}

/// `footnotes: false` reads `[^n]` as a reference link even when the context knows the label.
#[test]
fn footnote_refs_follow_the_switch() {
    let mut ctx = inline::InlineContext::default();
    ctx.footnotes.insert(inline::normalize_label("n"));
    let is_ref = |opts: &ParseOptions| {
        let nodes = inline::parse_inlines("a[^n]", opts, &ctx);
        nodes
            .iter()
            .any(|n| matches!(n.kind, inline::InlineKind::FootnoteRef { .. }))
    };
    assert!(is_ref(&ParseOptions::default()));
    assert!(!is_ref(&ParseOptions::commonmark()));
}

/// Enter on a typed (still literal) first line: `---` opens front matter and `:::name` a
/// directive only while those switches are on.
#[test]
fn enter_rules_follow_the_switches() {
    use markise_doc::{EditBehavior, PlanRequest, Selection, planners};
    let enter = |src: &str, opts: ParseOptions| {
        let mut doc = Document::parse(src, opts);
        doc.set_hints(&HintSet::from_hints([LiteralHint::new(0, HintOrigin::EnterPending)]));
        let req = PlanRequest {
            selection: Selection::caret(src.len()),
            ..Default::default()
        };
        let plan = doc.plan(planners::NEWLINE, &req).unwrap();
        plan.steps.iter().fold(src.to_string(), |t, s| s.patches.apply_to(&t))
    };
    assert_eq!(enter("---", ParseOptions::default()), "---\n\n---");
    assert_eq!(enter(":::box", ParseOptions::default()), ":::box\n\n:::");
    let fm_off = ParseOptions {
        front_matter: false,
        ..ParseOptions::default()
    };
    assert_eq!(enter("---", fm_off), "---");
    let dir_off = ParseOptions {
        directives: false,
        ..ParseOptions::default()
    };
    assert_eq!(enter(":::box", dir_off), ":::box");
}

/// After a task box the rest of the line is paragraph text (`1. [x] # hello` is not a
/// heading), in GFM and, since 2026-12-23, in Markise's dialect; `literal_task_text: false`
/// reads block syntax there.
#[test]
fn task_text_is_literal_by_default() {
    let md = "- [x] # hello\n- [ ] > q\n- [ ] - nested\n- [ ] ```\n";
    let literal = "ul\n  li[x]\n    para \"# hello\"\n  li[ ]\n    para \"> q\"\n  \
                   li[ ]\n    para \"- nested\"\n  li[ ]\n    para \"```\"\n";
    assert_eq!(tree(md, ParseOptions::gfm()), literal);
    assert_eq!(tree(md, ParseOptions::default()), literal);
    assert_eq!(
        tree("1. [x] # h\n", ParseOptions::default()),
        "ol\n  li[x]\n    para \"# h\"\n"
    );
    let classic = tree(md, classic_tasks());
    assert!(classic.starts_with("ul\n  li[x]\n    h1 \"hello\"\n"), "{classic}");
    assert_eq!(Document::parse(md, ParseOptions::default()).serialize(), md);
    // an edit inside such an item re-parses to what a full parse gives
    for opts in [ParseOptions::gfm(), ParseOptions::default()] {
        let mut d = Document::parse(md, opts.clone());
        d.edit(9..9, "x");
        assert_eq!(d.blocks(), Document::parse(d.text(), opts).blocks());
    }
}

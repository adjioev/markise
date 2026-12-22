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
    let rest = ParseOptions {
        tables: false,
        task_lists: false,
        strikethrough: false,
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

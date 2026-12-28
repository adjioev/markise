//! M2c structure and selection commands on the headless editing surface: Move Row (A4),
//! quote Backspace (C46), quote/list toggles, Horizontal Line, selection and delete
//! commands (spec 02 §10, C8). Notation: `‸` caret, `⟦…⟧` selection.

use crate::common;
use common::T;
use markise_doc::{LeafKind, Params};
use markise_layout::block::NoImages;

fn script(src: &str, steps: &[(&str, &str)]) {
    let mut t = T::at(src);
    for (k, want) in steps {
        if let Some(s) = k.strip_prefix("type:") {
            t.typ(s);
        } else {
            t.run(k);
        }
        assert_eq!(t.shown(), *want, "after {k} (from {src:?})");
        assert!(
            t.selection_on_stops(),
            "selection off the stops after {k}: {}",
            t.shown()
        );
        t.check_model();
    }
}

#[test]
fn a4_move_row_moves_items_and_blocks() {
    script(
        "- a\n- b‸\n- c\n",
        &[
            ("edit.moveBlockUp", "- b‸\n- a\n- c\n"),
            ("edit.moveBlockDown", "- a\n- b‸\n- c\n"),
            ("edit.moveBlockDown", "- a\n- c\n- b‸\n"),
            ("edit.undo", "- a\n- b‸\n- c\n"),
        ],
    );
    // ordered: the numbers stay with the positions
    script("1. a\n2. b‸\n", &[("edit.moveBlockUp", "1. b‸\n2. a\n")]);
    // the last item cannot move down: the command is disabled
    let t = T::at("- a\n- b‸\n");
    assert!(t.ed.registry.enabled(&t.ed.session, "edit.moveBlockDown").is_err());
    script("one\n\ntw‸o\n", &[("edit.moveBlockUp", "tw‸o\n\none\n")]);
}

#[test]
fn c46_backspace_at_the_start_of_a_quote() {
    script("> ‸a\n> b\n", &[("edit.deleteBackward", "‸a\nb\n")]);
    script("> ‸a\n>\n> b\n", &[("edit.deleteBackward", "‸a\n\n> b\n")]);
    script(
        "> [!NOTE]\n> ‸text\n",
        &[("edit.deleteBackward", "> ‸text\n"), ("edit.deleteBackward", "‸text\n")],
    );
}

#[test]
fn quote_and_list_toggles() {
    script("a‸\n", &[("block.quote", "> a‸\n"), ("block.quote", "a‸\n")]);
    script(
        "a‸\n",
        &[
            ("block.bulletList", "- a‸\n"),
            ("block.orderedList", "1. a‸\n"),
            ("block.taskList", "1. [ ] a‸\n"),
            ("block.orderedList", "1. a‸\n"),
            ("block.bulletList", "- a‸\n"),
            ("block.taskList", "- [ ] a‸\n"),
            ("block.bulletList", "- a‸\n"),
            ("block.bulletList", "a‸\n"),
        ],
    );
    script("- a\n- b‸\n", &[("block.orderedList", "1. a\n2. b‸\n")]);
    script("x‸\n", &[("block.insertRule", "x\n\n---(v)‸\n")]);
}

/// Ordered task lists (owner, 2026-12-23): Task List keeps the numbers and delimiters and
/// adds the boxes, the list then shows as a task list; Task List again makes paragraphs,
/// Ordered List removes the boxes, Bullet List makes bullets without boxes.
#[test]
fn task_list_toggle_on_ordered_lists() {
    script(
        "3) a\n4) b‸\n",
        &[
            ("block.taskList", "3) [ ] a\n4) [ ] b‸\n"),
            ("block.taskList", "a\n\nb‸\n"),
        ],
    );
    script("1. [x] a\n2. [ ] b‸\n", &[("block.orderedList", "1. a\n2. b‸\n")]);
    // Codex review of #307: removing the boxes keeps numbers and delimiters as written
    script("3) [x] a\n7) [ ] b‸\n", &[("block.orderedList", "3) a\n7) b‸\n")]);
    script("1. [x] a\n2. [ ] b‸\n", &[("block.bulletList", "- a\n- b‸\n")]);
    script("1. [x] a\n2. b‸\n", &[("block.taskList", "1. [x] a\n2. [ ] b‸\n")]);
    let t = T::at("1. [x] a\n2. [ ] b‸\n");
    let checked = |id| t.ed.registry.checked(&t.ed.session, id);
    assert!(checked("block.taskList"));
    assert!(!checked("block.orderedList") && !checked("block.bulletList"));
    let t = T::at("1. a\n2. [ ] b‸\n");
    assert!(t.ed.registry.checked(&t.ed.session, "block.orderedList"));
    assert!(!t.ed.registry.checked(&t.ed.session, "block.taskList"));
}

#[test]
fn spec02_10_selection_commands() {
    script(
        "one tw‸o three",
        &[("select.word", "one ⟦two⟧ three"), ("select.word", "one ⟦two⟧ three")],
    );
    script(
        "a **b‸old** c",
        &[
            ("select.scope", "a **⟦bold⟧** c"),
            ("select.scope", "a ⟦**bold**⟧ c"),
            ("select.scope", "⟦a **bold** c⟧"),
        ],
    );
    script(
        "ab‸c\nde\n\nfg",
        &[("select.line", "⟦abc⟧\nde\n\nfg"), ("select.line", "⟦abc\nde⟧\n\nfg")],
    );
    script("x\n\nab‸c\nd", &[("select.block", "x\n\n⟦abc\nd⟧")]);
}

#[test]
fn spec02_10_delete_commands() {
    script("one tw‸o three", &[("delete.word", "one ‸ three")]);
    script("a **b‸old** c", &[("delete.scope", "a **‸** c")]);
    script("ab‸c\nde", &[("delete.line", "‸de")]);
    script("abc\nd‸e", &[("delete.line", "abc‸")]);
    script("x\n\nab‸c\n\ny\n", &[("delete.block", "x\n\n‸y\n")]);
    script("x\n\nab‸c\n", &[("delete.block", "x‸\n")]);
}

#[test]
fn c45_leaving_the_middle_of_a_quote_splits_it() {
    script(
        "> a‸\n>\n> c\n",
        &[
            ("edit.newline", "> a(v)‸\n>\n> c\n"),
            ("edit.newline", "> a(v)‸\n\n> c\n"),
            ("type:x", "> a\n\nx‸\n\n> c\n"),
        ],
    );
}

#[test]
fn c48_delete_merges_across_containers_and_removes_rules() {
    script("a‸\n\n> b\n> c\n", &[("edit.deleteForward", "a‸b\nc\n")]);
    script("a‸\n\n> b\n>\n> c\n", &[("edit.deleteForward", "a‸b\n\n> c\n")]);
    script("a‸\n\n---\n\nb\n", &[("edit.deleteForward", "a‸\n\nb\n")]);
    script("a‸\n\n- b\n  more\n", &[("edit.deleteForward", "a‸b\nmore\n")]);
}

/// Codex review round 2: Move Row maps a caret on a continuation line through the changes
/// before it only (Unicode text, marker width changes both ways).
#[test]
fn move_row_caret_on_continuation_lines_with_unicode() {
    script(
        "9. a\n   é‸éé\n   z\n10. b\n",
        &[
            ("edit.moveBlockDown", "9. b\n10. a\n    é‸éé\n    z\n"),
            ("edit.moveBlockUp", "9. a\n   é‸éé\n   z\n10. b\n"),
            ("edit.undo", "9. b\n10. a\n    é‸éé\n    z\n"),
        ],
    );
    script(
        "9. b\n10. ‸aé\n    éé\n",
        &[("edit.moveBlockUp", "9. ‸aé\n   éé\n10. b\n")],
    );
    script("- x\n- ü‸ö\n  äö\n", &[("edit.moveBlockUp", "- ü‸ö\n  äö\n- x\n")]);
}

/// Codex review round 2: C48 merges drop the next block's heading syntax and keep this
/// block's (setext underline, ATX closing), also inside quotes and list items; undo restores.
#[test]
fn c48_delete_with_heading_syntax_on_both_sides() {
    let cases: &[(&str, &str)] = &[
        ("a‸\n\n> ## B\n", "a‸B\n"),
        ("a‸\n\n> ## B ##\n", "a‸B\n"),
        ("a‸\n\n> B\n> ---\n", "a‸B\n"),
        ("a‸\n\n- ## B\n", "a‸B\n"),
        ("A‸\n===\n\n---\n\nb\n", "A‸\n===\n\nb\n"),
        ("A‸\n===\n\n> b\n", "A‸b\n===\n"),
        ("# A‸ ##\n\n> b\n", "# A‸b ##\n"),
    ];
    for (src, want) in cases {
        let mut t = T::at(src);
        t.run("edit.deleteForward");
        assert_eq!(t.shown(), *want, "Delete in {src:?}");
        t.check_model();
        t.run("edit.undo");
        assert_eq!(t.shown(), *src, "undo of Delete in {src:?}");
        t.run("edit.redo");
        assert_eq!(t.shown(), *want, "redo of Delete in {src:?}");
    }
}

/// Codex review round 3: C48 between sibling list items shares the heading-aware merge;
/// Backspace mirrors (rule 4 first turns a heading into a paragraph; S-5.4 keeps the
/// previous item's setext heading).
#[test]
fn c48_between_list_items_with_headings_and_backspace_mirrors() {
    let cases: &[(&str, &str, &str)] = &[
        ("- a‸\n- ## B\n", "edit.deleteForward", "- a‸B\n"),
        ("- A‸\n  ===\n- b\n", "edit.deleteForward", "- A‸b\n  ===\n"),
        ("- A‸\n  ===\n- ## B ##\n", "edit.deleteForward", "- A‸B\n  ===\n"),
        ("- a‸\n- b\n  c\n", "edit.deleteForward", "- a‸b\n  c\n"),
        ("- a\n- ## ‸B\n", "edit.deleteBackward", "- a\n- ‸B\n"),
        ("- A\n  ===\n- ‸b\n", "edit.deleteBackward", "- A\n  ===\n\n  ‸b\n"),
    ];
    for (src, key, want) in cases {
        let mut t = T::at(src);
        t.run(key);
        assert_eq!(t.shown(), *want, "{key} in {src:?}");
        assert!(t.selection_on_stops(), "{key} in {src:?}: caret off the stops");
        t.check_model();
        t.run("edit.undo");
        assert_eq!(t.shown(), *src, "undo of {key} in {src:?}");
        t.run("edit.redo");
        assert_eq!(t.shown(), *want, "redo of {key} in {src:?}");
    }
}

/// Codex review round 4: Backspace joining a later paragraph into a setext heading in the
/// same item keeps the underline (the shared heading-aware merge).
#[test]
fn backspace_twice_into_a_setext_heading_in_an_item() {
    script(
        "- A\n  ===\n- ‸b\n",
        &[
            ("edit.deleteBackward", "- A\n  ===\n\n  ‸b\n"),
            ("edit.deleteBackward", "- A‸b\n  ===\n"),
            ("edit.undo", "- A\n  ===\n\n  ‸b\n"),
            ("edit.undo", "- A\n  ===\n- ‸b\n"),
            ("edit.redo", "- A\n  ===\n\n  ‸b\n"),
            ("edit.redo", "- A‸b\n  ===\n"),
        ],
    );
    script("- # A #\n\n  ‸b\n", &[("edit.deleteBackward", "- # A‸b #\n")]);
}

/// Codex review of #307 (round 2): the text after a task box is literal, so Heading and Quote
/// (and Code Block / Math Block, issue #308) are disabled there (bullet and ordered items, on any line of that paragraph) and insert
/// nothing; a later paragraph of the item takes them as before.
#[test]
fn heading_and_quote_are_disabled_in_task_text() {
    let ids = [
        "block.heading1",
        "block.heading3",
        "block.headingUp",
        "block.quote",
        "block.codeFence",
        "block.mathBlock",
    ];
    for src in ["- [ ] to‸do\n", "1. [x] to‸do\n", "- [ ] a\n  b‸\n"] {
        let mut t = T::at(src);
        for id in ids {
            assert!(t.ed.registry.enabled(&t.ed.session, id).is_err(), "{id} in {src:?}");
            let mut f = &mut t.fonts;
            let r = t.ed.execute(id, &Params::new(), &mut f, &NoImages, 800.0);
            assert!(r.is_err(), "{id} in {src:?}");
            t.frame();
            assert_eq!(t.shown(), src, "{id} inserts nothing in {src:?}");
        }
    }
    script("- [ ] a\n\n  b‸\n", &[("block.heading2", "- [ ] a\n\n  ## b‸\n")]);
}

/// Issue #308: Code Block and Math Block on the editing surface: a paragraph, an empty
/// virtual paragraph, a list item; each one undo step; toggled back; disabled in a table.
#[test]
fn code_and_math_block_commands() {
    script(
        "one\ntw‸o\n",
        &[
            ("block.codeFence", "```\none\ntw‸o\n```\n"),
            ("block.codeFence", "one\ntw‸o\n"),
            ("block.mathBlock", "$$\none\ntw‸o\n$$\n"),
            ("edit.undo", "one\ntw‸o\n"),
        ],
    );
    script("- a‸\n", &[("block.codeFence", "- ```\n  a‸\n  ```\n")]);
    // Enter after a paragraph's end: the virtual paragraph becomes an empty block whose empty
    // line is a caret stop (it had none after another block)
    script(
        "a‸\n",
        &[
            ("edit.newline", "a(v)‸\n"),
            ("block.codeFence", "a\n\n```\n‸\n```\n"),
            ("edit.undo", "a(v)‸\n"),
        ],
    );
    script("a\n\n‸\n", &[("block.mathBlock", "a\n\n$$\n‸\n$$\n")]);
    let t = T::at("| a |\n|---|\n| b‸ |\n");
    for id in ["block.codeFence", "block.mathBlock"] {
        assert!(t.ed.registry.enabled(&t.ed.session, id).is_err(), "{id} in a table");
    }
}

/// Codex review of #309 (round 2): text typed into a new empty block inside a list item, a
/// quote, or a list in a quote stays in the block and its containers.
#[test]
fn typing_into_a_new_empty_block_stays_inside_its_containers() {
    let cases = [
        (
            "- ‸\n",
            "block.codeFence",
            "- ```\n  ‸\n  ```\n",
            "- ```\n  x‸\n  ```\n",
            2,
        ),
        (
            "> ‸\n",
            "block.codeFence",
            "> ```\n> ‸\n> ```\n",
            "> ```\n> x‸\n> ```\n",
            1,
        ),
        (
            "> - ‸\n",
            "block.codeFence",
            "> - ```\n>   ‸\n>   ```\n",
            "> - ```\n>   x‸\n>   ```\n",
            3,
        ),
        ("- ‸\n", "block.mathBlock", "- $$\n  ‸\n  $$\n", "- $$\n  x‸\n  $$\n", 2),
    ];
    for (src, id, made, typed, depth) in cases {
        script(src, &[(id, made), ("type:x", typed)]);
        let mut t = T::at(src);
        t.run(id);
        t.typ("x");
        let leaf = t.ed.session.doc().leaf(t.caret().offset).expect("a block");
        assert!(
            matches!(leaf.kind, LeafKind::CodeBlock { .. } | LeafKind::Math),
            "{src:?}: {leaf:?}"
        );
        assert_eq!(leaf.containers.len(), depth, "{src:?}: {leaf:?}");
    }
}

/// Issue #310: ``` + Enter in a container writes the empty code line with the whole container
/// prefix, so text typed there stays in the code block and its list item or quote.
#[test]
fn typing_a_fence_and_enter_stays_inside_its_containers() {
    let cases = [
        ("- ‸\n", "- ```\n  ‸\n  ```\n", "- ```\n  x‸\n  ```\n", 2),
        ("> ‸\n", "> ```\n> ‸\n> ```\n", "> ```\n> x‸\n> ```\n", 1),
        ("> - ‸\n", "> - ```\n>   ‸\n>   ```\n", "> - ```\n>   x‸\n>   ```\n", 3),
        // a compact quote marker: the item's content is one column further (Codex review)
        (">- ‸\n", ">- ```\n>   ‸\n>   ```\n", ">- ```\n>   x‸\n>   ```\n", 3),
    ];
    for (src, entered, typed, depth) in cases {
        script(
            src,
            &[
                ("type:```", &src.replace('‸', "```‸")),
                ("edit.newline", entered),
                ("type:x", typed),
            ],
        );
        let mut t = T::at(src);
        t.typ("```");
        t.run("edit.newline");
        t.typ("x");
        let leaf = t.ed.session.doc().leaf(t.caret().offset).expect("a block");
        assert!(matches!(leaf.kind, LeafKind::CodeBlock { .. }), "{src:?}: {leaf:?}");
        assert_eq!(leaf.containers.len(), depth, "{src:?}: {leaf:?}");
    }
}

/// Codex review of the beta.3 stack: lines written after a compact quote marker (`>- `) keep
/// the item's content column, whichever rule writes the continuation prefix.
#[test]
fn continuation_prefixes_after_a_compact_quote_marker_stay_in_the_item() {
    script(">- a‸\n", &[("edit.newline", ">- a\n>- ‸\n")]);
    script(">- a‸\n", &[("block.codeFence", ">- ```\n>   a‸\n>   ```\n")]);
    let code = ">- ```\n>   x‸\n>   ```\n";
    script(
        code,
        &[
            ("edit.newline", ">- ```\n>   x\n>   ‸\n>   ```\n"),
            ("type:y", ">- ```\n>   x\n>   y‸\n>   ```\n"),
        ],
    );
}

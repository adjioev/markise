//! ADR 0005 §4.3 (T7): the document caret model — `DocPos` through fragments, moves across
//! fragments, selection — on both text shapers. Positions are source offsets, so the same key
//! script must give the same positions on the epaint path and on the parley path.

use markise_doc::Affinity;
use markise_layout::block::NoImages;

use crate::shaped::{BOTH, Backend, E};

/// The caret offsets visited by repeating `cmd` `n` times.
fn walk(e: &mut E, cmd: &str, n: usize) -> Vec<usize> {
    (0..n)
        .map(|_| {
            e.run(cmd);
            e.caret().offset
        })
        .collect()
}

/// The x of the caret (document coordinates).
fn caret_x(e: &mut E) -> f32 {
    e.caret_rect().expect("caret rect").min.x
}

#[test]
fn t7_arrows_give_the_same_positions_on_both_shapers() {
    let src = "‸Plain **bold** and *it* `code` [link](u) end\n\n- item one\n- item two\n\n## Head\n";
    let mut walks = Vec::new();
    for b in BOTH {
        let mut e = E::at(b, src);
        let mut w = walk(&mut e, "caret.right", 60);
        w.extend(walk(&mut e, "caret.wordLeft", 12));
        w.extend(walk(&mut e, "caret.lineEnd", 1));
        w.extend(walk(&mut e, "caret.lineStart", 1));
        walks.push(w);
    }
    assert_eq!(walks[0], walks[1], "epaint vs parley");
}

#[test]
fn t7_entering_a_styled_span_reveals_markers_without_moving_the_position() {
    for b in BOTH {
        let mut e = E::at(b, "a‸ **bold** b");
        let before = e.rendered_at(0);
        e.run("caret.right");
        // the caret touches the span: its markers show, the source offset is unchanged by that
        assert_eq!(e.caret().offset, 2, "{b:?}");
        let after = e.rendered_at(0);
        assert_ne!(before, after, "{b:?}: the reveal changed the layout");
        assert!(after.contains("**bold**"), "{b:?}: {after}");
        assert!(e.caret_rect().is_some(), "{b:?}");
        e.run("caret.right");
        assert_eq!(e.caret().offset, 3, "{b:?}: revealed markers are stepped through");
    }
}

#[test]
fn t7_empty_paragraph_and_empty_cell_have_a_caret() {
    for b in BOTH {
        let mut e = E::at(b, "one\n\n‸\n\nthree");
        assert!(e.caret_rect().is_some(), "{b:?}: empty paragraph");
        let src = "| a |  |\n|---|---|\n| b |  |\n";
        let mut e = E::new(b, src);
        let cell = src.find("|  |").unwrap() + 2;
        e.set(cell);
        assert!(e.caret_rect().is_some(), "{b:?}: empty cell");
        e.typ("x");
        assert_eq!(e.text(), "| a | x |\n|---|---|\n| b |  |\n", "{b:?}");
    }
}

#[test]
fn t7_cell_to_cell_and_leaving_the_table() {
    for b in BOTH {
        let mut e = E::at(b, "| a‸b | cd |\n|---|---|\n| ef | gh |\n\nafter\n");
        e.run("caret.right");
        e.run("caret.right");
        let cd = e.text().find("cd").unwrap();
        assert_eq!(e.caret().offset, cd, "{b:?}: the next cell's start");
        e.run("caret.down");
        let gh = e.text().find("gh").unwrap();
        assert!((gh..=gh + 2).contains(&e.caret().offset), "{b:?}: the cell below");
        e.run("caret.down");
        let after = e.text().find("after").unwrap();
        assert!((after..=after + 5).contains(&e.caret().offset), "{b:?}: left the table");
        e.run("caret.up");
        assert!(
            (gh..=gh + 2).contains(&e.caret().offset),
            "{b:?}: back into the last row"
        );
    }
}

#[test]
fn t7_code_chunk_boundary_at_line_48() {
    for b in BOTH {
        let lines: Vec<String> = (0..100).map(|i| format!("line{i:03}")).collect();
        let src = format!("```\n{}\n```\n", lines.join("\n"));
        let mut e = E::new(b, &src);
        let l47 = src.find("line047").unwrap();
        let l48 = src.find("line048").unwrap();
        e.set(l47 + 3);
        e.run("caret.down");
        assert_eq!(e.caret().offset, l48 + 3, "{b:?}: down crosses into the next chunk");
        e.run("caret.up");
        assert_eq!(e.caret().offset, l47 + 3, "{b:?}: and back");
        e.set(l47 + 7);
        e.run("caret.right");
        assert_eq!(e.caret().offset, l48, "{b:?}: right at the chunk end");
        e.run("caret.left");
        assert_eq!(e.caret().offset, l47 + 7, "{b:?}");
    }
}

#[test]
fn t7_text_image_text_runs_are_stepped_through() {
    for b in BOTH {
        let src = "‸before ![pic](missing.png) after";
        let mut e = E::at(b, src);
        let w = walk(&mut e, "caret.right", 40);
        assert!(w.windows(2).all(|p| p[0] <= p[1]), "{b:?}: monotonic {w:?}");
        assert_eq!(*w.last().unwrap(), e.text().len(), "{b:?}: reached the end");
        let back = walk(&mut e, "caret.left", 40);
        assert_eq!(*back.last().unwrap(), 0, "{b:?}: and back to the start");
    }
}

#[test]
fn t7_model_rebuild_keeps_the_caret() {
    for b in BOTH {
        let mut e = E::at(b, "one\n\ntw‸o\n\nthree");
        let before = e.caret();
        let doc =
            e.ed.session
                .format()
                .parse(format!("{}\n", e.text()), &Default::default());
        let kind = markise_engine::editor::TxKind::Bulk;
        e.ed.edit(|s| s.replace_doc(std::sync::Arc::from(doc), "Reload", kind, false))
            .unwrap();
        e.frame();
        e.check_model();
        assert_eq!(e.caret().offset, before.offset, "{b:?}");
        assert!(e.caret_rect().is_some(), "{b:?}");
    }
}

#[test]
fn t7_selection_across_an_image_a_table_and_a_code_block() {
    for b in BOTH {
        let src = "⟦start\n\n![pic](missing.png)\n\n| a | b |\n|---|---|\n| c | d |\n\n```\ncode\n```\n\nend⟧\n";
        let mut e = E::at(b, src);
        let range = e.ed.session.selection().primary().range();
        // (the image is not loaded here: without its picture it has no geometry to highlight)
        for what in ["start", "| a", "```", "end"] {
            let at = e.text().find(what).unwrap();
            let i = e.ed.view.model().item_at_offset(at);
            let rects = e.with(|ed, sh| ed.geometry(sh, &NoImages).selection_rects(i, range.clone()));
            assert!(!rects.is_empty(), "{b:?}: {what:?} is highlighted");
        }
    }
}

#[test]
fn t7_goal_x_is_kept_across_an_indented_list() {
    for b in BOTH {
        let src = "a long first line of text\n\n- x\n  - y\n\nanother long line of text";
        let mut e = E::new(b, src);
        e.set(src.find("line").unwrap());
        let x0 = caret_x(&mut e);
        e.run("caret.down");
        e.run("caret.down");
        e.run("caret.down");
        let last = src.rfind("another").unwrap();
        assert!(e.caret().offset > last, "{b:?}: in the last paragraph");
        let x1 = caret_x(&mut e);
        assert!((x1 - x0).abs() < 12.0, "{b:?}: goal x {x0} kept, got {x1}");
    }
}

#[test]
fn t7_wrap_end_affinity_gives_two_caret_places() {
    for b in BOTH {
        let long = "word ".repeat(60);
        let mut e = E::new(b, long.trim_end());
        e.set(0);
        e.run("caret.lineEnd");
        let end = e.caret();
        assert_eq!(end.affinity, Affinity::Upstream, "{b:?}: a row end is upstream");
        let up = e.caret_rect().unwrap();
        let mut down = end;
        down.affinity = Affinity::Downstream;
        e.ed.set_caret(down, false);
        e.frame();
        let dn = e.caret_rect().unwrap();
        assert!(dn.min.y > up.min.y, "{b:?}: downstream is the next row's start");
    }
}

#[test]
fn t7_bidi_boundary_is_stepped_once_per_grapheme() {
    for b in BOTH {
        let src = "‸abc אבג def";
        let mut e = E::at(b, src);
        let n = e.text().chars().count();
        let w = walk(&mut e, "caret.right", n + 2);
        let mut want: Vec<usize> = e.text().char_indices().map(|(i, _)| i).skip(1).collect();
        want.push(e.text().len());
        want.extend([e.text().len(), e.text().len()]);
        assert_eq!(w, want, "{b:?}: logical order, one stop per grapheme");
        if b == Backend::Parley {
            // the run boundary after the Hebrew word: both affinities have a caret place
            let at = e.text().find(" def").unwrap();
            for aff in [Affinity::Upstream, Affinity::Downstream] {
                let mut p = markise_doc::DocPos::new(at);
                p.affinity = aff;
                e.ed.set_caret(p, false);
                e.frame();
                assert!(e.caret_rect().is_some(), "{aff:?}");
            }
        }
    }
}

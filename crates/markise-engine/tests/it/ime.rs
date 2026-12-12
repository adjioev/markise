//! ADR 0005 §4.4 / ADR 0006 §6.3 (T7): IME composition with injected events, on both text
//! shapers. The display is applied to the backend-neutral shaping input, so every scenario must
//! hold on the epaint path and on the parley path.

use markise_engine::editor::ImePhase;

use crate::shaped::{BOTH, E};

#[test]
fn t7_commit_replaces_the_selection_in_one_undo_step() {
    for b in BOTH {
        let mut e = E::at(b, "Say ⟦hello⟧ world");
        e.preedit("か");
        assert_eq!(
            e.rendered_at(0),
            "Say か world",
            "{b:?}: selection hidden, preedit shown"
        );
        assert_eq!(e.text(), "Say hello world", "{b:?}: nothing edited yet");
        e.preedit("");
        assert_eq!(e.ed.session.composition().map(|c| c.phase), Some(ImePhase::Ending));
        assert_eq!(
            e.rendered_at(0),
            "Say  world",
            "{b:?}: clearing keeps the selection hidden"
        );
        e.commit("家");
        assert_eq!(e.shown(), "Say 家‸ world", "{b:?}");
        assert!(e.ed.session.composition().is_none());
        e.run("edit.undo");
        assert_eq!(e.text(), "Say hello world", "{b:?}: the commit is one undo step");
    }
}

#[test]
fn t7_commit_in_the_same_frame_as_the_clearing_preedit() {
    for b in BOTH {
        let mut e = E::at(b, "ab‸c");
        e.preedit("に");
        e.preedit("にほ");
        e.ed.session.ime_preedit("", None);
        e.commit("日本");
        e.end_frame(true);
        assert_eq!(e.shown(), "ab日本‸c", "{b:?}");
        e.typ("x");
        e.run("edit.undo");
        assert_eq!(e.text(), "ab日本c", "{b:?}: typing after the commit is its own step");
    }
}

#[test]
fn t7_a_frame_without_ime_events_after_clearing_cancels() {
    for b in BOTH {
        let mut e = E::at(b, "Say ⟦hello⟧ world");
        e.preedit("か");
        e.preedit("");
        e.end_frame(true);
        assert!(e.ed.session.composition().is_some(), "{b:?}: the clearing frame waits");
        e.end_frame(false);
        assert!(e.ed.session.composition().is_none(), "{b:?}: cancelled");
        assert_eq!(e.shown(), "Say ⟦hello⟧ world", "{b:?}: selection intact");
        assert_eq!(e.rendered_at(0), "Say hello world", "{b:?}: display restored");
        assert!(!e.ed.session.history().can_undo(), "{b:?}: no undo step");
    }
}

#[test]
fn t7_ending_then_a_preedit_resumes() {
    for b in BOTH {
        let mut e = E::at(b, "ab‸c");
        e.preedit("k");
        e.preedit("");
        e.preedit("x");
        let c = e.ed.session.composition().cloned().expect("still composing");
        assert_eq!(c.phase, ImePhase::Composing, "{b:?}");
        assert_eq!(c.anchor.offset, 2, "{b:?}: same anchor");
        assert_eq!(e.rendered_at(0), "abxc", "{b:?}");
        e.end_frame(false);
        assert!(e.ed.session.composition().is_some(), "{b:?}: no cancel while composing");
    }
}

#[test]
fn t7_pointer_press_cancels_after_clearing_and_a_delivered_key_always() {
    for b in BOTH {
        let mut e = E::at(b, "ab‸c");
        e.preedit("k");
        assert!(
            !e.ed.session.ime_pointer_press(),
            "{b:?}: composing keeps the composition"
        );
        e.preedit("");
        assert!(
            e.ed.session.ime_pointer_press(),
            "{b:?}: a press after clearing is the final cancel"
        );
        assert_eq!(e.shown(), "ab‸c", "{b:?}");
        e.preedit("k");
        assert!(
            e.ed.session.ime_key_input(),
            "{b:?}: a delivered key ends a stale composition"
        );
        assert!(e.ed.session.composition().is_none(), "{b:?}");
    }
}

#[test]
fn t7_focus_loss_and_document_switch_cancel_without_an_edit() {
    for b in BOTH {
        let mut e = E::at(b, "Say ⟦hello⟧ world");
        e.preedit("か");
        // focus loss, a mode switch and a document switch all end in a cancel
        assert!(e.ed.session.ime_cancel(), "{b:?}");
        e.frame();
        assert_eq!(e.rendered_at(0), "Say hello world", "{b:?}");
        assert_eq!(e.shown(), "Say ⟦hello⟧ world", "{b:?}");
        // a commit after a cancel types at the selection like any commit without a preedit
        e.commit("家");
        assert_eq!(e.text(), "Say 家 world", "{b:?}");
    }
}

#[test]
fn t7_an_edit_under_the_composition_drops_it() {
    for b in BOTH {
        let mut e = E::at(b, "ab‸c");
        e.preedit("k");
        let doc = e.ed.session.format().parse("reloaded".into(), &Default::default());
        let r = e.ed.edit(|s| {
            s.replace_doc(
                std::sync::Arc::from(doc),
                "Reload",
                markise_engine::editor::TxKind::Bulk,
                false,
            )
        });
        r.expect("reload");
        e.frame();
        assert!(e.ed.session.composition().is_none(), "{b:?}");
        assert_eq!(e.rendered_at(0), "reloaded", "{b:?}");
    }
}

#[test]
fn t7_selection_over_two_paragraphs_and_a_table_cell_is_suppressed_everywhere() {
    for b in BOTH {
        let src = "Alpha ⟦one\n\nBeta two\n\n| h1 | h2 |\n|----|----|\n| ce⟧ll | x |\n";
        let mut e = E::at(b, src);
        let beta = e.text().find("Beta").unwrap();
        let table = e.text().find("| h1").unwrap();
        e.preedit("漢");
        assert_eq!(e.rendered_at(0), "Alpha 漢", "{b:?}: preedit in the first fragment");
        assert_eq!(e.rendered_at(beta), "", "{b:?}: the middle paragraph is hidden");
        let cells = e.fragments_at(table);
        assert!(cells.contains(&"ll".to_string()), "{b:?}: cell rest shown: {cells:?}");
        assert!(
            cells.contains(&"x".to_string()),
            "{b:?}: a cell after the selection: {cells:?}"
        );
        let hidden = ["h1", "h2", "ce"];
        assert!(
            !cells.iter().any(|c| hidden.iter().any(|h| c.contains(h))),
            "{b:?}: {cells:?}"
        );
        e.preedit("");
        e.commit("漢字");
        assert_eq!(e.text(), "Alpha 漢字ll | x |\n", "{b:?}: one edit");
        e.run("edit.undo");
        assert_eq!(e.text(), src.replace(['⟦', '⟧'], ""), "{b:?}: one undo step");
    }
}

#[test]
fn t7_preedit_shows_in_list_items_headings_cells_and_code() {
    for b in BOTH {
        for (src, want) in [
            ("- it‸em\n", "itかem"),
            ("## Hea‸d\n", "Heaかd"),
            ("| a | b |\n|---|---|\n| c‸d | e |\n", "cかd"),
            ("```\nco‸de\n```\n", "coかde"),
        ] {
            let mut e = E::at(b, src);
            let at = e.caret().offset;
            e.preedit("か");
            let frags = e.fragments_at(at);
            assert!(frags.iter().any(|f| f.contains(want)), "{b:?} {src:?}: {frags:?}");
            let pre = e.preedit_caret().expect("preedit caret");
            e.ed.session.ime_cancel();
            e.frame();
            let caret = e.caret_rect().unwrap();
            assert!(pre.min.x > caret.min.x, "{b:?} {src:?}: preedit caret after the anchor");
            assert!(
                (pre.center().y - caret.center().y).abs() < 2.0,
                "{b:?} {src:?}: same row"
            );
        }
    }
}

#[test]
fn t7_preedit_caret_follows_the_active_range() {
    for b in BOTH {
        let mut e = E::at(b, "ab‸c");
        e.ed.session.ime_preedit("にほん", Some(0..1));
        e.frame();
        let first = e.preedit_caret().unwrap();
        e.ed.session.ime_preedit("にほん", None);
        e.frame();
        let end = e.preedit_caret().unwrap();
        assert!(
            end.min.x > first.min.x,
            "{b:?}: the caret sits at the end of the active range"
        );
    }
}

#[test]
fn t7_empty_paragraph_has_no_fragment_for_the_preedit_but_commits() {
    for b in BOTH {
        let mut e = E::at(b, "one\n\n‸\n\nthree");
        e.preedit("あ");
        assert!(e.preedit_caret().is_none(), "{b:?}: the UI draws it at the caret");
        e.preedit("");
        e.commit("あ");
        assert!(e.text().contains("あ"), "{b:?}: {:?}", e.text());
    }
}

#[test]
fn t7_composition_does_not_change_the_layout_of_other_items() {
    for b in BOTH {
        let mut e = E::at(b, "first\n\nse‸cond\n\nthird");
        let third = e.text().find("third").unwrap();
        let before = e.with(|ed, _| ed.view.cache_key(ed.view.model().item_at_offset(third)));
        e.preedit("か");
        let after = e.with(|ed, _| ed.view.cache_key(ed.view.model().item_at_offset(third)));
        assert_eq!(before, after, "{b:?}: only touched items are re-keyed");
    }
}

/// Codex review of #280 (P2): a composition at the virtual paragraph after a block shows there
/// (drawn at the virtual caret), not spliced into the block before it.
#[test]
fn t7_r1_preedit_at_the_virtual_paragraph_is_not_spliced_into_the_block_before() {
    for b in BOTH {
        let mut e = E::new(b, "Hello");
        e.ed.set_caret(markise_doc::DocPos::with_virt(5, 1), false);
        e.frame();
        let virt = e.caret_rect().expect("virtual caret");
        e.preedit("かな");
        assert_eq!(e.rendered_at(0), "Hello", "{b:?}: the paragraph before is unchanged");
        assert!(
            e.preedit_caret().is_none(),
            "{b:?}: no fragment shows it: the view draws it at the caret"
        );
        let caret = e.caret_rect().expect("caret");
        assert!(
            (caret.min.y - virt.min.y).abs() < 1.0,
            "{b:?}: the caret stays on the virtual row"
        );
        e.preedit("");
        e.commit("かな");
        assert_eq!(e.text(), "Hello\n\nかな", "{b:?}: committed as a new paragraph");
    }
}

/// Codex review of #280, round 2 (P2): following the caret while composing follows the preedit,
/// not the end of a long replaced selection.
#[test]
fn t7_r2_scrolling_follows_the_preedit_not_the_selection_end() {
    for b in BOTH {
        let paras: Vec<String> = (0..200).map(|i| format!("paragraph {i}")).collect();
        let text = paras.join("\n\n");
        let mut e = E::new(b, &text);
        let end = text.rfind("paragraph").unwrap();
        e.ed.set_selection(markise_doc::Selection::range(3, end));
        let vh = 400.0;
        e.with(|ed, sh| ed.scroll_to_caret(vh, sh, &markise_layout::block::NoImages));
        e.frame();
        e.preedit("かな");
        e.with(|ed, sh| ed.scroll_to_caret(vh, sh, &markise_layout::block::NoImages));
        e.frame();
        let pre = e.preedit_caret().expect("preedit caret");
        let top = e.ed.view.scroll_y() as f32;
        assert!(
            pre.min.y >= top && pre.max.y <= top + vh,
            "{b:?}: preedit at y {} is on screen (scroll {top})",
            pre.min.y
        );
    }
}

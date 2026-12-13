//! ADR 0005 §4.5 (T8): the document surface as accessible text — AccessKit tree tests through
//! kittest (which turns AccessKit on), the real app, each on both shapers. The tree is read
//! with AccessKit's own consumer (the library the platform adapters use), so the text, lines,
//! words, selection and bounds checked here are what a screen reader is given.

use crate::common;

use std::path::PathBuf;
use std::time::Instant;

use egui::accesskit::{Action, ActionData, ActionRequest, Role, TreeId};
use egui::{Event, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{AccessKitNode, NodeT, Queryable};
use markise_ui_egui::{AppOptions, MarkiseApp, TextBackend};

const BACKENDS: [TextBackend; 2] = [TextBackend::Epaint, TextBackend::Parley];

type H = Harness<'static, MarkiseApp>;

fn open(name: &str, src: &str, backend: TextBackend) -> H {
    let dir = std::env::temp_dir().join(format!("markise-a11y-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p: PathBuf = dir.join("t.md");
    std::fs::write(&p, src).unwrap();
    let app = MarkiseApp::new(AppOptions {
        open: vec![p],
        text_backend: backend,
        ..common::no_watch()
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000.0, 700.0))
        .allow_missing_glyphs()
        .build_ui_state(|ui, app: &mut MarkiseApp| app.ui(ui), app);
    let t = Instant::now();
    while h.state().model().is_none() || h.state().is_loading() {
        assert!(t.elapsed() < common::HANG_GUARD, "load");
        h.step();
    }
    focus_doc(&mut h);
    h
}

/// Clicks into the document and puts the caret at its start.
fn focus_doc(h: &mut H) {
    let p = egui::pos2(600.0, 200.0);
    h.hover_at(p);
    h.drag_at(p);
    h.step();
    h.drop_at(p);
    h.step();
    let (m, k) = if cfg!(target_os = "macos") {
        (Modifiers::MAC_CMD | Modifiers::COMMAND, Key::ArrowUp)
    } else {
        (Modifiers::CTRL | Modifiers::COMMAND, Key::Home)
    };
    h.key_press_modifiers(m, k);
    h.step();
    h.step();
}

fn key(h: &mut H, k: Key) {
    h.key_press(k);
    h.step();
    h.step();
}

/// The surface's node (the editable document).
fn doc(h: &H) -> AccessKitNode<'_> {
    h.get_by_role_and_label(Role::MultilineTextInput, "Document")
        .accesskit_node()
}

/// The whole exposed text.
fn text(h: &H) -> String {
    let d = doc(h);
    assert!(d.supports_text_ranges(), "the document exposes text ranges");
    d.document_range().text()
}

/// The selection as (anchor, focus) global character indices of the exposed text.
fn selection(h: &H) -> (usize, usize) {
    let d = doc(h);
    let a = d.text_selection_anchor().expect("anchor").to_global_usv_index();
    let f = d.text_selection_focus().expect("focus").to_global_usv_index();
    (a, f)
}

fn selected(h: &H) -> String {
    doc(h).text_selection().expect("selection").text()
}

fn caret(h: &mut H) -> egui::Rect {
    h.state_mut().viewer().unwrap().caret_screen.expect("caret drawn")
}

/// What an assistive technology sends to select exposed characters `a..b` (global indices).
fn set_selection(h: &mut H, a: usize, b: usize) {
    let (target, sel) = {
        let d = doc(h);
        let mut r = d.text_position_from_global_usv_index(a).unwrap().to_degenerate_range();
        r.set_end(d.text_position_from_global_usv_index(b).unwrap());
        (d.locate().0, r.to_text_selection())
    };
    h.event(Event::AccessKitActionRequest(ActionRequest {
        action: Action::SetTextSelection,
        target_tree: TreeId::ROOT,
        target_node: target,
        data: Some(ActionData::SetTextSelection(sel)),
    }));
    h.step();
    h.step();
}

const RICH: &str = "# Title\n\nHello **bold** world and [a link](https://example.org).\n\n- one\n- two\n\n\
                    > quote\n\n| a | b |\n|---|---|\n| c | d |\n\n```\ncode\n```\n\nEnd.\n";

#[test]
fn t8_document_text_and_block_roles() {
    for b in BACKENDS {
        let mut h = open("roles", RICH, b);
        // the caret away from the blocks checked (their markers stay hidden)
        let (m, k) = if cfg!(target_os = "macos") {
            (Modifiers::MAC_CMD | Modifiers::COMMAND, Key::ArrowDown)
        } else {
            (Modifiers::CTRL | Modifiers::COMMAND, Key::End)
        };
        h.key_press_modifiers(m, k);
        h.step();
        h.step();
        let t = text(&h);
        for want in [
            "Title\n",
            "Hello bold world and a link.\n",
            "one\n",
            "two\n",
            "quote\n",
            "a\nb\nc\nd\n",
            "code\n",
            "End.\n",
        ] {
            assert!(t.contains(want), "{b:?}: {want:?} in {t:?}");
        }
        let heading = h.get_by_role(Role::Heading).accesskit_node();
        assert_eq!(heading.level(), Some(1), "{b:?}");
        assert_eq!(h.query_all_by_role(Role::ListItem).count(), 2, "{b:?}");
        assert_eq!(h.query_all_by_role(Role::Blockquote).count(), 1, "{b:?}");
        assert_eq!(h.query_all_by_role(Role::Code).count(), 1, "{b:?}");
        let link = h.get_by_role(Role::Link).accesskit_node();
        assert_eq!(link.url(), Some("https://example.org"), "{b:?}");
        assert_eq!(h.query_all_by_role(Role::Row).count(), 2, "{b:?}");
        assert_eq!(h.query_all_by_role(Role::ColumnHeader).count(), 2, "{b:?}");
        let cells: Vec<_> = h.query_all_by_role(Role::Cell).map(|n| n.accesskit_node()).collect();
        assert_eq!(cells.len(), 2, "{b:?}");
        assert_eq!(
            cells[1].data().column_index(),
            Some(1),
            "{b:?}: table navigation knows the column"
        );
    }
}

#[test]
fn t8_caret_and_selection_follow_editing() {
    for b in BACKENDS {
        let mut h = open("caret", "Hello world\n\nSecond line\n", b);
        key(&mut h, Key::End);
        assert_eq!(selection(&h), (11, 11), "{b:?}: the caret at the end of the line");
        assert!(
            doc(&h).text_selection_focus().unwrap().is_paragraph_separator(),
            "{b:?}"
        );
        for _ in 0..5 {
            h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowLeft);
        }
        h.step();
        h.step();
        assert_eq!(selected(&h), "world", "{b:?}: Shift+← selects");
        h.event(Event::Text("there".into()));
        h.step();
        h.step();
        assert!(text(&h).starts_with("Hello there\n"), "{b:?}: {:?}", text(&h));
        assert_eq!(selection(&h), (11, 11), "{b:?}: the caret after the typed text");
        key(&mut h, Key::ArrowDown);
        let (_, f) = selection(&h);
        assert!(f >= 12, "{b:?}: the caret moved to the second paragraph ({f})");
    }
}

#[test]
fn t8_assistive_technology_sets_the_selection() {
    for b in BACKENDS {
        let mut h = open("set-sel", "Hello world\n\nSecond line\n", b);
        set_selection(&mut h, 6, 11);
        let sel = h.state_mut().viewer().unwrap().ed.session.selection().primary();
        assert_eq!(sel.range(), 6..11, "{b:?}: the editor selected what was asked");
        assert_eq!(selected(&h), "world", "{b:?}");
        // a caret in the second paragraph (source offset 13 + 7)
        set_selection(&mut h, 19, 19);
        let sel = h.state_mut().viewer().unwrap().ed.session.selection().primary();
        assert_eq!(sel.range(), 20..20, "{b:?}");
    }
}

#[test]
fn t8_character_bounds_match_the_painted_caret() {
    for b in BACKENDS {
        let mut h = open("bounds", "Hello world, a line of text\n", b);
        for _ in 0..6 {
            key(&mut h, Key::ArrowRight);
        }
        let c = caret(&mut h);
        let boxes = {
            let d = doc(&h);
            let mut r = d.text_position_from_global_usv_index(6).unwrap().to_degenerate_range();
            r.set_end(d.text_position_from_global_usv_index(11).unwrap());
            r.bounding_boxes()
        };
        assert_eq!(boxes.len(), 1, "{b:?}: one line");
        let r = boxes[0];
        assert!(
            (r.x0 as f32 - c.center().x).abs() < 2.0,
            "{b:?}: {r:?} starts at the caret {c:?}"
        );
        assert!(r.x1 > r.x0 + 10.0, "{b:?}: {r:?}");
        assert!(
            r.y0 as f32 <= c.center().y && c.center().y <= r.y1 as f32,
            "{b:?}: {r:?} {c:?}"
        );
    }
}

#[test]
fn t8_words_and_lines() {
    for b in BACKENDS {
        let h = open("words", "alpha beta gamma\n", b);
        let d = doc(&h);
        let start = d.document_start();
        let w = start.forward_to_word_end();
        let mut r = start.to_degenerate_range();
        r.set_end(w);
        assert_eq!(r.text().trim_end(), "alpha", "{b:?}");
        let line = d.line_range_from_index(0).expect("first line");
        assert_eq!(line.text(), "alpha beta gamma\n", "{b:?}");
    }
}

#[test]
fn t8_ime_preedit_is_exposed_with_the_ime_caret() {
    for b in BACKENDS {
        let mut h = open("ime", "Hello\n", b);
        key(&mut h, Key::End);
        h.event(Event::Ime(egui::ImeEvent::Preedit {
            text: "か".into(),
            active_range_chars: None,
        }));
        h.step();
        h.step();
        assert!(text(&h).starts_with("Helloか\n"), "{b:?}: {:?}", text(&h));
        assert_eq!(
            selection(&h),
            (6, 6),
            "{b:?}: the caret at the IME caret, after the preedit"
        );
        h.event(Event::Ime(egui::ImeEvent::Preedit {
            text: String::new(),
            active_range_chars: None,
        }));
        h.event(Event::Ime(egui::ImeEvent::Commit("家".into())));
        h.step();
        h.step();
        assert!(text(&h).starts_with("Hello家\n"), "{b:?}");
        assert_eq!(selection(&h), (6, 6), "{b:?}");
    }
}

#[test]
fn t8_large_document_exposes_only_the_laid_out_items() {
    let src: String = (0..3000)
        .map(|i| format!("Paragraph number {i} with some words.\n\n"))
        .collect();
    for b in BACKENDS {
        let h = open("large", &src, b);
        let runs = h.query_all_by_role(Role::Paragraph).count();
        assert!(runs > 5 && runs < 200, "{b:?}: {runs} paragraphs exposed");
        let t = text(&h);
        assert!(t.starts_with("Paragraph number 0 "), "{b:?}");
        assert!(
            !t.contains("Paragraph number 2999 "),
            "{b:?}: far items are not exposed"
        );
    }
}

// ---- Codex review of #281, round 1

fn request(h: &mut H, target: egui::accesskit::NodeId, action: Action) {
    h.event(Event::AccessKitActionRequest(ActionRequest {
        action,
        target_tree: TreeId::ROOT,
        target_node: target,
        data: None,
    }));
    h.step();
    h.step();
}

fn scroll_y(h: &mut H) -> f64 {
    h.state_mut().viewer().unwrap().ed.view.scroll_y()
}

fn preedit(h: &mut H, s: &str) {
    h.event(Event::Ime(egui::ImeEvent::Preedit {
        text: s.into(),
        active_range_chars: None,
    }));
    h.step();
    h.step();
}

/// P2: the advertised ScrollDown / ScrollUp reach the document (egui's own scroll handling of
/// the surface widget must not take them first).
#[test]
fn t8_r1_scroll_actions_page_the_document() {
    let src: String = (0..400).map(|i| format!("Paragraph {i}.\n\n")).collect();
    for b in BACKENDS {
        let mut h = open("scroll", &src, b);
        let target = doc(&h).locate().0;
        request(&mut h, target, Action::ScrollDown);
        let y = scroll_y(&mut h);
        assert!(y > 100.0, "{b:?}: ScrollDown paged ({y})");
        request(&mut h, target, Action::ScrollUp);
        assert!(scroll_y(&mut h) < y, "{b:?}: ScrollUp");
    }
}

/// P2: text runs and block nodes advertise ScrollIntoView, and it scrolls an exposed item that
/// is outside the viewport into view.
#[test]
fn t8_r1_text_nodes_offer_scroll_into_view() {
    let src: String = (0..400).map(|i| format!("Paragraph {i}.\n\n")).collect();
    for b in BACKENDS {
        let mut h = open("into-view", &src, b);
        let runs: Vec<_> = h.query_all_by_role(Role::TextRun).map(|n| n.accesskit_node()).collect();
        assert!(!runs.is_empty(), "{b:?}");
        for n in &runs {
            assert!(
                n.data().supports_action(Action::ScrollIntoView),
                "{b:?}: run {:?}",
                n.value()
            );
        }
        let paragraph = h.get_all_by_role(Role::Paragraph).next().unwrap().accesskit_node();
        assert!(paragraph.data().supports_action(Action::ScrollIntoView), "{b:?}");
        // the caret's item stays exposed when the document scrolls away from it
        let first = runs[0].locate().0;
        let target = doc(&h).locate().0;
        for _ in 0..4 {
            request(&mut h, target, Action::ScrollDown);
        }
        let away = scroll_y(&mut h);
        assert!(away > 500.0, "{b:?}: {away}");
        assert!(
            text(&h).starts_with("Paragraph 0.\n"),
            "{b:?}: the caret's item is still exposed"
        );
        request(&mut h, first, Action::ScrollIntoView);
        assert!(scroll_y(&mut h) < away, "{b:?}: scrolled back to it");
    }
}

/// P2: a selection an assistive technology sets during a composition ends the composition
/// first; a commit the IME sends afterwards goes to the new place, not the old anchor.
#[test]
fn t8_r1_selection_from_an_assistive_technology_ends_a_composition() {
    for b in BACKENDS {
        let mut h = open("ime-at", "Hello world\n", b);
        key(&mut h, Key::End);
        preedit(&mut h, "か");
        set_selection(&mut h, 0, 0);
        assert!(
            h.state_mut().viewer().unwrap().ed.session.composition().is_none(),
            "{b:?}"
        );
        h.event(Event::Ime(egui::ImeEvent::Commit("家".into())));
        h.step();
        h.step();
        assert_eq!(h.state().document_text().unwrap(), "家Hello world\n", "{b:?}");
    }
}

/// P2: a preedit that replaces a whole plain paragraph (its fragment maps only the preedit)
/// and a preedit in an empty paragraph (drawn as an overlay) are exposed, with the caret.
#[test]
fn t8_r1_preedit_over_a_whole_paragraph_and_in_an_empty_one_is_exposed() {
    for b in BACKENDS {
        let mut h = open("ime-whole", "Hello\n\nSecond\n", b);
        key(&mut h, Key::End);
        h.key_press_modifiers(Modifiers::SHIFT, Key::Home);
        h.step();
        preedit(&mut h, "かな");
        assert!(text(&h).starts_with("かな\n"), "{b:?}: {:?}", text(&h));
        assert_eq!(selection(&h), (2, 2), "{b:?}: the caret after the preedit");

        let mut h = open("ime-empty", "Hello\n", b);
        key(&mut h, Key::End);
        key(&mut h, Key::Enter);
        preedit(&mut h, "かな");
        assert!(text(&h).starts_with("Hello\nかな\n"), "{b:?}: {:?}", text(&h));
        assert_eq!(selection(&h), (8, 8), "{b:?}: the caret after the overlay's preedit");
    }
}

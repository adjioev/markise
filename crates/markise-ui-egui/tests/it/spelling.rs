//! Spelling in the real app (ADR 0028), with a word-list dictionary instead of the system's:
//! squiggles under misspelled prose words only, not under the word being typed; the right-click
//! menu's suggestions, Add to Dictionary and Ignore; Source Mode; the document's language and
//! other scripts; the setting.

use crate::common;

use std::path::PathBuf;

use egui::{Event, Key, Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use markise_doc::Selection;
use markise_ui_egui::prefs::Change;
use markise_ui_egui::spelling::{Flagged, WordList};
use markise_ui_egui::{AppOptions, MarkiseApp, ViewMode};

type H = Harness<'static, MarkiseApp>;

const WORDS: &[&str] = &["hello", "world", "here", "and", "some", "text"];

fn open(name: &str, text: &str, list: WordList) -> H {
    let d = std::env::temp_dir().join(format!("markise-spell-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let f: PathBuf = d.join("doc.md");
    std::fs::write(&f, text).unwrap();
    let app = MarkiseApp::new(AppOptions {
        open: vec![f],
        spelling: Some(list.factory()),
        ..common::no_watch()
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000.0, 700.0))
        .allow_missing_glyphs()
        .build_ui_state(|ui, app: &mut MarkiseApp| app.ui(ui), app);
    common::wait_until(&mut h, "load", |a| a.model().is_some() && !a.is_loading());
    h
}

fn english() -> WordList {
    WordList::new("en-US", WORDS)
}

fn words(f: &[Flagged]) -> Vec<&str> {
    f.iter().map(|f| f.word.as_str()).collect()
}

/// Steps until the view flagged `n` words (results come from the spell thread).
fn flagged(h: &mut H, source: bool, n: usize) -> (Vec<Flagged>, Vec<egui::Rect>) {
    common::wait_until(h, "spelling results", |a| a.flagged_words(source).0.len() == n);
    h.state().flagged_words(source)
}

fn right_click(h: &mut H, p: Pos2) {
    h.hover_at(p);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(Event::PointerButton {
            pos: p,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::default(),
        });
        h.step();
    }
    h.run_steps(2);
}

fn text(h: &H) -> String {
    h.state().document_text().unwrap()
}

fn typ(h: &mut H, s: &str) {
    for c in s.chars() {
        h.event(Event::Text(c.to_string()));
        h.step();
    }
}

#[test]
fn prose_words_are_flagged_and_code_names_and_addresses_are_not() {
    let src = "# Hedding\n\nSome wrld `wrld` $wrld$ [[wrld]] #wrld https://wrld.example and <b>wrld</b>.\n";
    let mut h = open("prose", src, english());
    let (f, boxes) = flagged(&mut h, false, 3);
    assert_eq!(words(&f), ["Hedding", "wrld", "wrld"], "{f:?}");
    let first = src.find("wrld").unwrap();
    assert_eq!(f[1].range, first..first + 4);
    assert_eq!(
        f[2].range.start,
        src.find("<b>wrld").unwrap() + 3,
        "text between HTML tags is prose"
    );
    assert_eq!(boxes.len(), 3, "one squiggle per word");
}

#[test]
fn the_word_being_typed_is_flagged_once_it_is_left() {
    let mut h = open("typing", "Hello\n", english());
    {
        let v = h.state_mut().viewer().unwrap();
        v.ed.edit(|s| s.set_selection(Selection::range(5, 5)));
        v.request_refocus();
    }
    h.run_steps(2);
    typ(&mut h, " wrld");
    common::settle(&mut h);
    assert!(
        h.state().flagged_words(false).0.is_empty(),
        "not while the caret ends it"
    );
    typ(&mut h, " ");
    let (f, _) = flagged(&mut h, false, 1);
    assert_eq!(words(&f), ["wrld"]);
}

#[test]
fn a_suggestion_replaces_the_word_as_one_undo_step() {
    let mut h = open("suggest", "Hello wrold here\n", english());
    let (_, boxes) = flagged(&mut h, false, 1);
    right_click(&mut h, boxes[0].center());
    common::wait_for_label(&mut h, "world");
    assert!(h.query_by_label("Add to Dictionary").is_some());
    h.get_by_label("world").click();
    h.run_steps(3);
    assert_eq!(text(&h), "Hello world here\n");
    flagged(&mut h, false, 0);
    let z = Modifiers {
        command: true,
        mac_cmd: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        ..Default::default()
    };
    h.key_press_modifiers(z, Key::Z);
    h.run_steps(3);
    assert_eq!(text(&h), "Hello wrold here\n", "one undo brings the word back");
}

#[test]
fn add_to_dictionary_and_ignore_take_the_word_out_everywhere() {
    let mut h = open("accept", "Hello wrld zorp\n\nwrld again\n", english());
    let (f, boxes) = flagged(&mut h, false, 4);
    assert_eq!(words(&f), ["wrld", "zorp", "wrld", "again"]);
    right_click(&mut h, boxes[0].center());
    common::wait_for_label(&mut h, "Ignore");
    h.get_by_label("Ignore").click();
    let (f, boxes) = flagged(&mut h, false, 2);
    assert_eq!(words(&f), ["zorp", "again"], "both copies are ignored");
    right_click(&mut h, boxes[0].center());
    common::wait_for_label(&mut h, "Add to Dictionary");
    h.get_by_label("Add to Dictionary").click();
    let (f, _) = flagged(&mut h, false, 1);
    assert_eq!(words(&f), ["again"]);
    assert_eq!(text(&h), "Hello wrld zorp\n\nwrld again\n", "the text is unchanged");
}

#[test]
fn source_mode_flags_the_same_words_and_its_menu_replaces_them() {
    let mut h = open("source", "Hello **wrold** `wrold`\n", english());
    flagged(&mut h, false, 1);
    h.state_mut().set_view_mode(ViewMode::Source);
    h.run_steps(2);
    let (f, boxes) = flagged(&mut h, true, 1);
    assert_eq!(f[0].range, 8..13, "inside the markers, not the code span");
    right_click(&mut h, boxes[0].center());
    common::wait_for_label(&mut h, "world");
    h.get_by_label("world").click();
    h.run_steps(3);
    assert_eq!(text(&h), "Hello **world** `wrold`\n");
}

#[test]
fn the_document_language_picks_the_dictionary_and_other_scripts_pass() {
    let src = "---\nlang: ru\nzorp: x\n---\nпривет мирр hello\n";
    let mut h = open("lang", src, WordList::new("ru", &["привет"]));
    let (f, _) = flagged(&mut h, false, 1);
    assert_eq!(words(&f), ["мирр"], "Latin words and the front matter are left alone");
}

#[test]
fn switching_spelling_off_removes_the_squiggles() {
    let mut h = open("off", "Hello wrld\n", english());
    flagged(&mut h, false, 1);
    let ctx = h.ctx.clone();
    let e = markise_engine::settings::EditingSettings {
        spellcheck: false,
        ..Default::default()
    };
    h.state_mut().apply_preference(&ctx, Change::Editing(e));
    h.run_steps(2);
    let (f, boxes) = h.state().flagged_words(false);
    assert!(f.is_empty() && boxes.is_empty());
}

//! Spelling in the real app (ADR 0028), with a word-list dictionary instead of the system's:
//! squiggles under misspelled prose words only, not under the word being typed; the right-click
//! menu's suggestions, Add to Dictionary and Ignore; Source Mode; the document's language, the
//! dictionary of each word's script and lazy loading; the setting.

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
    open_sized(name, text, list, 700.0)
}

fn open_sized(name: &str, text: &str, list: WordList, height: f32) -> H {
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
        .with_size(egui::vec2(1000.0, height))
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
    let t = std::time::Instant::now();
    while h.state().flagged_words(source).0.len() != n {
        let now = h.state().flagged_words(source).0;
        assert!(
            t.elapsed() < common::HANG_GUARD,
            "waiting for {n} flagged words, have {now:?}"
        );
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.step();
    h.state().flagged_words(source)
}

/// A point inside a word's box, away from its ends (a click there puts the caret in the word).
fn inside(r: egui::Rect) -> Pos2 {
    egui::pos2(r.left() + r.width() * 0.4, r.center().y)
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
    // a caret moved back to the word's end (no typing) does not hide it
    {
        let v = h.state_mut().viewer().unwrap();
        v.ed.edit(|s| s.set_selection(Selection::range(10, 10)));
    }
    common::settle(&mut h);
    assert_eq!(words(&h.state().flagged_words(false).0), ["wrld"]);
}

#[test]
fn a_suggestion_replaces_the_word_as_one_undo_step() {
    let mut h = open("suggest", "Hello wrold here\n", english());
    let (_, boxes) = flagged(&mut h, false, 1);
    right_click(&mut h, inside(boxes[0]));
    common::wait_for_label(&mut h, "world");
    assert!(h.query_by_label("Add to Dictionary").is_some());
    h.get_by_label("world").click();
    h.run_steps(3);
    assert_eq!(text(&h), "Hello world here\n");
    flagged(&mut h, false, 0);
    // typing right after the correction is a step of its own
    typ(&mut h, "s");
    assert_eq!(text(&h), "Hello worlds here\n");
    let z = Modifiers {
        command: true,
        mac_cmd: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        ..Default::default()
    };
    h.key_press_modifiers(z, Key::Z);
    h.run_steps(3);
    assert_eq!(text(&h), "Hello world here\n", "undo takes back the typing only");
    h.key_press_modifiers(z, Key::Z);
    h.run_steps(3);
    assert_eq!(text(&h), "Hello wrold here\n", "one more undo brings the word back");
}

#[test]
fn add_to_dictionary_and_ignore_take_the_word_out_everywhere() {
    let mut h = open("accept", "Hello wrld zorp\n\nwrld again\n", english());
    let (f, boxes) = flagged(&mut h, false, 4);
    assert_eq!(words(&f), ["wrld", "zorp", "wrld", "again"]);
    right_click(&mut h, inside(boxes[0]));
    common::wait_for_label(&mut h, "Ignore");
    h.get_by_label("Ignore").click();
    let (f, boxes) = flagged(&mut h, false, 2);
    assert_eq!(words(&f), ["zorp", "again"], "both copies are ignored");
    right_click(&mut h, inside(boxes[0]));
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
    right_click(&mut h, inside(boxes[0]));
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
    assert_eq!(
        words(&f),
        ["мирр"],
        "no English dictionary: Latin words pass; the front matter is never checked"
    );
}

fn bilingual() -> WordList {
    WordList::new("en-US", WORDS)
        .and("ru", &["привет", "мир", "мира", "и"])
        .and("uk", &["привіт", "світ"])
}

/// No `lang` (and no preferred languages: word lists ignore the machine's): Latin words are
/// checked in English, Cyrillic ones in Russian, and a Russian word's menu offers Russian
/// corrections.
#[test]
fn a_mixed_paragraph_is_checked_in_english_and_russian() {
    let mut h = open("mixed", "Hello wrld и привет мирр here\n", bilingual());
    let (f, boxes) = flagged(&mut h, false, 2);
    assert_eq!(words(&f), ["wrld", "мирр"]);
    right_click(&mut h, inside(boxes[1]));
    common::wait_for_label(&mut h, "мира");
    assert!(
        h.query_by_label("here").is_none(),
        "no English suggestion for a Russian word"
    );
    h.get_by_label("мира").click();
    h.run_steps(3);
    assert_eq!(text(&h), "Hello wrld и привет мира here\n");
}

#[test]
fn the_document_language_stays_primary_for_its_script() {
    let src = "---\nlang: uk\n---\nпривіт привет wrld\n";
    let mut h = open("primary", src, bilingual());
    let (f, _) = flagged(&mut h, false, 2);
    assert_eq!(words(&f), ["привет", "wrld"], "Cyrillic in Ukrainian, Latin in English");
}

#[test]
fn a_script_without_a_dictionary_is_not_flagged() {
    let mut h = open("greek", "Hello γεια σου wrld\n", bilingual());
    let (f, _) = flagged(&mut h, false, 1);
    assert_eq!(words(&f), ["wrld"]);
}

/// A word list that records the dictionaries the spell thread resolved (loaded).
struct Recording {
    list: WordList,
    loaded: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl markise_spell::Backend for Recording {
    fn resolve(&mut self, tag: &str) -> Option<String> {
        let d = self.list.resolve(tag)?;
        self.loaded.lock().unwrap().push(d.clone());
        Some(d)
    }
    fn check(&mut self, lang: &str, word: &str) -> bool {
        self.list.check(lang, word)
    }
    fn suggest(&mut self, lang: &str, word: &str) -> Vec<String> {
        self.list.suggest(lang, word)
    }
    fn preferred_languages(&mut self) -> Vec<String> {
        self.list.preferred_languages()
    }
}

/// A Russian paragraph far below the screen loads no Russian dictionary.
#[test]
fn a_script_off_screen_loads_no_dictionary() {
    let mut src = "hello wrld\n\n".repeat(200);
    src.push_str("привет мирр\n");
    let d = std::env::temp_dir().join(format!("markise-spell-lazy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let f = d.join("doc.md");
    std::fs::write(&f, &src).unwrap();
    let loaded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let l = loaded.clone();
    let factory: markise_spell::BackendFactory = std::sync::Arc::new(move || {
        Box::new(Recording {
            list: bilingual(),
            loaded: l.clone(),
        })
    });
    let app = MarkiseApp::new(AppOptions {
        open: vec![f],
        spelling: Some(factory),
        ..common::no_watch()
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000.0, 700.0))
        .allow_missing_glyphs()
        .build_ui_state(|ui, app: &mut MarkiseApp| app.ui(ui), app);
    common::wait_until(&mut h, "load", |a| a.model().is_some() && !a.is_loading());
    common::wait_until(&mut h, "spelling results", |a| !a.flagged_words(false).0.is_empty());
    common::settle(&mut h);
    let got = loaded.lock().unwrap().clone();
    assert!(!got.is_empty(), "English was loaded");
    assert!(got.iter().all(|d| d == "en-US"), "only English: {got:?}");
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

/// A segment of a long paragraph flags only the words of its own lines: no word twice, none
/// outside the visible segments' text.
#[test]
fn segments_of_a_long_paragraph_flag_their_own_words_once() {
    let src: String = (0..300).map(|i| format!("hello wrld{}\n", "z".repeat(i % 3))).collect();
    let mut h = open("segments", &src, english());
    common::wait_until(&mut h, "spelling results", |a| !a.flagged_words(false).0.is_empty());
    common::settle(&mut h);
    let (f, _) = h.state().flagged_words(false);
    let mut ranges: Vec<_> = f.iter().map(|f| f.range.clone()).collect();
    let n = ranges.len();
    ranges.sort_by_key(|r| r.start);
    ranges.dedup();
    assert_eq!(ranges.len(), n, "a word flagged by several segments");
    assert!(n < 200, "only the visible segments' words: {n}");
}

/// The same text turned into code by a fence above (no line added: the same source chunks)
/// loses its flags; the cached result of the prose is not reused.
#[test]
fn text_turned_into_code_by_a_fence_above_is_not_flagged() {
    let mut src = "hello\n".repeat(80);
    src.push_str("wrld here\n");
    src.push_str(&"hello\n".repeat(10));
    let mut h = open_sized("fence", &src, english(), 2400.0);
    h.state_mut().set_view_mode(ViewMode::Source);
    h.run_steps(2);
    let (f, _) = flagged(&mut h, true, 1);
    assert_eq!(words(&f), ["wrld"]);
    // line 10 `hello` becomes an opening fence of the same length
    let at = 10 * "hello\n".len();
    let patches = markise_doc::PatchSet::single(at..at + 5, "```xx");
    let v = h.state_mut().viewer().unwrap();
    v.ed.edit(|s| s.apply_external(&patches, "Edit", false)).unwrap();
    flagged(&mut h, true, 0);
}

/// Words in a folded section (issue #291) get no squiggle and no menu, in the rendered view and
/// in Source Code Mode; the words in sight keep theirs.
#[test]
fn folded_sections_show_no_squiggles() {
    let src = "# Hello\n\nhello wrld\n\n## Here\n\nzorp here\n\n## Text\n\nsome text\n";
    let mut h = open("fold", src, english());
    let (f, _) = flagged(&mut h, false, 2);
    assert_eq!(words(&f), ["wrld", "zorp"]);
    {
        let v = h.state_mut().viewer().unwrap();
        v.ed.set_selection(Selection::caret(src.find("zorp").unwrap()));
        v.ed.refresh_focus();
    }
    common::run(&mut h);
    let ctx = h.ctx.clone();
    let fold = markise_ui_egui::menu::MenuAction::Command("view.fold");
    h.state_mut().menu_action(&ctx, &fold);
    let (f, boxes) = flagged(&mut h, false, 1);
    assert_eq!(words(&f), ["wrld"]);
    assert_eq!(boxes.len(), 1);
    h.state_mut().set_view_mode(ViewMode::Source);
    common::run(&mut h);
    let (f, boxes) = flagged(&mut h, true, 1);
    assert_eq!(words(&f), ["wrld"], "the folded line is neither drawn nor offered");
    assert_eq!(boxes.len(), 1);
}

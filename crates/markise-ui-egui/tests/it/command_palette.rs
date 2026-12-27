//! Command palette (issue #289): ⇧⌘P / Ctrl+Shift+P lists every menu command once with its
//! shortcut, searches like Quick Open (fuzzy, transliterated, other keyboard layout), shows
//! disabled commands disabled, runs the chosen one like its menu item, lists recently run
//! commands first, and is reachable from Quick Open by typing `>`. Read through AccessKit.

use crate::common;

use std::path::PathBuf;

use common::wait_until;
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use markise_ui_egui::menu::{MenuAction, shortcut_text};
use markise_ui_egui::palette::{Command, PALETTE_COMMAND};
use markise_ui_egui::{AppOptions, MarkiseApp, ViewMode};

type H = Harness<'static, MarkiseApp>;

fn open(name: &str, text: &str) -> H {
    let dir = std::env::temp_dir().join(format!("markise-palette-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let doc: PathBuf = dir.join("note.md");
    std::fs::write(&doc, text).unwrap();
    let app = MarkiseApp::new(AppOptions {
        open: vec![doc],
        ..common::no_watch()
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000.0, 700.0))
        .allow_missing_glyphs()
        .build_ui_state(|ui, app: &mut MarkiseApp| app.ui(ui), app);
    wait_until(&mut h, "load", |a| a.model().is_some() && !a.is_busy());
    h
}

fn steps(h: &mut H, n: usize) {
    for _ in 0..n {
        h.step();
    }
}

fn cmd_shift() -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers::MAC_CMD | Modifiers::COMMAND | Modifiers::SHIFT
    } else {
        Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT
    }
}

fn open_palette(h: &mut H) {
    h.key_press_modifiers(cmd_shift(), Key::P);
    steps(h, 2);
    assert!(h.state().is_palette_open(), "⇧⌘P / Ctrl+Shift+P opens the palette");
}

fn type_text(h: &mut H, text: &str) {
    h.event(Event::Text(text.into()));
    steps(h, 2);
}

fn listed_keys(h: &H) -> Vec<String> {
    h.state().palette_listed().iter().map(|c| c.key.clone()).collect()
}

/// What a screen reader is told about a row: label, menu path, shortcut.
fn accessible_name(c: &Command) -> String {
    match &c.shortcut {
        Some(s) => format!("{} {} {s}", c.label, c.path),
        None => format!("{} {}", c.label, c.path),
    }
}

#[test]
fn lists_every_menu_command_once_with_its_shortcut() {
    let mut h = open("list", "Note\n");
    open_palette(&mut h);
    let bar = h.state().menu_model();
    let listed: Vec<Command> = h.state().palette_listed().into_iter().cloned().collect();
    let mut seen: Vec<&str> = Vec::new();
    for item in bar.items() {
        let is_file = matches!(item.action, MenuAction::Recent(_));
        if is_file || item.key == PALETTE_COMMAND || seen.contains(&item.key.as_str()) {
            continue;
        }
        seen.push(&item.key);
        let rows: Vec<&Command> = listed.iter().filter(|c| c.key == item.key).collect();
        assert_eq!(rows.len(), 1, "{} listed once", item.key);
        let shortcut = item.chord.as_ref().map(|c| shortcut_text(c, bar.platform));
        assert_eq!(rows[0].shortcut, shortcut, "{}", item.key);
        assert_eq!(rows[0].label, item.label, "{}", item.key);
    }
    assert_eq!(listed.len(), seen.len(), "nothing else is listed");
    let strong = listed.iter().find(|c| c.key == "format.strong").unwrap();
    let bold = if cfg!(target_os = "macos") { "Cmd+B" } else { "Ctrl+B" };
    assert_eq!(strong.shortcut.as_deref(), Some(bold));
    // accessible: a labelled search field, each visible row a button named by its text
    assert!(h.query_by_label("Command").is_some(), "the search field has a name");
    for c in listed.iter().take(5) {
        let name = accessible_name(c);
        assert!(h.query_by_role_and_label(Role::Button, &name).is_some(), "{name}");
    }
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(!h.state().is_palette_open());
}

#[test]
fn search_on_the_other_layout_runs_the_command_and_remembers_it() {
    let mut h = open("run", "hello\n");
    open_palette(&mut h);
    // "heading1" typed with the Russian layout on
    type_text(&mut h, "руфвштп1");
    assert_eq!(h.state().palette_query(), "руфвштп1");
    assert_eq!(
        h.state().document_text().unwrap(),
        "hello\n",
        "typing goes to the field"
    );
    assert_eq!(listed_keys(&h).first().map(String::as_str), Some("block.heading1"));
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert!(!h.state().is_palette_open());
    assert_eq!(h.state().document_text().unwrap(), "# hello\n");
    open_palette(&mut h);
    let first = listed_keys(&h).first().cloned();
    assert_eq!(first.as_deref(), Some("block.heading1"), "recently run first");
    assert!(h.query_by_label("Recently Used").is_some(), "under its own heading");
    // transliterated: "линк" finds Link
    type_text(&mut h, "линк");
    assert!(listed_keys(&h).contains(&"format.link".to_string()));
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(!h.state().is_palette_open());
}

#[test]
fn disabled_commands_are_listed_disabled_and_do_not_run() {
    let mut h = open("disabled", "Note\n");
    open_palette(&mut h);
    type_text(&mut h, "go back");
    let back = h
        .state()
        .palette_listed()
        .into_iter()
        .find(|c| c.key == "go.back")
        .cloned()
        .expect("Back is listed");
    assert!(!back.enabled, "nothing to go back to");
    let name = accessible_name(&back);
    let node = h.get_by_role_and_label(Role::Button, &name);
    assert!(node.accesskit_node().is_disabled(), "AccessKit reports it disabled");
    assert_eq!(listed_keys(&h), ["go.back"], "the only match");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert!(h.state().is_palette_open(), "Enter on a disabled command does nothing");
}

#[test]
fn typing_gt_in_quick_open_switches_to_commands_and_back() {
    let mut h = open("quick", "Note\n");
    let ctx = h.ctx.clone();
    let surface = h.state_mut().viewer().unwrap().surface_id().unwrap();
    ctx.memory_mut(|m| m.request_focus(surface));
    steps(&mut h, 1);
    h.state_mut().menu_action(&ctx, &MenuAction::Command("file.quickOpen"));
    steps(&mut h, 2);
    assert!(h.state().find_and_quick_open().1);
    type_text(&mut h, ">");
    assert!(h.state().is_palette_open(), "> asks for commands");
    assert!(!h.state().find_and_quick_open().1);
    assert_eq!(h.state().palette_query(), ">");
    // the caret is after the `>`: typing goes on
    type_text(&mut h, "zoom in");
    assert_eq!(h.state().palette_query(), ">zoom in");
    assert_eq!(listed_keys(&h).first().map(String::as_str), Some("view.zoomIn"));
    // deleting everything back to Quick Open
    for _ in 0..">zoom in".len() {
        h.key_press(Key::Backspace);
        steps(&mut h, 1);
    }
    steps(&mut h, 2);
    assert!(!h.state().is_palette_open(), "without > it is Quick Open again");
    assert!(h.state().find_and_quick_open().1);
    // the palette's shortcut in Quick Open replaces it; closing gives the document the keyboard
    open_palette(&mut h);
    assert!(!h.state().find_and_quick_open().1);
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(!h.state().is_palette_open());
    assert!(
        ctx.memory(|m| m.has_focus(surface)),
        "the document has the keyboard again"
    );
    assert_eq!(h.state().document_text().unwrap(), "Note\n");
}

fn listed_enabled(h: &H, key: &str) -> Option<bool> {
    h.state()
        .palette_listed()
        .iter()
        .find(|c| c.key == key)
        .map(|c| c.enabled)
}

fn surface(h: &mut H) -> egui::Id {
    h.state_mut().viewer().unwrap().surface_id().unwrap()
}

fn click(h: &mut H, p: egui::Pos2) {
    h.hover_at(p);
    h.drag_at(p);
    h.step();
    h.drop_at(p);
    steps(h, 2);
}

/// Codex review of PR #293 (P2): opened through Quick Open, the palette judged the commands
/// with Quick Open's field focused instead of the pane that gets them.
#[test]
fn enablement_is_judged_for_the_pane_that_gets_the_command() {
    let mut h = open("target", "# A\n\nalpha\n");
    h.state_mut().set_view_mode(ViewMode::SideBySide);
    steps(&mut h, 3);
    let in_source = h.state().menu_model().item("block.heading2").map(|i| i.enabled);
    assert_eq!(in_source, Some(false), "not available in the focused source pane");
    let ctx = h.ctx.clone();
    h.state_mut().menu_action(&ctx, &MenuAction::Command("file.quickOpen"));
    steps(&mut h, 2);
    type_text(&mut h, ">heading 2");
    assert!(h.state().is_palette_open());
    assert_eq!(listed_enabled(&h, "block.heading2"), Some(false));
}

/// Codex review of PR #293 (P2): a click into the document dismisses the palette, so its
/// Enter is the document's again.
#[test]
fn a_click_outside_dismisses_the_palette_and_returns_the_keys() {
    let mut h = open("outside", "alpha\n");
    open_palette(&mut h);
    click(&mut h, egui::pos2(940.0, 640.0));
    assert!(!h.state().is_palette_open(), "dismissed");
    // Enter is no longer the palette's: its first command (About, or File → New) does not run
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert!(!h.state().is_about_open() && !h.state().is_untitled(), "nothing ran");
    assert!(h.state().document_path().is_some_and(|p| p.ends_with("note.md")));
}

/// Codex review of PR #293 (P2): the listed commands belong to the document and view the
/// palette opened on; replacing either closes it.
#[test]
fn another_document_or_view_closes_the_palette() {
    let mut h = open("replaced", "alpha\n");
    open_palette(&mut h);
    h.state_mut().new_document();
    steps(&mut h, 3);
    assert!(!h.state().is_palette_open(), "File → New");
    open_palette(&mut h);
    h.state_mut().set_view_mode(ViewMode::Source);
    steps(&mut h, 2);
    assert!(!h.state().is_palette_open(), "another view");
}

/// Codex review of PR #293 (P3): Escape closes the palette, not the Find bar under it; and
/// when the Find bar closes under the palette, closing the palette does not focus its gone field.
#[test]
fn escape_and_focus_go_to_the_topmost_finder() {
    let mut h = open("find", "alpha\n");
    let id = surface(&mut h);
    let ctx = h.ctx.clone();
    ctx.memory_mut(|m| m.request_focus(id));
    steps(&mut h, 1);
    h.state_mut().open_find(false);
    steps(&mut h, 2);
    open_palette(&mut h);
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(!h.state().is_palette_open());
    assert!(h.state().find_and_quick_open().0, "Find stays open");
    open_palette(&mut h);
    h.state_mut().close_find();
    steps(&mut h, 1);
    assert!(h.state().is_palette_open(), "the palette keeps the keyboard");
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!h.state().is_palette_open());
    assert!(
        ctx.memory(|m| m.has_focus(id)),
        "the document, not the closed Find field"
    );
}

/// Codex review of PR #293 (P2): a command disabled after the list was taken does not run.
#[test]
fn a_command_disabled_meanwhile_does_not_run() {
    let mut h = open("meanwhile", "alpha\n");
    h.state_mut().set_critic_markup(true);
    steps(&mut h, 2);
    let before = h.state().comment_view();
    open_palette(&mut h);
    type_text(&mut h, "simple markup");
    assert_eq!(listed_enabled(&h, "view.commentsSimple"), Some(true));
    // the comment views need comments and suggestions on
    h.state_mut().set_critic_markup(false);
    steps(&mut h, 2);
    assert!(h.state().is_palette_open(), "same document and view");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(h.state().comment_view(), before, "not run");
}

/// Issue #308: the palette lists Code Block and Math Block (found by other words too) and runs
/// them like their menu items.
#[test]
fn code_and_math_blocks_are_listed_and_run() {
    let mut h = open("fences", "x^2\n");
    let ctx = h.ctx.clone();
    let surface = h.state_mut().viewer().unwrap().surface_id().unwrap();
    ctx.memory_mut(|m| m.request_focus(surface));
    steps(&mut h, 1);
    open_palette(&mut h);
    type_text(&mut h, "code block");
    assert_eq!(listed_keys(&h).first().map(String::as_str), Some("block.codeFence"));
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    open_palette(&mut h);
    type_text(&mut h, "formula");
    assert_eq!(listed_keys(&h).first().map(String::as_str), Some("block.mathBlock"));
    h.key_press(Key::Enter);
    steps(&mut h, 3);
    assert!(!h.state().is_palette_open());
    assert_eq!(h.state().document_text().unwrap(), "$$\nx^2\n$$\n");
}

/// Issue #295: Select All and Undo chosen in the palette opened from the Find field act on that
/// field (the key reached it only after the field had read its input for the frame).
#[test]
fn text_field_commands_act_on_the_find_field_it_was_opened_from() {
    let mut h = open("find-field", "alpha\n");
    h.state_mut().open_find(false);
    steps(&mut h, 2);
    type_text(&mut h, "abc");
    assert_eq!(h.state().find_query_text(), "abc");
    // typed in the very next frame: the deferred Select All comes before it (Codex review)
    open_palette(&mut h);
    type_text(&mut h, "select all");
    h.key_press(Key::Enter);
    type_text(&mut h, "z");
    assert!(!h.state().is_palette_open());
    assert_eq!(h.state().find_query_text(), "z", "Select All selected the field's text");
    run_from_palette(&mut h, "undo");
    assert_ne!(h.state().find_query_text(), "z", "Undo undid the typing in the field");
}

fn run_from_palette(h: &mut H, query: &str) {
    open_palette(h);
    type_text(h, query);
    h.key_press(Key::Enter);
    steps(h, 3);
    assert!(!h.state().is_palette_open());
}

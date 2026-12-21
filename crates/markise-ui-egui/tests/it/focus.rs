//! Focus mode (issue #290): hides the sidebar, toolbar and status bar and centres the column;
//! Esc or the command leaves it; typewriter scrolling keeps the caret's line in the middle;
//! dimming covers the other paragraphs without changing what accessibility clients read.

use crate::common::{self, wait_until};

use std::path::PathBuf;

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use markise_doc::Selection;
use markise_engine::settings::FocusSettings;
use markise_ui_egui::menu::MenuAction;
use markise_ui_egui::{AppOptions, MarkiseApp, ViewMode};

type H = Harness<'static, MarkiseApp>;

const WIDTH: f32 = 1000.0;

fn open(name: &str, src: &str) -> H {
    let dir = std::env::temp_dir().join(format!("markise-focus-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p: PathBuf = dir.join("doc.md");
    std::fs::write(&p, src).unwrap();
    let app = MarkiseApp::new(AppOptions {
        open: vec![p],
        ..common::no_watch()
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(WIDTH, 700.0))
        .allow_missing_glyphs()
        .build_ui_state(|ui, app: &mut MarkiseApp| app.ui(ui), app);
    wait_until(&mut h, "load", |a| a.model().is_some() && !a.is_busy());
    h.run_steps(3);
    h
}

fn long_doc() -> String {
    (0..200)
        .map(|i| format!("Paragraph number {i} with some words.\n\n"))
        .collect()
}

fn command(h: &mut H, id: &'static str) {
    let ctx = h.ctx.clone();
    assert!(h.state_mut().menu_action(&ctx, &MenuAction::Command(id)), "{id} ran");
    h.run_steps(3);
}

/// The chrome the issue names: the file tree row, the toolbar, the status bar's count.
fn chrome(h: &H) -> (bool, bool, bool) {
    (
        h.query_by_label("doc.md").is_some(),
        h.state().toolbar_state().is_some(),
        h.query_by_label_contains("min read").is_some(),
    )
}

fn set_caret(h: &mut H, at: usize) {
    let source = h.state().in_source_mode();
    let v = h.state_mut().viewer().unwrap();
    if source {
        v.ed.source_set_selection(Selection::caret(at));
    } else {
        v.ed.edit(|s| s.set_selection(Selection::caret(at)));
    }
    h.run_steps(2);
}

/// The caret rectangle the app reports to the platform this frame.
fn caret_screen(h: &mut H) -> egui::Rect {
    h.step();
    h.output().platform_output.ime.expect("a caret is shown").cursor_rect
}

fn click_into_document(h: &mut H) {
    let p = egui::pos2(WIDTH * 0.5, 200.0);
    h.hover_at(p);
    h.drag_at(p);
    h.step();
    h.drop_at(p);
    h.run_steps(2);
}

#[test]
fn focus_mode_hides_the_chrome_and_esc_brings_it_back() {
    let mut h = open("chrome", "# Title\n\nSome words here.\n");
    h.state_mut().show_files_tab(true);
    common::wait_for_label(&mut h, "doc.md");
    h.run_steps(2);
    assert_eq!(chrome(&h), (true, true, true), "shown before");
    let (left, width) = h.state_mut().viewer().unwrap().column();
    assert!(left + width * 0.5 > WIDTH * 0.5 + 50.0, "off centre beside the sidebar");

    command(&mut h, "view.focusMode");
    assert!(h.state().focus_mode());
    assert_eq!(chrome(&h), (false, false, false), "hidden in focus mode");
    let (left, width) = h.state_mut().viewer().unwrap().column();
    assert!(
        (left + width * 0.5 - WIDTH * 0.5).abs() < 20.0,
        "a centred column: {left} + {width}"
    );
    assert!(width <= 720.0, "a comfortable width: {width}");

    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(!h.state().focus_mode(), "Esc leaves");
    assert_eq!(chrome(&h), (true, true, true), "shown again");
}

#[test]
fn the_shortcut_toggles_focus_mode() {
    let mut h = open("keys", "# Title\n\nSome words here.\n");
    click_into_document(&mut h);
    let mods = if cfg!(target_os = "macos") {
        Modifiers::MAC_CMD | Modifiers::COMMAND | Modifiers::SHIFT
    } else {
        Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT
    };
    h.key_press_modifiers(mods, Key::J);
    h.run_steps(2);
    assert!(h.state().focus_mode(), "the chord turns it on");
    h.key_press_modifiers(mods, Key::J);
    h.run_steps(2);
    assert!(!h.state().focus_mode(), "the same chord leaves");
}

#[test]
fn esc_closes_the_find_bar_before_leaving_focus_mode() {
    let mut h = open("find", "# Title\n\nSome words here.\n");
    command(&mut h, "view.focusMode");
    command(&mut h, "find.open");
    assert!(h.state().find_open(), "find bar open");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(!h.state().find_open(), "Esc closed the find bar");
    assert!(h.state().focus_mode(), "and only that");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(!h.state().focus_mode(), "the next Esc leaves focus mode");
}

#[test]
fn typewriter_scrolling_keeps_the_caret_line_in_the_middle() {
    for mode in [ViewMode::Rendered, ViewMode::Source] {
        let mut h = open("typewriter", &long_doc());
        h.state_mut().set_focus_options(FocusSettings {
            typewriter: true,
            dim_others: false,
        });
        command(&mut h, "view.focusMode");
        h.state_mut().set_view_mode(mode);
        h.run_steps(3);
        click_into_document(&mut h);
        let at = long_doc().find("Paragraph number 60").unwrap();
        set_caret(&mut h, at);
        for _ in 0..3 {
            h.key_press(Key::ArrowDown);
            h.run_steps(2);
        }
        let caret = caret_screen(&mut h);
        let area = match mode {
            ViewMode::Source => h.state().source_rect().unwrap(),
            _ => h.state_mut().viewer().unwrap().surface_rect().unwrap(),
        };
        let off = (caret.center().y - area.center().y).abs();
        assert!(off < 30.0, "{mode:?}: caret {caret:?} mid-view of {area:?}");
    }
}

#[test]
fn without_typewriter_the_caret_line_is_not_pulled_to_the_middle() {
    let mut h = open("plain", &long_doc());
    command(&mut h, "view.focusMode");
    click_into_document(&mut h);
    let at = long_doc().find("Paragraph number 1 ").unwrap();
    set_caret(&mut h, at);
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    let caret = caret_screen(&mut h);
    let area = h.state_mut().viewer().unwrap().surface_rect().unwrap();
    assert!(
        caret.center().y < area.center().y - 100.0,
        "{caret:?} stays near the top"
    );
}

#[test]
fn dimming_covers_the_other_paragraphs_and_keeps_accessibility() {
    let mut h = open("dim", "First paragraph.\n\nSecond paragraph.\n\nThird paragraph.\n");
    let text_before = document_text(&h);
    let at = "First paragraph.\n\nSecond".len();
    command(&mut h, "view.focusMode");
    command(&mut h, "view.dimOthers");
    assert!(h.state().focus_options().dim_others);
    set_caret(&mut h, at);
    let dimmed = h.state_mut().viewer().unwrap().dimmed_items();
    let model = h.state().model().unwrap().clone();
    let caret_item = model.item_at_offset(at);
    assert!(
        dimmed.len() >= 2 && !dimmed.contains(&caret_item),
        "{dimmed:?} / {caret_item}"
    );
    assert_eq!(document_text(&h), text_before, "accessibility reads the same document");
    // leaving focus mode stops dimming; the toggle stays for the next time
    command(&mut h, "view.focusMode");
    assert!(h.state_mut().viewer().unwrap().dimmed_items().is_empty());
    assert!(h.state().focus_options().dim_others);
}

#[test]
fn source_dimming_keeps_the_caret_paragraph() {
    let text = "One line\nand more.\n\nSecond paragraph\nspans two lines.\n\nThird.\n";
    let at = text.find("spans").unwrap();
    let r = markise_ui_egui::source::paragraph_around(text, at);
    assert_eq!(&text[r], "Second paragraph\nspans two lines.\n");
    assert_eq!(markise_ui_egui::source::paragraph_around(text, 0), 0..19);
    // Codex review of #290: CRLF endings and blank lines of spaces end a paragraph too
    let crlf = "a\r\n\r\nb\r\nc\r\n\r\nd";
    let r = markise_ui_egui::source::paragraph_around(crlf, crlf.find('c').unwrap());
    assert_eq!(&crlf[r], "b\r\nc\r\n");
    let spaces = "one\n  \t\ntwo\nthree\n \nfour";
    let r = markise_ui_egui::source::paragraph_around(spaces, spaces.find("three").unwrap());
    assert_eq!(&spaces[r], "two\nthree\n");
}

/// Codex review of #290: Esc during an input method composition (here in Source mode) belongs
/// to the composition, not to focus mode.
#[test]
fn esc_during_a_composition_does_not_leave_focus_mode() {
    let mut h = open("ime", "# Title\n\nSome words here.\n");
    command(&mut h, "view.focusMode");
    h.state_mut().set_view_mode(ViewMode::Source);
    h.run_steps(3);
    click_into_document(&mut h);
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit {
        text: "ka".into(),
        active_range_chars: None,
    }));
    h.run_steps(1);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().focus_mode(), "Esc went to the composition");
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("か".into())));
    h.run_steps(2);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(!h.state().focus_mode(), "after the commit Esc leaves");
}

#[test]
fn focus_mode_survives_full_screen_toggles() {
    let mut h = open("full", "# Title\n\nWords.\n");
    command(&mut h, "view.focusMode");
    command(&mut h, "view.fullScreen");
    assert!(h.state().focus_mode(), "full screen does not leave focus mode");
    assert!(!chrome(&h).1, "the toolbar stays hidden");
}

/// The document text exposed to accessibility clients.
fn document_text(h: &H) -> String {
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Document")
        .accesskit_node()
        .document_range()
        .text()
}

/// The focus mode commands are in the command palette (it lists the menu registry), with the
/// focus chord and no clash with the palette's own.
#[test]
fn the_palette_lists_the_focus_commands() {
    let h = open("palette", "# Title\n");
    let commands = markise_ui_egui::palette::commands(&h.state().menu_model());
    let find = |id: &'static str| {
        commands
            .iter()
            .find(|c| c.action == MenuAction::Command(id))
            .unwrap_or_else(|| panic!("{id} listed"))
    };
    for id in ["view.focusMode", "view.typewriter", "view.dimOthers"] {
        assert!(find(id).path.starts_with("View"), "{id} under View");
    }
    let focus = find("view.focusMode").shortcut.clone().expect("a shortcut");
    assert!(focus.contains('J'), "{focus}");
    // (the palette does not list itself: its chord comes from the registry)
    use markise_ui_egui::menu::{Platform, app_command, descriptor_chord};
    for platform in [Platform::Mac, Platform::Other] {
        let chord = |id| descriptor_chord(app_command(id).unwrap(), platform);
        assert_ne!(chord("view.focusMode"), chord("view.commandPalette"), "{platform:?}");
        assert!(chord("view.focusMode").is_some());
    }
}

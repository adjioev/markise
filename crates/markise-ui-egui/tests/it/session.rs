//! Session restore (issue #290): the folder and document open at quit come back at the next
//! start with their caret, scroll position and view mode; missing files are reported, the
//! setting turns it off, files given to open win, and drafts are never reopened from it.

use crate::common::{self, wait_until};

use std::path::{Path, PathBuf};

use egui_kittest::Harness;
use markise_engine::last_session::{LastSession, SessionView};
use markise_ui_egui::{AppOptions, ConfigDir, MarkiseApp, ViewMode};

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("markise-session-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::canonicalize(&d).unwrap()
}

fn harness(open: Vec<PathBuf>, cfg: &Path) -> Harness<'static, MarkiseApp> {
    let app = MarkiseApp::new(AppOptions {
        open,
        config: ConfigDir::Dir(cfg.to_path_buf()),
        session: true,
        ..common::no_watch()
    });
    Harness::builder()
        .with_size(egui::vec2(1000.0, 700.0))
        .build_ui_state(|ui, app: &mut MarkiseApp| app.ui(ui), app)
}

/// The start is over: settings read, the session restored (or dropped), nothing loading.
fn started(a: &MarkiseApp) -> bool {
    a.theme_manager().settings_loaded() && !a.session_restoring() && !a.is_busy() && a.background_settled()
}

fn session_file(cfg: &Path) -> PathBuf {
    cfg.join("markise").join("recovery").join("session.json")
}

fn long_doc() -> String {
    (0..200)
        .map(|i| format!("Paragraph number {i} with some words.\n\n"))
        .collect()
}

/// A folder with a long note.
fn notes(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = tmpdir(name);
    let cfg = root.join("config");
    let folder = root.join("notes");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("long.md");
    std::fs::write(&file, long_doc()).unwrap();
    (cfg, folder, file)
}

fn caret(a: &mut MarkiseApp) -> usize {
    a.viewer().unwrap().ed.session.selection().primary().focus.offset
}

fn set_caret(h: &mut Harness<'static, MarkiseApp>, at: usize) {
    let v = h.state_mut().viewer().unwrap();
    v.ed.edit(|s| s.set_selection(markise_doc::Selection::caret(at)));
    h.run_steps(2);
}

/// Quits: the session is recorded by the orderly shutdown.
fn quit(mut h: Harness<'static, MarkiseApp>) {
    h.state_mut().on_exit();
}

#[test]
fn folder_document_caret_scroll_and_view_come_back() {
    let (cfg, folder, file) = notes("back");
    let mut h = harness(vec![folder.clone()], &cfg);
    h.state_mut().open(file.clone());
    wait_until(&mut h, "open", started);
    let at = long_doc().find("Paragraph number 120").unwrap();
    set_caret(&mut h, at);
    h.state_mut().viewer().unwrap().ed.view.scroll_to_source(at, 0, 0.0);
    h.run_steps(2);
    let anchor = h.state_mut().viewer().unwrap().ed.view.source_anchor();
    assert!(anchor.0 > 0, "scrolled: {anchor:?}");
    quit(h);
    let s = markise_engine::last_session::load(&session_file(&cfg)).expect("recorded");
    assert_eq!(s.folder.as_deref(), Some(folder.as_path()));
    assert_eq!(s.documents[0].caret, at);

    let mut h = harness(vec![], &cfg);
    wait_until(&mut h, "restored", |a| started(a) && a.model().is_some());
    assert_eq!(h.state().document_path(), Some(file.as_path()));
    assert_eq!(h.state().current_session().folder.as_deref(), Some(folder.as_path()));
    assert_eq!(caret(h.state_mut()), at);
    let back = h.state_mut().viewer().unwrap().ed.view.source_anchor();
    assert_eq!(back.0, anchor.0, "the same block at the top");
    assert!((back.2 - anchor.2).abs() < 1.0, "{back:?} vs {anchor:?}");
    assert_eq!(h.state().view_mode(), ViewMode::Rendered);
    assert!(h.state().banner_text().is_none());
}

#[test]
fn source_and_side_by_side_modes_come_back() {
    let (cfg, _folder, file) = notes("modes");
    for (mode, view) in [
        (ViewMode::Source, SessionView::Source),
        (ViewMode::SideBySide, SessionView::SideBySide),
    ] {
        let mut h = harness(vec![file.clone()], &cfg);
        wait_until(&mut h, "open", started);
        let at = long_doc().find("Paragraph number 90").unwrap();
        set_caret(&mut h, at);
        h.state_mut().viewer().unwrap().ed.view.scroll_to_source(at, 0, 0.0);
        h.run_steps(2);
        h.state_mut().set_view_mode(mode);
        h.run_steps(3);
        let top_before = h.state().source_top_line();
        quit(h);
        let s = markise_engine::last_session::load(&session_file(&cfg)).unwrap();
        assert_eq!(s.documents[0].view, view);

        let mut h = harness(vec![], &cfg);
        wait_until(&mut h, "restored", |a| started(a) && a.model().is_some());
        h.run_steps(3);
        assert_eq!(h.state().view_mode(), mode);
        assert_eq!(caret(h.state_mut()), at);
        if mode == ViewMode::Source {
            let (before, top) = (top_before.unwrap(), h.state().source_top_line().unwrap());
            assert!(before > 100.0, "scrolled down before quitting: {before}");
            assert!(
                (top.floor() - before.floor()).abs() < 1.0,
                "the same top line: {top} vs {before}"
            );
        }
        h.state_mut().set_view_mode(ViewMode::Rendered);
        h.run_steps(2);
        quit(h);
    }
}

#[test]
fn missing_files_are_reported_and_the_rest_comes_back() {
    let (cfg, folder, file) = notes("missing");
    let mut h = harness(vec![file.clone()], &cfg);
    wait_until(&mut h, "open", started);
    quit(h);
    std::fs::remove_file(&file).unwrap();
    let mut h = harness(vec![], &cfg);
    wait_until(&mut h, "start", started);
    assert!(h.state().model().is_none(), "nothing reopened");
    let banner = h.state().banner_text().unwrap_or_default();
    assert!(
        banner.contains("long.md") && banner.contains("moved or deleted"),
        "{banner}"
    );
    assert_eq!(h.state().current_session().folder.as_deref(), Some(folder.as_path()));
}

#[test]
fn the_setting_off_disables_restore_and_forgets_the_session() {
    let (cfg, _folder, file) = notes("off");
    let mut h = harness(vec![file.clone()], &cfg);
    wait_until(&mut h, "open", started);
    quit(h);
    assert!(session_file(&cfg).is_file());
    let settings = cfg.join("markise").join("settings.json");
    std::fs::write(&settings, r#"{"version":2,"files":{"restoreSession":false}}"#).unwrap();
    let mut h = harness(vec![], &cfg);
    wait_until(&mut h, "start", started);
    assert!(h.state().model().is_none(), "not restored");
    quit(h);
    assert!(!session_file(&cfg).exists(), "the record is removed while off");
}

#[test]
fn files_given_to_open_win_over_the_last_session() {
    let (cfg, folder, file) = notes("given");
    let mut h = harness(vec![file], &cfg);
    wait_until(&mut h, "open", started);
    quit(h);
    let other = folder.join("other.md");
    std::fs::write(&other, "# Other\n").unwrap();
    let mut h = harness(vec![other.clone()], &cfg);
    wait_until(&mut h, "start", |a| started(a) && a.model().is_some());
    h.run_steps(3);
    assert_eq!(h.state().document_path(), Some(other.as_path()));
}

#[test]
fn an_untitled_draft_is_never_recorded() {
    let root = tmpdir("draft");
    let cfg = root.join("config");
    let mut h = harness(vec![], &cfg);
    wait_until(&mut h, "start", started);
    let ctx = h.ctx.clone();
    h.state_mut()
        .menu_action(&ctx, &markise_ui_egui::menu::MenuAction::Command("file.new"));
    wait_until(&mut h, "new", |a| a.is_untitled());
    assert_eq!(h.state().current_session(), LastSession::default());
    quit(h);
    assert!(!session_file(&cfg).exists(), "nothing to restore");
}

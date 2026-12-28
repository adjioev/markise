//! Session restore (issue #290): the folder and document open at quit come back at the next
//! start with their caret, scroll position and view mode; missing files are reported, the
//! setting turns it off, files given to open win, and drafts are never reopened from it.

use crate::common::{self, wait_until};

use std::path::{Path, PathBuf};

use egui_kittest::Harness;
use markise_engine::last_session::{LastSession, SessionView};
use std::sync::{Arc, Condvar, Mutex};

use markise_engine::load::{ProgressiveOpts, Stage, StageHook};
use markise_ui_egui::{AppOptions, ConfigDir, MarkiseApp, ViewMode};

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("markise-session-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::canonicalize(&d).unwrap()
}

fn harness(open: Vec<PathBuf>, cfg: &Path) -> Harness<'static, MarkiseApp> {
    harness_with(open, cfg, |_| {})
}

fn harness_with(open: Vec<PathBuf>, cfg: &Path, more: impl FnOnce(&mut AppOptions)) -> Harness<'static, MarkiseApp> {
    let mut opts = AppOptions {
        open,
        config: ConfigDir::Dir(cfg.to_path_buf()),
        session: true,
        ..common::no_watch()
    };
    more(&mut opts);
    let app = MarkiseApp::new(opts);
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

/// Codex review of #290: the first-launch tutorial waits for the last session, so a start that
/// reopens one does not show the tutorial instead (the settings may arrive first).
#[test]
fn the_first_launch_tutorial_waits_for_the_last_session() {
    let (cfg, _folder, file) = notes("tutorial");
    let mut h = harness(vec![file.clone()], &cfg);
    wait_until(&mut h, "open", started);
    quit(h);
    let mut h = harness_with(vec![], &cfg, |o| o.welcome = true);
    wait_until(&mut h, "restored", |a| started(a) && a.model().is_some());
    assert_eq!(
        h.state().document_path(),
        Some(file.as_path()),
        "the session, not the tutorial"
    );
    assert!(!h.state().is_untitled());
}

/// Holds the progressive loader's rest thread before it parses, until released.
type Gate = Arc<(Mutex<bool>, Condvar)>;

fn rest_gate(gate: &Gate) -> StageHook {
    let g = gate.clone();
    Arc::new(move |st, _| {
        if st == Stage::Parse && std::thread::current().name() == Some("markise-load-rest") {
            let (m, cv) = &*g;
            let mut held = m.lock().unwrap();
            while *held {
                held = cv.wait(held).unwrap();
            }
        }
    })
}

fn release(gate: &Gate) {
    *gate.0.lock().unwrap() = false;
    gate.1.notify_all();
}

/// Codex review of #290: a reader who moves the caret in the first part of a progressively
/// opened document keeps their place when the rest arrives (no recorded place forced on them).
#[test]
fn the_reader_keeps_their_place_when_a_progressive_open_completes() {
    let root = tmpdir("progressive");
    let cfg = root.join("config");
    let file = root.join("big.md");
    let text: String = (0..800)
        .map(|i| format!("Paragraph number {i} with some words.\n\n"))
        .collect();
    std::fs::write(&file, &text).unwrap();
    let recorded = text.find("Paragraph number 700").unwrap();
    {
        let mut h = harness(vec![file.clone()], &cfg);
        wait_until(&mut h, "open", started);
        set_caret(&mut h, recorded);
        h.state_mut().set_view_mode(ViewMode::Source);
        h.run_steps(3);
        quit(h);
    }
    let gate: Gate = Arc::new((Mutex::new(true), Condvar::new()));
    let mut h = harness_with(vec![], &cfg, |o| {
        o.progressive = Some(ProgressiveOpts {
            min_bytes: 16 << 10,
            prefix_bytes: 4 << 10,
        });
        o.load_hook = Some(rest_gate(&gate));
    });
    wait_until(&mut h, "the first part", |a| a.is_partial());
    let mine = text.find("Paragraph number 3 ").unwrap();
    set_caret(&mut h, mine);
    release(&gate);
    wait_until(&mut h, "whole", |a| !a.is_partial() && started(a));
    h.run_steps(2);
    assert_eq!(caret(h.state_mut()), mine, "the reader's caret");
    assert_eq!(h.state().view_mode(), ViewMode::Rendered, "the reader's view");
}

/// Codex review of #290: in Source mode the top line comes back where it was with long wrapped
/// lines (placed at the pane's real width, not a fallback one).
#[test]
fn the_source_top_line_comes_back_with_wrapped_lines() {
    let root = tmpdir("wrapped");
    let cfg = root.join("config");
    let file = root.join("wrapped.md");
    let words = "word ".repeat(80);
    let text: String = (0..120).map(|i| format!("Line {i} {words}\n")).collect();
    std::fs::write(&file, &text).unwrap();
    let at = text.find("Line 60 ").unwrap();
    let before = {
        let mut h = harness(vec![file.clone()], &cfg);
        wait_until(&mut h, "open", started);
        set_caret(&mut h, at);
        h.state_mut().viewer().unwrap().ed.view.scroll_to_source(at, 0, 0.0);
        h.run_steps(2);
        h.state_mut().set_view_mode(ViewMode::Source);
        h.run_steps(4);
        let top = h.state().source_top_line().unwrap();
        quit(h);
        top
    };
    assert!(before > 20.0, "scrolled: {before}");
    let mut h = harness(vec![], &cfg);
    wait_until(&mut h, "restored", |a| started(a) && a.model().is_some());
    h.run_steps(4);
    let top = h.state().source_top_line().unwrap();
    assert!((top.floor() - before.floor()).abs() < 1.0, "top line {top} vs {before}");
}

/// Issue #299: the source top line comes back where it was when short lines and heavily wrapped
/// ones are mixed (the line's y is resolved from its laid-out item, not an estimate).
#[test]
fn the_source_top_line_comes_back_with_mixed_line_lengths() {
    let root = tmpdir("mixed");
    let cfg = root.join("config");
    let file = root.join("mixed.md");
    let words = "word ".repeat(300);
    // per run of 64 lines, short ones then a few long ones: a line's share of the run's lines
    // is far from its share of the run's height
    let line = |i: usize| match i % 64 {
        49..=56 => format!("Long {i} {words}\n"),
        _ => format!("s{i}\n"),
    };
    let text: String = (0..400).map(line).collect();
    std::fs::write(&file, &text).unwrap();
    let at = text.find("s304\n").unwrap();
    let before = {
        let mut h = harness(vec![file.clone()], &cfg);
        wait_until(&mut h, "open", started);
        set_caret(&mut h, at);
        h.state_mut().viewer().unwrap().ed.view.scroll_to_source(at, 0, 0.0);
        h.run_steps(2);
        h.state_mut().set_view_mode(ViewMode::Source);
        h.run_steps(4);
        let top = h.state().source_top_line().unwrap();
        quit(h);
        top
    };
    assert!(before > 200.0, "scrolled: {before}");
    let mut h = harness(vec![], &cfg);
    wait_until(&mut h, "restored", |a| started(a) && a.model().is_some());
    h.run_steps(4);
    let top = h.state().source_top_line().unwrap();
    assert!((top.floor() - before.floor()).abs() < 1.0, "top line {top} vs {before}");
}

/// Codex review of the beta.3 stack: turning only restoring off writes only that key, not this
/// instance's stale copy of the other Files settings another instance changed since.
#[test]
fn changing_only_restore_keeps_another_instance_s_files_settings() {
    use markise_ui_egui::prefs::Change;
    let (cfg, _folder, file) = notes("only-restore");
    let mut b = harness(vec![file], &cfg);
    wait_until(&mut b, "open", started);
    {
        let mut a = harness(vec![], &cfg);
        wait_until(&mut a, "start", started);
        let autosave_on = markise_engine::settings::FileSettings {
            autosave: true,
            ..a.state().theme_manager().file_settings()
        };
        let ctx = a.ctx.clone();
        a.state_mut().apply_preference(&ctx, Change::Files(autosave_on));
        a.run_steps(2);
        quit(a);
    }
    b.state_mut().set_restore_session(false);
    b.run_steps(2);
    quit(b);
    let saved = markise_engine::settings::Settings::load(&markise_engine::settings::settings_path(&cfg));
    assert!(!saved.files.restore_session, "B's change is saved");
    assert!(saved.files.autosave, "A's newer setting stays");
}

/// A path checker that waits until it is released, as one on an unavailable network mount
/// would (bounded by the hang guard).
fn stalled_paths(
    timeout: Option<std::time::Duration>,
) -> (Arc<(Mutex<bool>, Condvar)>, markise_engine::jobs::JobHooks) {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let held = gate.clone();
    let hooks = markise_engine::jobs::JobHooks {
        before_path_check: Some(Box::new(move || {
            let (m, cv) = &*held;
            let open = m.lock().unwrap();
            let _ = cv.wait_timeout_while(open, common::HANG_GUARD, |open| !*open).unwrap();
        })),
        path_check_timeout: timeout,
        ..Default::default()
    };
    (gate, hooks)
}

fn open_gate(gate: &(Mutex<bool>, Condvar)) {
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
}

/// Codex review of the beta.3 stack: the last session's and the recent files' paths are looked
/// at off the recovery worker; when that does not answer in time the start goes on without
/// them, with a notice, and nothing waits for it.
#[test]
fn a_stalled_path_check_gives_up_the_restore_with_a_notice() {
    let (cfg, _folder, file) = notes("stalled");
    let mut h = harness(vec![file.clone()], &cfg);
    wait_until(&mut h, "open", started);
    quit(h);
    let (gate, hooks) = stalled_paths(Some(std::time::Duration::ZERO));
    let mut h = harness_with(vec![], &cfg, |o| o.hooks = Arc::new(hooks));
    wait_until(&mut h, "start", started);
    assert!(h.state().model().is_none(), "not restored");
    let notice = h.state().banner_text().unwrap_or_default();
    assert!(notice.contains("did not answer in time"), "{notice:?}");
    assert!(h.state().recent_files().is_empty(), "recents unchecked");
    open_gate(&gate);
}

/// Codex review of the beta.3 stack: a slow path check holds up neither the start nor crash
/// recovery; once it answers, the session comes back and the recent files are listed.
#[test]
fn a_slow_path_check_restores_once_it_answers() {
    let (cfg, _folder, file) = notes("slow");
    let mut h = harness(vec![file.clone()], &cfg);
    wait_until(&mut h, "open", started);
    quit(h);
    let (gate, hooks) = stalled_paths(None);
    let mut h = harness_with(vec![], &cfg, |o| o.hooks = Arc::new(hooks));
    wait_until(&mut h, "recovery ready", |a| {
        a.theme_manager().settings_loaded() && a.session_restoring()
    });
    h.run_steps(3);
    assert!(h.state().model().is_none(), "waiting for the check");
    open_gate(&gate);
    wait_until(&mut h, "restored", |a| started(a) && a.model().is_some());
    assert_eq!(h.state().document_path(), Some(file.as_path()));
    assert!(
        h.state().recent_files().contains(&file),
        "{:?}",
        h.state().recent_files()
    );
}

/// Codex review of #290: the record is shared by every instance; one quitting after another
/// turned the setting off does not write it back from its stale copy of the setting.
#[test]
fn a_second_instance_respects_the_setting_saved_by_the_first() {
    let (cfg, _folder, file) = notes("two");
    let mut b = harness(vec![file], &cfg);
    wait_until(&mut b, "open", started);
    // instance A turns restoring off and quits (its record is removed)
    {
        let mut a = harness(vec![], &cfg);
        wait_until(&mut a, "start", started);
        a.state_mut().set_restore_session(false);
        a.run_steps(2);
        quit(a);
    }
    assert!(!session_file(&cfg).exists());
    quit(b);
    assert!(!session_file(&cfg).exists(), "B follows the saved setting");
}

/// Issue #299: an instance with a stale copy of the setting that changes another Files setting
/// does not turn restoring back on (only the changed key is written).
#[test]
fn a_stale_instance_changing_another_files_setting_keeps_restore_off() {
    use markise_ui_egui::prefs::Change;
    let (cfg, _folder, file) = notes("stale");
    let mut b = harness(vec![file], &cfg);
    wait_until(&mut b, "open", started);
    {
        let mut a = harness(vec![], &cfg);
        wait_until(&mut a, "start", started);
        a.state_mut().set_restore_session(false);
        a.run_steps(2);
        quit(a);
    }
    let autosave_on = markise_engine::settings::FileSettings {
        autosave: true,
        ..b.state().theme_manager().file_settings()
    };
    let ctx = b.ctx.clone();
    b.state_mut().apply_preference(&ctx, Change::Files(autosave_on));
    b.run_steps(2);
    quit(b);
    let saved = markise_engine::settings::Settings::load(&markise_engine::settings::settings_path(&cfg));
    assert!(saved.files.autosave, "B's change is saved");
    assert!(!saved.files.restore_session, "A's choice stays");
}

/// Codex review of #290: Files → Reset to Defaults does not reset the (General) session
/// setting, so turning restoring off does not leave that button enabled for good.
#[test]
fn restore_off_keeps_the_files_section_at_its_defaults() {
    use markise_ui_egui::prefs::{Section, section_at_defaults};
    let root = tmpdir("prefs");
    let mut h = harness(vec![], &root.join("config"));
    wait_until(&mut h, "start", started);
    assert!(section_at_defaults(Section::Files, &h.state().preference_values()));
    h.state_mut().set_restore_session(false);
    h.run_steps(2);
    assert!(!h.state().theme_manager().file_settings().restore_session);
    assert!(section_at_defaults(Section::Files, &h.state().preference_values()));
}

/// Issue #291 with #290: the folds of the document in front come back with the session.
#[test]
fn folds_come_back_with_the_session() {
    let root = tmpdir("folds");
    let cfg = root.join("config");
    let file = root.join("doc.md");
    let text = "# Top\n\n## Part\n\nHidden words.\n\n## Other\n\nShown words.\n";
    std::fs::write(&file, text).unwrap();
    let mut h = harness(vec![file.clone()], &cfg);
    wait_until(&mut h, "open", |a| started(a) && a.model().is_some());
    let part = text.find("## Part").unwrap();
    let v = h.state_mut().viewer().unwrap();
    let i = v.ed.view.model().item_at_offset(part);
    assert!(v.ed.view.fold_item(i));
    quit(h);
    let s = markise_engine::last_session::load(&session_file(&cfg)).expect("recorded");
    assert_eq!(s.documents[0].folds, [(part, markise_layout::FoldKind::Section)]);

    let mut h = harness(vec![], &cfg);
    wait_until(&mut h, "restored", |a| started(a) && a.model().is_some());
    let v = h.state_mut().viewer().unwrap();
    let starts: Vec<usize> = v.ed.view.model().cross.view_folds().iter().map(|f| f.start).collect();
    assert_eq!(starts, [part]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
}

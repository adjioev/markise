//! Backlinks in the real app (issue #288): the Backlinks view of the sidebar lists the notes of
//! the opened folder (a plain folder, no vault settings) that link to the open note, with the
//! line of each link; a click opens the linking note with the caret at the link, and saving a
//! note updates the list without the file watcher.

use crate::common;

use std::path::{Path, PathBuf};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use markise_ui_egui::{AppOptions, MarkiseApp, ViewMode};

type H = Harness<'static, MarkiseApp>;

const PLAN: &str = "# Plan\n\nBack to [[Home]].\n\nMore text.\n\nAnd again [home](../Home.md) at the end.\n";

fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("markise-backlinks-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("Sub")).unwrap();
    let d = std::fs::canonicalize(&d).unwrap();
    std::fs::write(d.join("Home.md"), "# Home\n\nSee [[Plan]] here.\n").unwrap();
    std::fs::write(d.join("Sub/Plan.md"), PLAN).unwrap();
    std::fs::write(d.join("Other.md"), "Mentions [[Plan]] too, but not `[[Home]]`.\n").unwrap();
    d
}

fn harness(dir: &Path) -> H {
    let opts = AppOptions {
        open: vec![dir.to_path_buf(), dir.join("Home.md")],
        ..common::no_watch()
    };
    Harness::builder()
        .with_size(egui::vec2(1000.0, 700.0))
        .allow_missing_glyphs()
        .build_ui_state(|ui, app: &mut MarkiseApp| app.ui(ui), MarkiseApp::new(opts))
}

fn indexed(h: &mut H) {
    common::wait_until(h, "the link index", |a| {
        a.vault_index().is_some_and(|ix| ix.backlinks().is_complete()) && a.document_path().is_some()
    });
    common::settle(h);
}

fn caret(h: &mut H) -> usize {
    h.state_mut()
        .viewer()
        .expect("a document")
        .ed
        .session
        .selection()
        .primary()
        .range()
        .start
}

#[test]
fn backlinks_list_and_open_at_the_link() {
    let dir = folder("list");
    let mut h = harness(&dir);
    indexed(&mut h);
    h.get_by_label("Backlinks").click();
    h.step();
    // Home: two links from Plan (a wikilink and a relative Markdown link); code is no link
    common::wait_for_label(&mut h, "Sub/Plan.md (2 links)");
    h.get_by_label("2 links in 1 note");
    h.get_by_label("Plan: Back to [[Home]].");
    let second = "Plan: And again [home](../Home.md) at the end.";
    h.get_by_label(second).click();
    common::wait_until(&mut h, "Plan opened", |a| {
        a.document_path().is_some_and(|p| p.ends_with("Sub/Plan.md"))
    });
    common::settle(&mut h);
    assert_eq!(caret(&mut h), PLAN.find("[home]").unwrap(), "the caret is at the link");
    // the list follows the open note: Plan is linked from Home and Other
    common::wait_for_label(&mut h, "2 links in 2 notes");
    h.get_by_label("Home.md (1 link)");
    h.get_by_label("Other.md (1 link)");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn saving_a_note_updates_the_backlinks() {
    let dir = folder("save");
    let mut h = harness(&dir);
    indexed(&mut h);
    let other_from_home = |a: &MarkiseApp| {
        a.vault_index()
            .is_some_and(|ix| ix.backlinks().of("Other.md").iter().any(|b| &*b.source == "Home.md"))
    };
    assert!(!other_from_home(h.state()));
    h.state_mut().toggle_source();
    h.step();
    assert_eq!(h.state().view_mode(), ViewMode::Source);
    h.state_mut()
        .edit_source_text(|t| *t = "# Home\n\nSee [[Plan]] and [[Other]].\n".to_string());
    h.step();
    h.state_mut().save();
    common::wait_until(&mut h, "the saved link indexed", other_from_home);
    // Home's own backlinks are unchanged
    let plan = |c: &str| ("Sub/Plan.md".to_string(), c.to_string());
    assert_eq!(
        h.state().backlinks_of_current(),
        [
            plan("Back to [[Home]]."),
            plan("And again [home](../Home.md) at the end.")
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

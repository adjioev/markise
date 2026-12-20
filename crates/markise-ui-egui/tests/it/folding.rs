//! Folding sections and code blocks in the real app (issue #291): view state only, toggled from
//! the margin, the View menu and Source mode's gutter; the caret, a search hit, outline
//! navigation and a link into a fold unfold it; kept per document for the session.
use crate::common;
use egui_kittest::Harness;
use markise_doc::Selection;
use markise_engine::search::Query;
use markise_layout::FoldKind;
use markise_ui_egui::menu::MenuAction;
use markise_ui_egui::{AppOptions, MarkiseApp, ViewMode};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const DOC: &str = "# Guide\n\nIntro words.\n\n## Setup\n\nSetup body.\n\n### Detail\n\nDetail body.\n\n\
```rust\nfn main() {\n    hidden_line();\n}\n```\n\n## Usage\n\nUsage body, see [setup](#setup).\n";

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("markise-folding-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn open_paths(paths: Vec<PathBuf>) -> Harness<'static, MarkiseApp> {
    let app = MarkiseApp::new(AppOptions {
        open: paths,
        ..common::no_watch()
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000.0, 800.0))
        .allow_missing_glyphs()
        .build_ui_state(|ui, app: &mut MarkiseApp| app.ui(ui), app);
    wait_loaded(&mut h);
    h
}

fn wait_loaded(h: &mut Harness<'static, MarkiseApp>) {
    let t = Instant::now();
    while h.state().model().is_none() || h.state().is_loading() {
        assert!(t.elapsed() < common::HANG_GUARD, "timed out waiting for the load");
        h.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    common::run(h);
}

fn open(name: &str) -> (Harness<'static, MarkiseApp>, PathBuf) {
    let path = dir(name).join("doc.md");
    std::fs::write(&path, DOC).unwrap();
    (open_paths(vec![path.clone()]), path)
}

fn shown(h: &mut Harness<'static, MarkiseApp>) -> String {
    h.state_mut().viewer().unwrap().visible_text()
}

fn item_of(h: &mut Harness<'static, MarkiseApp>, needle: &str) -> usize {
    let v = h.state_mut().viewer().unwrap();
    v.ed.view.model().item_at_offset(DOC.find(needle).unwrap())
}

/// Hovers the row of the item at `needle` and clicks its fold toggle.
fn click_toggle(h: &mut Harness<'static, MarkiseApp>, needle: &str) {
    let offset = DOC.find(needle).unwrap();
    let r = h.state_mut().viewer().unwrap().item_screen_rect(offset).unwrap();
    h.hover_at(r.center());
    h.run_steps(2);
    let item = item_of(h, needle);
    let toggle = (h.state_mut().viewer().unwrap().fold_toggles().iter())
        .find(|t| t.item == item)
        .copied()
        .expect("a fold toggle beside the row");
    let p = toggle.rect.center();
    h.hover_at(p);
    h.step();
    h.drag_at(p);
    h.step();
    h.drop_at(p);
    common::run(h);
}

fn caret_to(h: &mut Harness<'static, MarkiseApp>, at: usize) {
    let v = h.state_mut().viewer().unwrap();
    v.ed.set_selection(Selection::caret(at));
    v.ed.refresh_focus();
    common::run(h);
}

fn command(h: &mut Harness<'static, MarkiseApp>, id: &'static str) {
    let ctx = h.ctx.clone();
    h.state_mut().menu_action(&ctx, &MenuAction::Command(id));
    common::run(h);
}

#[test]
fn a_heading_toggle_folds_its_section_and_never_touches_the_file() {
    let (mut h, path) = open("toggle");
    let undo = h.state_mut().viewer().unwrap().ed.session.history().undo_len();
    click_toggle(&mut h, "## Setup");
    let text = shown(&mut h);
    assert!(text.contains("Setup") && text.contains("Usage body"), "{text}");
    assert!(!text.contains("Setup body") && !text.contains("Detail body"), "{text}");
    assert_eq!(h.state().viewed_text(), Some(DOC));
    assert!(!h.state().is_dirty());
    assert_eq!(h.state_mut().viewer().unwrap().ed.session.history().undo_len(), undo);
    // folded, the toggle stays without the pointer, and unfolds
    click_toggle(&mut h, "## Setup");
    assert!(shown(&mut h).contains("Detail body"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), DOC);
}

#[test]
fn a_code_block_folds_to_its_first_line() {
    let (mut h, _path) = open("code");
    click_toggle(&mut h, "```rust");
    let text = shown(&mut h);
    assert!(text.contains("fn main()"), "{text}");
    assert!(!text.contains("hidden_line"), "{text}");
    let item = item_of(&mut h, "```rust");
    assert_eq!(
        h.state_mut().viewer().unwrap().ed.view.folded(item),
        Some(FoldKind::Code)
    );
}

#[test]
fn menu_commands_fold_at_the_caret_and_everything() {
    let (mut h, _path) = open("menu");
    caret_to(&mut h, DOC.find("Detail body").unwrap());
    command(&mut h, "view.fold");
    let text = shown(&mut h);
    assert!(!text.contains("Detail body") && text.contains("Setup body"), "{text}");
    // the caret left what the fold hides: typing goes on in sight
    let caret = h
        .state_mut()
        .viewer()
        .unwrap()
        .ed
        .session
        .selection()
        .primary()
        .focus
        .offset;
    assert_eq!(caret, DOC.find("### Detail").unwrap() + "### Detail".len());
    command(&mut h, "view.unfold");
    assert!(shown(&mut h).contains("Detail body"));
    command(&mut h, "view.foldAll");
    let text = shown(&mut h);
    assert!(text.contains("Guide") && !text.contains("Intro words"), "{text}");
    command(&mut h, "view.unfoldAll");
    assert!(shown(&mut h).contains("Usage body"));
    assert!(!h.state().is_dirty());
}

#[test]
fn the_caret_a_search_hit_and_a_link_unfold() {
    let (mut h, _path) = open("reveal");
    click_toggle(&mut h, "## Setup");
    caret_to(&mut h, DOC.find("Detail body").unwrap());
    assert!(shown(&mut h).contains("Detail body"), "the caret");
    click_toggle(&mut h, "## Setup");
    assert!(!shown(&mut h).contains("Setup body"));
    h.state_mut().open_find(true);
    h.state_mut().set_find_query(Query {
        text: "Detail body".into(),
        ..Default::default()
    });
    common::wait_until(&mut h, "find results", |a| a.find_results().is_some());
    h.state_mut().find_next(false);
    common::run(&mut h);
    assert!(shown(&mut h).contains("Detail body"), "a search hit");
    h.state_mut().close_find();
    common::run(&mut h);
    // an anchor link to a heading in a folded section
    let v = h.state_mut().viewer().unwrap();
    v.ed.view.unfold_all();
    assert!(
        v.ed.view
            .fold_item(v.ed.view.model().item_at_offset(DOC.find("## Setup").unwrap()))
    );
    assert!(v.scroll_to_anchor("#detail"));
    common::run(&mut h);
    assert!(shown(&mut h).contains("Detail body"), "a link");
}

#[test]
fn folds_are_kept_per_document_for_the_session() {
    let d = dir("memory");
    let (a, b) = (d.join("a.md"), d.join("b.md"));
    std::fs::write(&a, DOC).unwrap();
    std::fs::write(&b, "# Other\n\nText\n").unwrap();
    let mut h = open_paths(vec![a.clone()]);
    click_toggle(&mut h, "## Setup");
    h.state_mut().open(b.clone());
    wait_loaded(&mut h);
    assert!(shown(&mut h).contains("Other"));
    h.state_mut().open(a.clone());
    wait_loaded(&mut h);
    let text = shown(&mut h);
    assert!(!text.contains("Setup body") && text.contains("Usage body"), "{text}");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), DOC);
    let kept = h.state().document_path().unwrap().to_path_buf();
    assert!(h.state().fold_memory().of(&kept).is_some());
}

#[test]
fn source_mode_folds_the_same_lines_and_its_gutter_toggles() {
    let (mut h, _path) = open("source");
    click_toggle(&mut h, "## Setup");
    h.state_mut().set_view_mode(ViewMode::Source);
    common::run(&mut h);
    let hidden = |h: &mut Harness<'static, MarkiseApp>| -> Vec<std::ops::Range<usize>> {
        let v = h.state_mut().viewer().unwrap();
        v.ed.source.as_ref().unwrap().view.hidden().to_vec()
    };
    let setup = DOC.find("## Setup").unwrap();
    let usage = DOC.find("## Usage").unwrap();
    assert_eq!(hidden(&mut h), vec![setup + "## Setup\n".len()..usage]);
    assert_eq!(h.state().viewed_text(), Some(DOC), "the text is whole");
    // the gutter: hovering shows a toggle beside each heading and the code block
    let rect = h.state().source_rect().unwrap();
    h.hover_at(rect.center());
    h.run_steps(2);
    let marks = h.state().source_fold_marks();
    let starts: Vec<usize> = marks.iter().map(|m| m.start).collect();
    assert!(starts.contains(&setup) && starts.contains(&usage), "{starts:?}");
    let mark = marks.iter().find(|m| m.start == setup).copied().unwrap();
    assert!(mark.folded);
    let p = mark.rect.center();
    h.hover_at(p);
    h.step();
    h.drag_at(p);
    h.step();
    h.drop_at(p);
    common::run(&mut h);
    assert!(hidden(&mut h).is_empty(), "unfolded from the gutter");
    // the source caret moving into a fold unfolds it
    h.hover_at(rect.center());
    h.run_steps(2);
    let usage_mark = h
        .state()
        .source_fold_marks()
        .into_iter()
        .find(|m| m.start == usage)
        .unwrap();
    let p = usage_mark.rect.center();
    h.hover_at(p);
    h.step();
    h.drag_at(p);
    h.step();
    h.drop_at(p);
    common::run(&mut h);
    assert_eq!(hidden(&mut h).len(), 1);
    let v = h.state_mut().viewer().unwrap();
    v.ed.source_set_selection(Selection::caret(DOC.find("Usage body").unwrap()));
    common::run(&mut h);
    assert!(hidden(&mut h).is_empty(), "the caret");
    assert!(!h.state().is_dirty());
}

/// Review of #298: a find hit inside a fold in Source mode unfolds it before scrolling, so the
/// hit is on screen.
#[test]
fn a_source_find_hit_in_a_fold_shows_on_screen() {
    let body: String = (0..400).map(|k| format!("line {k}\n")).collect();
    let src = format!("# Top\n\n## Long\n\n{body}\nneedle here\n\n## After\n\nend\n");
    let path = dir("source-find").join("doc.md");
    std::fs::write(&path, &src).unwrap();
    let mut h = open_paths(vec![path]);
    let v = h.state_mut().viewer().unwrap();
    let long = v.ed.view.model().item_at_offset(src.find("## Long").unwrap());
    assert!(v.ed.view.fold_item(long));
    h.state_mut().set_view_mode(ViewMode::Source);
    common::run(&mut h);
    h.state_mut().open_find(false);
    h.state_mut().set_find_query(Query {
        text: "needle".into(),
        ..Default::default()
    });
    common::wait_until(&mut h, "find results", |a| a.find_results().is_some());
    h.state_mut().find_next(false);
    common::run(&mut h);
    let line = src[..src.find("needle").unwrap()].matches('\n').count() as f32;
    let top = h.state().source_top_line().unwrap();
    assert!(
        top <= line && line < top + 30.0,
        "the hit's line {line}, top line {top}"
    );
}

type Gate = std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>;

/// Holds the loader's rest thread before it parses while the gate is closed.
fn gate_hook(gate: &Gate) -> markise_engine::load::StageHook {
    let g = gate.clone();
    std::sync::Arc::new(move |st, _| {
        if st == markise_engine::load::Stage::Parse && std::thread::current().name() == Some("markise-load-rest") {
            let (m, cv) = &*g;
            let mut held = m.lock().unwrap();
            while *held {
                held = cv.wait(held).unwrap();
            }
        }
    })
}

/// Review of #298: a document opened again in part (progressive open) gets back the folds past
/// the part once the rest is in.
#[test]
fn folds_past_the_first_part_come_back_with_the_rest() {
    let d = dir("progressive");
    let big = std::fs::canonicalize(&d).unwrap().join("big.md");
    let mut text = String::new();
    for k in 0..60 {
        text.push_str(&format!(
            "## Part {k}\n\n{}\n\n",
            "Words of a paragraph that fill the file. ".repeat(20)
        ));
    }
    std::fs::write(&big, &text).unwrap();
    let other = d.join("other.md");
    std::fs::write(&other, "# Other\n").unwrap();
    let gate: Gate = Default::default();
    let app = MarkiseApp::new(AppOptions {
        open: vec![big.clone()],
        progressive: Some(markise_engine::load::ProgressiveOpts {
            min_bytes: 16 << 10,
            prefix_bytes: 4 << 10,
        }),
        load_hook: Some(gate_hook(&gate)),
        ..common::no_watch()
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000.0, 800.0))
        .allow_missing_glyphs()
        .build_ui_state(|ui, app: &mut MarkiseApp| app.ui(ui), app);
    common::wait_until(&mut h, "the whole file", |a| {
        a.model().is_some() && !a.is_loading() && !a.is_partial()
    });
    let deep = text.find("## Part 50").unwrap();
    let v = h.state_mut().viewer().unwrap();
    v.ed.view.ensure_offset(deep);
    let i = v.ed.view.model().item_at_offset(deep);
    assert!(v.ed.view.fold_item(i));
    h.state_mut().open(other);
    wait_loaded(&mut h);
    *gate.0.lock().unwrap() = true;
    h.state_mut().open(big);
    common::wait_until(&mut h, "the first part", |a| a.is_partial());
    {
        let (m, cv) = &*gate;
        *m.lock().unwrap() = false;
        cv.notify_all();
    }
    common::wait_until(&mut h, "the rest", |a| !a.is_loading() && !a.is_partial());
    common::run(&mut h);
    let v = h.state_mut().viewer().unwrap();
    let starts: Vec<usize> = v.ed.view.model().cross.view_folds().iter().map(|f| f.start).collect();
    assert_eq!(starts, [deep]);
}

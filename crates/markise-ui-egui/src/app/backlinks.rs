//! The Backlinks view of the sidebar (issue #288): the notes of the opened folder that link to
//! the open note, each with the lines that hold the links; a click opens the linking note at
//! that place. The list comes from the vault index ([`BacklinkIndex`]), built in the background
//! from the files on disk; nothing here reads files, and the rows are rebuilt only when the index
//! or the open note changes.
//!
//! The index can be older than a note (an edit not yet read, another program's change): a click
//! looks for the link among the links near where it was read ([`locate`]); a link that cannot
//! be found opens the note at its top.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{RichText, Ui};
use markise_engine::vault::VaultIndex;
use markise_engine::vault::links::{self, Backlink, BacklinkIndex};
use markise_md::note_links::LinkDest;

use super::MarkiseApp;
use crate::sidebar::{RowKind, SideLook, virtual_rows};

/// One row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    /// A linking note: the position of its first backlink and how many it has.
    Source { first: usize, count: usize },
    /// One link: its position in [`BacklinkIndex::of`] and its number within its note.
    Mention { at: usize, nth: usize },
}

/// The rows of one note's backlinks, for the index generation and note they were built for.
struct Rows {
    generation: u64,
    rel: String,
    rows: Arc<[Row]>,
    /// Number of linking notes.
    sources: usize,
}

/// State of the Backlinks view.
#[derive(Default)]
pub(crate) struct BacklinksView {
    rows: Option<Rows>,
    /// A clicked link in another note: made once that note is shown, dropped when its open is
    /// cancelled or fails.
    pending: Option<Jump>,
}

/// Where a clicked backlink points: a note, the offset the link had when it was read, and the
/// link as written there; the vault paths of that note and of the note it links to.
#[derive(Clone, Debug)]
struct Jump {
    path: PathBuf,
    offset: usize,
    literal: Arc<str>,
    source: String,
    target: String,
}

/// How far from its old offset a moved link is looked for (bytes, each way).
const RELOCATE_WINDOW: usize = 64 << 10;

/// The offset of the link `literal` read at `offset` in `doc` now: a link (as the index reads
/// links) with the same text that still names the same note (`names_target`, issue #297), at
/// `offset` or the nearest within [`RELOCATE_WINDOW`]; `None` when there is none (the same text
/// in code or in a reference definition is no link).
fn locate(
    doc: &markise_md::Document,
    offset: usize,
    literal: &str,
    names_target: impl Fn(&LinkDest) -> bool,
) -> Option<usize> {
    let near = offset.saturating_sub(RELOCATE_WINDOW)..offset.saturating_add(RELOCATE_WINDOW);
    markise_md::note_links::links_near(doc, near)
        .into_iter()
        .filter(|l| l.offset.abs_diff(offset) <= RELOCATE_WINDOW)
        .filter(|l| l.literal == literal && names_target(&l.dest))
        .map(|l| l.offset)
        .min_by_key(|&at| at.abs_diff(offset))
}

/// Link `dest` of the note at vault path `source` names the note `target`. Without the index
/// (the folder was closed meanwhile) nothing can be told, so no link is taken for the backlink
/// and the note opens at its top (Codex review of the beta.3 stack).
fn names_note(ix: Option<&VaultIndex>, dest: &LinkDest, source: &str, target: &str) -> bool {
    ix.is_some_and(|ix| links::resolve(ix, dest, source) == Some(target))
}

impl BacklinksView {
    /// The rows for `rel`, from the cache when the index and the note are unchanged.
    fn rows(&mut self, generation: u64, rel: &str, links: &[Backlink]) -> (Arc<[Row]>, usize) {
        let fresh = self
            .rows
            .as_ref()
            .is_some_and(|r| r.generation == generation && r.rel == rel);
        if !fresh {
            let (rows, sources) = build_rows(links);
            self.rows = Some(Rows {
                generation,
                rel: rel.to_string(),
                rows: rows.into(),
                sources,
            });
        }
        let r = self.rows.as_ref().expect("rows were just built");
        (r.rows.clone(), r.sources)
    }
}

/// A source row before each linking note's mentions (`links` are grouped by note); the number
/// of linking notes.
fn build_rows(links: &[Backlink]) -> (Vec<Row>, usize) {
    let mut rows = Vec::with_capacity(links.len() * 2);
    let mut sources = 0;
    let mut i = 0;
    while i < links.len() {
        let count = links[i..].iter().take_while(|b| b.source == links[i].source).count();
        rows.push(Row::Source { first: i, count });
        rows.extend(
            (i..i + count)
                .enumerate()
                .map(|(k, at)| Row::Mention { at, nth: k + 1 }),
        );
        sources += 1;
        i += count;
    }
    (rows, sources)
}

/// "1 note" / "3 notes".
fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// A clicked row: open the note at vault path `source` with the caret at its link.
struct Pick {
    source: String,
    offset: usize,
    literal: Arc<str>,
}

impl MarkiseApp {
    /// The Backlinks view (tests): the open note's backlinks as (linking note, context).
    pub fn backlinks_of_current(&self) -> Vec<(String, String)> {
        let (Some(ix), Some(rel)) = (self.vault_index(), self.current_rel()) else {
            return Vec::new();
        };
        ix.backlinks()
            .of(&rel)
            .iter()
            .map(|b| (b.source.to_string(), b.context.to_string()))
            .collect()
    }

    /// The sidebar's Backlinks view.
    pub(super) fn backlinks_panel(&mut self, ui: &mut Ui, look: &SideLook) {
        ui.label(RichText::new("Backlinks").font(look.bold_font.clone()).color(look.text));
        let Some(ix) = self.vault_index().cloned() else {
            let note = if self.tree.is_some() {
                "Indexing the folder…"
            } else {
                "No folder open"
            };
            ui.weak(note);
            return;
        };
        let Some(rel) = self.current_rel() else {
            ui.weak("Open a note from this folder to see the notes that link to it.");
            return;
        };
        let backlinks = ix.backlinks().clone();
        let links = backlinks.of(&rel);
        let (rows, sources) = self.backlinks_view.rows(ix.generation(), &rel, links);
        ui.add_space(2.0);
        let summary = format!("{} in {}", plural(links.len(), "link"), plural(sources, "note"));
        ui.label(RichText::new(summary).font(look.small_font.clone()).color(look.muted));
        if !backlinks.is_complete() {
            ui.label(
                RichText::new("Reading notes…")
                    .font(look.small_font.clone())
                    .color(look.muted),
            );
        }
        if links.is_empty() {
            empty_note(ui, look, &backlinks);
            return;
        }
        if let Some(p) = backlink_rows(ui, look, &ix, links, &rows) {
            let jump = Jump {
                path: ix.abs(&p.source),
                offset: p.offset,
                literal: p.literal,
                source: p.source,
                target: rel,
            };
            self.open_backlink(jump);
        }
    }

    /// Opens the note of `jump` (or stays in it) and puts the caret at its link.
    fn open_backlink(&mut self, jump: Jump) {
        if self.document_path() == Some(jump.path.as_path()) {
            self.jump_to_link(&jump);
            return;
        }
        let path = jump.path.clone();
        self.backlinks_view.pending = Some(jump);
        self.open_known_file(path);
    }

    /// A document was installed: a pending backlink jump into it is made.
    pub(super) fn backlinks_installed(&mut self, path: &Path) {
        match self.backlinks_view.pending.take() {
            Some(j) if j.path == path => self.jump_to_link(&j),
            // another document came first (the open was replaced)
            _ => {}
        }
    }

    /// Per frame: a pending jump lives only while its note's open is under way — loading,
    /// waiting for an answer about unsaved changes, or saving before it. A cancelled or failed
    /// open drops it, so a later ordinary open of that note does not jump.
    pub(super) fn backlinks_poll(&mut self) {
        let Some(j) = &self.backlinks_view.pending else { return };
        if !self.open_under_way(&j.path) {
            self.backlinks_view.pending = None;
        }
    }

    /// An open of `path` is loading, waits for a question, or waits for a save.
    fn open_under_way(&self, path: &Path) -> bool {
        let then_opens = |t: &super::Then| matches!(t, super::Then::Open(p) if p == path);
        let asked = match &self.ask {
            Some(super::Ask::Unsaved(t)) => then_opens(t),
            Some(super::Ask::BlockDraft(super::block_form::DraftNext::Then(t))) => then_opens(t),
            _ => false,
        };
        let loading = self.load.as_ref().is_some_and(|l| l.path == path) || self.pending_open.iter().any(|p| p == path);
        let saving = self.saving.as_ref().is_some_and(|s| then_opens(&s.then));
        asked || loading || saving
    }

    /// Puts the caret at the link of `jump` in the open document, where it is now
    /// ([`locate`]); nowhere when it is gone (the note stays at its top).
    fn jump_to_link(&mut self, jump: &Jump) {
        let Some(d) = self.doc.as_ref() else { return };
        let doc = d
            .viewer
            .ed
            .session
            .doc()
            .as_any()
            .downcast_ref::<markise_md::Document>();
        let ix = self.vault_index().map(|ix| &**ix);
        let names_target = |d: &LinkDest| names_note(ix, d, &jump.source, &jump.target);
        if let Some(at) = doc.and_then(|doc| locate(doc, jump.offset, &jump.literal, names_target)) {
            self.jump_to(at);
        }
    }
}

/// The message of an empty list.
fn empty_note(ui: &mut Ui, look: &SideLook, backlinks: &BacklinkIndex) {
    let note = if backlinks.is_complete() {
        "No notes link here"
    } else {
        "Reading notes…"
    };
    ui.label(RichText::new(note).font(look.font.clone()).color(look.icon));
}

/// The virtualised list: a row per linking note and an indented row per link with its line.
fn backlink_rows(ui: &mut Ui, look: &SideLook, ix: &VaultIndex, links: &[Backlink], rows: &[Row]) -> Option<Pick> {
    let mut pick = None;
    virtual_rows(ui, "markise-backlinks", look.row_h, rows.len(), None, |ui, range| {
        // only the visible rows are built
        for row in &rows[range] {
            let (clicked, at) = match *row {
                Row::Source { first, count } => (source_row(ui, look, ix, &links[first], count), first),
                Row::Mention { at, nth } => (mention_row(ui, look, &links[at], nth), at),
            };
            if clicked {
                let b = &links[at];
                pick = Some(Pick {
                    source: b.source.to_string(),
                    offset: b.offset,
                    literal: b.literal.clone(),
                });
            }
        }
    });
    pick
}

/// The name a linking note is shown with: its name, or its path without `.md` when another
/// file has the same name (two `Plan.md` in different folders stay apart).
fn shown_name(ix: &VaultIndex, rel: &str) -> String {
    ix.file(rel).map_or_else(|| rel.to_string(), |f| ix.shortest_link(f))
}

/// A linking note with its number of links; a click opens it at its first link.
fn source_row(ui: &mut Ui, look: &SideLook, ix: &VaultIndex, b: &Backlink, count: usize) -> bool {
    let full = format!("{} ({})", b.source, plural(count, "link"));
    let resp = look.row_named(
        ui,
        0,
        RowKind::File { markdown: true },
        &shown_name(ix, &b.source),
        &full,
        false,
    );
    super::tags::count_badge(ui, look, resp.rect, count);
    resp.clicked()
}

/// Link `b`, the `nth` of its note: its line, indented under its note. The accessible name
/// holds the note's path and the link's number in it, so equal lines stay apart.
fn mention_row(ui: &mut Ui, look: &SideLook, b: &Backlink, nth: usize) -> bool {
    let full = format!("{} link {nth}: {}", b.source, b.context);
    let resp = look.row_named(ui, 1, RowKind::File { markdown: true }, &b.context, &full, false);
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(source: &str, offset: usize) -> Backlink {
        Backlink {
            source: source.into(),
            offset,
            literal: "[[x]]".into(),
            context: format!("line {offset}").into(),
        }
    }

    /// Review of #292 (P3): two notes with one name show their paths.
    #[test]
    fn same_names_show_their_paths() {
        let rels = ["A/Plan.md", "B/Plan.md", "Solo.md"].map(String::from);
        let ix = VaultIndex::from_rels("/v".into(), rels, 1);
        assert_eq!(shown_name(&ix, "A/Plan.md"), "A/Plan");
        assert_eq!(shown_name(&ix, "B/Plan.md"), "B/Plan");
        assert_eq!(shown_name(&ix, "Solo.md"), "Solo");
    }

    /// Review of #292 (P2, round 2): a link is found where it is now, and only a link counts:
    /// not the same text in code or a reference definition.
    #[test]
    fn links_are_located_again() {
        let at = |text: &str, offset: usize, literal: &str| {
            let doc = markise_md::Document::parse(text, markise_md::ParseOptions::default());
            locate(&doc, offset, literal, |_| true)
        };
        assert_eq!(at("ab [[x]] cd\n", 3, "[[x]]"), Some(3));
        assert_eq!(at("new text ab [[x]] cd\n", 3, "[[x]]"), Some(12));
        assert_eq!(at("[[x]] and [[x]] here\n", 9, "[[x]]"), Some(10));
        assert_eq!(at("gone\n", 3, "[[x]]"), None);
        assert_eq!(at("é[[x]]\n", 1, "[[x]]"), Some(2));
        // the shortcut reference removed, its definition kept; the same text in code
        assert_eq!(at("No link.\n\n[plan]: Plan.md\n", 0, "[plan]"), None);
        assert_eq!(at("Code `[[x]]` only.\n", 9, "[[x]]"), None);
    }

    /// Issue #297: a link whose reference definition now names another note is not the
    /// backlink any more, and a link outside the window is not taken (its top-level block
    /// reaches into the window).
    #[test]
    fn located_links_name_the_same_note_within_the_window() {
        let plan = |d: &LinkDest| *d == LinkDest::Path("Plan.md".into());
        let at = |text: &str, offset: usize, literal: &str| {
            let doc = markise_md::Document::parse(text, markise_md::ParseOptions::default());
            locate(&doc, offset, literal, plan)
        };
        assert_eq!(at("See [plan].\n\n[plan]: Plan.md\n", 4, "[plan]"), Some(4));
        assert_eq!(at("See [plan].\n\n[plan]: Other.md\n", 4, "[plan]"), None);
        let far = format!("[[x]] {}\n", "word ".repeat(40_000));
        let doc = markise_md::Document::parse(&far, markise_md::ParseOptions::default());
        assert_eq!(locate(&doc, 0, "[[x]]", |_| true), Some(0));
        assert_eq!(locate(&doc, 150_000, "[[x]]", |_| true), None, "beyond the window");
    }

    /// Codex review of the beta.3 stack: without the index no link is taken for a backlink.
    #[test]
    fn without_the_index_no_link_names_the_note() {
        let ix = VaultIndex::from_rels("/v".into(), ["Plan.md", "Notes.md"].map(String::from), 1);
        let plan = LinkDest::Path("Plan.md".into());
        assert!(names_note(Some(&ix), &plan, "Notes.md", "Plan.md"));
        assert!(!names_note(Some(&ix), &plan, "Notes.md", "Notes.md"));
        assert!(!names_note(None, &plan, "Notes.md", "Plan.md"));
    }

    #[test]
    fn rows_group_links_by_note_and_are_cached() {
        let links = [link("a.md", 1), link("a.md", 9), link("b/c.md", 4)];
        let (rows, sources) = build_rows(&links);
        assert_eq!(sources, 2);
        assert_eq!(
            rows,
            [
                Row::Source { first: 0, count: 2 },
                Row::Mention { at: 0, nth: 1 },
                Row::Mention { at: 1, nth: 2 },
                Row::Source { first: 2, count: 1 },
                Row::Mention { at: 2, nth: 1 },
            ]
        );
        let mut v = BacklinksView::default();
        let (first, _) = v.rows(1, "x.md", &links);
        assert!(Arc::ptr_eq(&first, &v.rows(1, "x.md", &links).0), "same inputs: cached");
        assert!(
            !Arc::ptr_eq(&first, &v.rows(2, "x.md", &links).0),
            "a new index: built again"
        );
        assert!(build_rows(&[]).0.is_empty());
    }
}

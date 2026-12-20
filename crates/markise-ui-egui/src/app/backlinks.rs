//! The Backlinks view of the sidebar (issue #288): the notes of the opened folder that link to
//! the open note, each with the lines that hold the links; a click opens the linking note at
//! that place. The list comes from the vault index ([`BacklinkIndex`]), built in the background
//! from the files on disk; nothing here reads files, and the rows are rebuilt only when the index
//! or the open note changes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{RichText, Ui};
use markise_engine::vault::VaultIndex;
use markise_engine::vault::links::{Backlink, BacklinkIndex};

use super::MarkiseApp;
use crate::sidebar::{RowKind, SideLook, virtual_rows};

/// One row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    /// A linking note: the position of its first backlink and how many it has.
    Source { first: usize, count: usize },
    /// One link: its position in [`BacklinkIndex::of`].
    Mention(usize),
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
    /// Put the caret at this offset once this file is shown (a mention was clicked).
    pending: Option<(PathBuf, usize)>,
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
        rows.extend((i..i + count).map(Row::Mention));
        sources += 1;
        i += count;
    }
    (rows, sources)
}

/// "1 note" / "3 notes".
fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// A clicked row: open the note at vault path `source` with the caret at `offset`.
struct Pick {
    source: String,
    offset: usize,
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
        if let Some(Pick { source, offset }) = backlink_rows(ui, look, &ix, links, &rows) {
            self.open_backlink(ix.abs(&source), offset);
        }
    }

    /// Opens the note at `abs` (or stays in it) and puts the caret at `offset`.
    fn open_backlink(&mut self, abs: PathBuf, offset: usize) {
        if self.document_path() == Some(abs.as_path()) {
            self.jump_to_char(offset);
            return;
        }
        self.backlinks_view.pending = Some((abs.clone(), offset));
        self.open_known_file(abs);
    }

    /// A document was installed: a pending backlink jump into it is made.
    pub(super) fn backlinks_installed(&mut self, path: &Path) {
        match self.backlinks_view.pending.take() {
            Some((p, offset)) if p == path => self.jump_to_char(offset),
            // another document came first (the open was cancelled or replaced)
            _ => {}
        }
    }

    /// [`MarkiseApp::jump_to`] at the character boundary at or before `offset`: the index may
    /// be older than the text (offsets come from the file as it was read).
    fn jump_to_char(&mut self, offset: usize) {
        let Some(d) = self.doc.as_ref() else { return };
        let text = d.viewer.ed.session.text();
        let mut at = offset.min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        self.jump_to(at);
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
                Row::Mention(i) => (mention_row(ui, look, ix, &links[i]), i),
            };
            if clicked {
                let b = &links[at];
                pick = Some(Pick {
                    source: b.source.to_string(),
                    offset: b.offset,
                });
            }
        }
    });
    pick
}

/// The stem of the note at `rel` (the path when the index no longer knows it).
fn stem<'a>(ix: &'a VaultIndex, rel: &'a str) -> &'a str {
    ix.file(rel).map_or(rel, |f| f.stem())
}

/// A linking note; a click opens it at its first link.
fn source_row(ui: &mut Ui, look: &SideLook, ix: &VaultIndex, b: &Backlink, count: usize) -> bool {
    let full = format!("{} ({})", b.source, plural(count, "link"));
    let resp = look.row_named(
        ui,
        0,
        RowKind::File { markdown: true },
        stem(ix, &b.source),
        &full,
        false,
    );
    resp.clicked()
}

/// One link: its line, indented under its note.
fn mention_row(ui: &mut Ui, look: &SideLook, ix: &VaultIndex, b: &Backlink) -> bool {
    let full = format!("{}: {}", stem(ix, &b.source), b.context);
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
            context: format!("line {offset}").into(),
        }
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
                Row::Mention(0),
                Row::Mention(1),
                Row::Source { first: 2, count: 1 },
                Row::Mention(2),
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

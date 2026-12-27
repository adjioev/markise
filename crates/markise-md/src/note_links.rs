//! The outgoing links of a note (spec 06 §2, backlinks issue #288): every wikilink, embed and
//! Markdown link or image in its text, with where it starts and one line of context.
//!
//! Recognition is the parser's own: the inline tree of each paragraph, heading and table cell
//! is walked, so code, math and HTML never hold a link, and reference links arrive with their
//! definitions resolved. Nothing here knows files: which note a link names is decided by the
//! folder index that reads these links.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use crate::Document;
use crate::block::{Block, BlockKind};
use crate::inline::{Inline, InlineKind, parse_inlines_shared_budget};
use crate::table::CellText;
use crate::text::Span;

/// Most links kept per note: a guard against generated or hostile files.
pub const MAX_NOTE_LINKS: usize = 5000;

/// Longest context kept per link, in characters (a window around the link on long lines).
pub const MAX_CONTEXT_CHARS: usize = 160;

/// Characters of context kept before a link when the line has to be cut.
const CONTEXT_BEFORE: usize = 60;

/// Longest destination kept (bytes): longer ones name no note and are left out of the index.
pub const MAX_DEST_BYTES: usize = 2048;

/// Most distinct destination bytes kept per note; links past it are left out.
pub const MAX_NOTE_DEST_BYTES: usize = 1 << 20;

/// Most bytes the reference links of one paragraph, heading or cell may copy from their
/// definitions while it is read for the index ([`parse_inlines_bounded`]): every reference
/// copies its definition, so a long definition used by many short references would multiply
/// the note's size. References past the budget read as text here. The tag reader uses it too.
pub const REF_EXPANSION_BUDGET: usize = 4 << 20;

/// Longest link text kept to find a link again (bytes, first line only).
pub const MAX_LITERAL_BYTES: usize = 200;

/// What a link names, as written (shared: a note's repeated destinations are one allocation).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LinkDest {
    /// A wikilink or embed target (`[[Note#Heading]]` → `Note`; never empty).
    Wiki(Arc<str>),
    /// A Markdown link or image destination (`[x](Note.md#part)` → `Note.md#part`).
    Path(Arc<str>),
}

/// One outgoing link of a note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteLink {
    pub dest: LinkDest,
    /// Byte offset of the link's first character in the note's text.
    pub offset: usize,
    /// The line the link is on, container prefixes removed, cut to [`MAX_CONTEXT_CHARS`].
    pub context: String,
    /// The link as written from `offset`: its first line, at most [`MAX_LITERAL_BYTES`] (to
    /// find it again in a changed text).
    pub literal: String,
}

/// Every outgoing link of a parsed document in text order, at most [`MAX_NOTE_LINKS`].
/// Same-note links (`[[#Heading]]`) are left out, and so are destinations longer than
/// [`MAX_DEST_BYTES`] or past [`MAX_NOTE_DEST_BYTES`].
pub fn document_links(doc: &Document) -> Vec<NoteLink> {
    let mut x = Extract::new(doc);
    for b in doc.tree() {
        x.visit(&b);
    }
    x.out
}

/// The links of the top-level blocks of `doc` that overlap `range` (bytes), in text order, read
/// as [`document_links`] reads them: finding a link again near a place without reading the
/// whole document.
pub fn links_near(doc: &Document, range: Range<usize>) -> Vec<NoteLink> {
    let mut x = Extract::new(doc);
    let mut i = doc.top_partition_point(|t| t.end() < range.start);
    while let Some(t) = doc.top(i)
        && t.start() <= range.end
    {
        x.visit(&t.to_abs());
        i += 1;
    }
    x.out
}

/// A link found in an inline tree: offset in the parsed text, kind, destination, link span end.
struct Found<'a> {
    at: usize,
    end: usize,
    wiki: bool,
    dest: &'a str,
}

/// The state of one document's extraction.
struct Extract<'d> {
    doc: &'d Document,
    /// The note's destinations, each stored once.
    dests: HashSet<Arc<str>>,
    dest_bytes: usize,
    /// What reference links may still copy of their definitions in this note (one budget for
    /// the whole traversal, issue #297).
    budget: std::cell::Cell<usize>,
    out: Vec<NoteLink>,
}

impl<'d> Extract<'d> {
    fn new(doc: &'d Document) -> Self {
        Extract {
            doc,
            dests: HashSet::new(),
            dest_bytes: 0,
            budget: std::cell::Cell::new(REF_EXPANSION_BUDGET),
            out: Vec::new(),
        }
    }

    /// The inline tree of `s`, its reference links held to the note's budget.
    fn parse(&self, s: &str) -> Vec<Inline> {
        let doc = self.doc;
        parse_inlines_shared_budget(s, doc.options(), &doc.ref_context().inline, &self.budget)
    }

    fn full(&self) -> bool {
        self.out.len() >= MAX_NOTE_LINKS
    }

    fn visit(&mut self, b: &Block) {
        if self.full() {
            return;
        }
        match &b.kind {
            BlockKind::Paragraph | BlockKind::Heading { .. } => self.leaf(b),
            BlockKind::Table { .. } => self.table(b),
            _ => {}
        }
        for c in &b.children {
            self.visit(c);
        }
    }

    /// The links of a paragraph or heading: its lines joined with `\n` are parsed as the
    /// editor parses them; content offsets map back to the source through the line spans,
    /// walked once in order.
    fn leaf(&mut self, b: &Block) {
        let text = self.doc.text();
        let content = b.content(text);
        if !content.contains('[') {
            return;
        }
        let nodes = self.parse(&content);
        let mut found = Vec::new();
        inline_links(&content, &nodes, &mut found);
        found.sort_by_key(|f| f.at);
        let mut lines = LineCursor::new(&b.lines);
        for f in found {
            let (line, col) = lines.seek(f.at);
            let literal = &content[f.at..f.end];
            self.push(&f, line.start + col, line.slice(text), col, literal);
        }
    }

    /// The links of a table, row by row and cell by cell (cells beyond the header's columns are
    /// not shown, so not read). A cell's text is parsed as the editor parses it, its `\|` read
    /// as `|` ([`CellText`], issue #297); offsets and literals are the source's.
    fn table(&mut self, b: &Block) {
        let doc = self.doc;
        let (text, opts) = (doc.text(), doc.options());
        let rows: Vec<Span> = b
            .lines
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != 1)
            .map(|(_, l)| *l)
            .collect();
        let rules = crate::table::CellRules::of(opts);
        let columns = rows
            .first()
            .map_or(0, |l| crate::table::row_cells(text, *l, rules).len());
        for line in rows {
            for cell in crate::table::row_cells(text, line, rules).into_iter().take(columns) {
                self.cell(cell, line, text);
            }
        }
    }

    /// The links of one table cell `cell` of row `line`.
    fn cell(&mut self, cell: Span, line: Span, text: &str) {
        let raw = cell.slice(text);
        if !raw.contains('[') {
            return;
        }
        let c = CellText::of(raw);
        let nodes = self.parse(&c.text);
        let mut found = Vec::new();
        inline_links(&c.text, &nodes, &mut found);
        found.sort_by_key(|f| f.at);
        for f in found {
            let (at, end) = (c.source_offset(f.at), c.source_offset(f.end));
            let offset = cell.start + at;
            self.push(&f, offset, line.slice(text), offset - line.start, &raw[at..end]);
        }
    }

    fn push(&mut self, f: &Found<'_>, offset: usize, line: &str, col: usize, literal: &str) {
        if self.full() {
            return;
        }
        let Some(dest) = self.intern(f.dest) else { return };
        let dest = if f.wiki {
            LinkDest::Wiki(dest)
        } else {
            LinkDest::Path(dest)
        };
        self.out.push(NoteLink {
            dest,
            offset,
            context: context_window(line, col),
            literal: first_line(literal, MAX_LITERAL_BYTES).to_string(),
        });
    }

    /// The shared copy of `dest`; `None` when it is too long or the note's budget is spent.
    fn intern(&mut self, dest: &str) -> Option<Arc<str>> {
        if dest.len() > MAX_DEST_BYTES {
            return None;
        }
        if let Some(d) = self.dests.get(dest) {
            return Some(d.clone());
        }
        if self.dest_bytes + dest.len() > MAX_NOTE_DEST_BYTES {
            return None;
        }
        self.dest_bytes += dest.len();
        let d: Arc<str> = dest.into();
        self.dests.insert(d.clone());
        Some(d)
    }
}

/// The links of an inline tree over `s`, images and embeds inside links included.
fn inline_links<'a>(s: &str, nodes: &'a [Inline], found: &mut Vec<Found<'a>>) {
    for n in nodes {
        let (at, end) = (n.span.start, n.span.end.min(s.len()));
        match &n.kind {
            InlineKind::WikiLink { target, .. } if !target.is_empty() => {
                found.push(Found {
                    at,
                    end,
                    wiki: true,
                    dest: target,
                });
            }
            InlineKind::Link { dest, .. } | InlineKind::Image { dest, .. } if !dest.is_empty() => {
                found.push(Found {
                    at,
                    end,
                    wiki: false,
                    dest,
                });
            }
            _ => {}
        }
        // a link's text may hold an image (`[![preview](a.md)](b.md)`)
        inline_links(s, &n.children, found);
    }
}

/// Maps content offsets (lines joined with `\n`) to lines, for offsets in increasing order:
/// each line is passed once.
struct LineCursor<'a> {
    lines: &'a [Span],
    /// The current line and the content offset it starts at.
    i: usize,
    start: usize,
}

impl<'a> LineCursor<'a> {
    fn new(lines: &'a [Span]) -> Self {
        LineCursor { lines, i: 0, start: 0 }
    }

    /// The line holding content offset `at` and the column in it.
    fn seek(&mut self, at: usize) -> (Span, usize) {
        while self.i + 1 < self.lines.len() && at > self.start + self.lines[self.i].len() {
            self.start += self.lines[self.i].len() + 1;
            self.i += 1;
        }
        let l = self.lines[self.i];
        (l, at.saturating_sub(self.start).min(l.len()))
    }
}

/// The first line of `s`, cut to at most `max` bytes at a character boundary.
fn first_line(s: &str, max: usize) -> &str {
    let s = &s[..s.find(['\n', '\r']).unwrap_or(s.len())];
    &s[..floor_boundary(s, max.min(s.len()))]
}

fn floor_boundary(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_boundary(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// `line` trimmed, or a window of it around byte `col` with `…` where it was cut. Reads at
/// most a few hundred bytes around `col`, however long the line.
pub fn context_window(line: &str, col: usize) -> String {
    let col = floor_boundary(line, col.min(line.len()));
    let lo = floor_boundary(line, col.saturating_sub(CONTEXT_BEFORE * 4));
    let hi = ceil_boundary(line, (col + MAX_CONTEXT_CHARS * 4).min(line.len()));
    let piece = &line[lo..hi];
    let chars = piece.chars().count();
    if lo == 0 && hi == line.len() && chars <= MAX_CONTEXT_CHARS {
        return line.trim().to_string();
    }
    let at = piece[..col - lo].chars().count();
    let first = at
        .saturating_sub(CONTEXT_BEFORE)
        .min(chars.saturating_sub(MAX_CONTEXT_CHARS));
    let window: String = piece.chars().skip(first).take(MAX_CONTEXT_CHARS).collect();
    let mut out = String::with_capacity(window.len() + 6);
    if lo > 0 || first > 0 {
        out.push('…');
    }
    out.push_str(window.trim());
    if hi < line.len() || first + MAX_CONTEXT_CHARS < chars {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ParseOptions;

    fn links(text: &str) -> Vec<(LinkDest, usize, String)> {
        let doc = Document::parse(text, ParseOptions::default());
        document_links(&doc)
            .into_iter()
            .map(|l| (l.dest, l.offset, l.context))
            .collect()
    }

    fn wiki(s: &str) -> LinkDest {
        LinkDest::Wiki(s.into())
    }

    fn path(s: &str) -> LinkDest {
        LinkDest::Path(s.into())
    }

    #[test]
    fn wikilinks_embeds_and_markdown_links() {
        let text = "# About [[Topic]]\n\nSee [[Plan#Goals|the plan]] and ![[Chart]].\n\
                    Also [notes](Sub/Notes%20one.md#x) and ![pic](a.png).\n";
        let got = links(text);
        let at = |s: &str| text.find(s).unwrap();
        assert_eq!(
            got,
            [
                (wiki("Topic"), at("[[Topic"), "About [[Topic]]".to_string()),
                (
                    wiki("Plan"),
                    at("[[Plan"),
                    "See [[Plan#Goals|the plan]] and ![[Chart]].".into()
                ),
                (
                    wiki("Chart"),
                    at("![[Chart"),
                    "See [[Plan#Goals|the plan]] and ![[Chart]].".into()
                ),
                (
                    path("Sub/Notes%20one.md#x"),
                    at("[notes]"),
                    "Also [notes](Sub/Notes%20one.md#x) and ![pic](a.png).".into()
                ),
                (
                    path("a.png"),
                    at("![pic]"),
                    "Also [notes](Sub/Notes%20one.md#x) and ![pic](a.png).".into()
                ),
            ]
        );
    }

    #[test]
    fn code_same_note_links_and_containers() {
        let text = "`[[Code]]` and [[#Heading]]\n\n```\n[[Fenced]]\n```\n\n> - quoted [[Deep]]\n";
        let got = links(text);
        assert_eq!(
            got,
            [(wiki("Deep"), text.find("[[Deep").unwrap(), "quoted [[Deep]]".into())]
        );
    }

    #[test]
    fn reference_links_and_tables() {
        let text = "Read [the plan][p].\n\n[p]: Plan.md\n\n| a | b |\n|---|---|\n| x | [[Cell]] |\n";
        let got = links(text);
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0].0, path("Plan.md"));
        assert_eq!(got[1].0, wiki("Cell"));
        assert_eq!(got[1].1, text.find("[[Cell").unwrap());
        assert_eq!(got[1].2, "| x | [[Cell]] |");
    }

    #[test]
    fn long_lines_are_cut_around_the_link() {
        let line = format!("{} [[Far]] {}", "word ".repeat(60), "tail ".repeat(60));
        let got = links(&line);
        let ctx = &got[0].2;
        assert!(ctx.starts_with('…') && ctx.ends_with('…'), "{ctx}");
        assert!(ctx.contains("[[Far]]"));
        assert!(ctx.chars().count() <= MAX_CONTEXT_CHARS + 2);
    }

    /// Review of #292 (P1): a long reference definition used by many short references is not
    /// copied once per reference, and destinations too long to name a note are left out.
    #[test]
    fn long_reference_definitions_are_not_multiplied() {
        let long = "x".repeat(64 << 10);
        let text = format!("[s][b] {}\n\n[a]: {long}\n[b]: Short.md\n", "[r][a] ".repeat(5000));
        let got = links(&text);
        assert_eq!(got.iter().map(|l| &l.0).collect::<Vec<_>>(), [&path("Short.md")]);
        // a definition short enough to name a note, used by so many references in one
        // paragraph that their copies would pass the budget, is left out of that paragraph
        let mid = "y".repeat(1500);
        let text = format!("{}\n\n[m]: {mid}.md\n", "[r][m] ".repeat(4000));
        let n = links(&text).len();
        assert!(n > 0 && n <= REF_EXPANSION_BUDGET / (mid.len() + 3), "{n}");
        // round 2 (P2): the tag reader has the same bound; past it, references read as text,
        // so the tags in their brackets count
        let text = format!("{}#t\n\n[a]: {long}\n", "[ #in][a] ".repeat(5000));
        let tags = crate::tags::document_tags(&Document::parse(&text, ParseOptions::default()));
        assert_eq!(tags, ["in", "t"]);
        // the same destination twice is one allocation
        let doc = Document::parse("[a](N.md) [b](N.md)\n", ParseOptions::default());
        let l = document_links(&doc);
        let (LinkDest::Path(x), LinkDest::Path(y)) = (&l[0].dest, &l[1].dest) else {
            panic!()
        };
        assert!(Arc::ptr_eq(x, y));
    }

    /// Issue #297: the reference budget is one for the whole note, not one per paragraph or
    /// cell: many paragraphs each referencing a long definition stop copying it once the
    /// note's budget is spent (for links and for tags).
    #[test]
    fn the_reference_budget_is_shared_by_the_whole_note() {
        let mid = "y".repeat(1500);
        let text = format!("{}[m]: {mid}.md\n", "[r][m]\n\n".repeat(4000));
        let n = links(&text).len();
        assert!(n > 0 && n <= REF_EXPANSION_BUDGET / (mid.len() + 3), "{n}");
        let long = "x".repeat(64 << 10);
        let text = format!("{}#t\n\n[a]: {long}\n", "[ #in][a]\n\n".repeat(200));
        let tags = crate::tags::document_tags(&Document::parse(&text, ParseOptions::default()));
        assert_eq!(tags, ["in", "t"], "references past the note's budget read as text");
    }

    /// Issue #297: a table cell's `\|` is read as `|` before reference lookup, as the editor
    /// reads it; the link's offset and literal are the source's.
    #[test]
    fn table_cells_unescape_pipes_before_reference_lookup() {
        let text = "| a |\n| - |\n| [ #inside][a\\|b] x |\n\n[a|b]: Note.md\n";
        let got = links(text);
        assert_eq!(got.iter().map(|l| &l.0).collect::<Vec<_>>(), [&path("Note.md")]);
        assert_eq!(got[0].1, text.find("[ #inside]").unwrap());
        let doc = Document::parse(text, ParseOptions::default());
        assert_eq!(document_links(&doc)[0].literal, "[ #inside][a\\|b]");
        let tags = crate::tags::document_tags(&doc);
        assert!(tags.is_empty(), "the link text is not a tag: {tags:?}");
    }

    /// Review of #292, round 2 (P1): paragraphs with many different numbers of brackets do
    /// not each get their own copy of the reference definitions (one oversized definition and
    /// many small ones).
    #[test]
    fn varied_paragraphs_share_one_reference_map() {
        // the default suite checks what is found; the time bound is the heavy suite's (#285)
        let got = links(&varied_paragraphs(64..200));
        assert_eq!(got.len(), 200 - 64);
    }

    #[test]
    #[ignore = "heavy: 4 MB of brackets against a wall-clock bound (issue #285)"]
    fn heavy_suite_varied_paragraphs_share_one_reference_map() {
        let text = varied_paragraphs(64..1400);
        let t = std::time::Instant::now();
        let got = links(&text);
        assert_eq!(got.len(), 1400 - 64);
        assert!(t.elapsed() < std::time::Duration::from_secs(10), "{:?}", t.elapsed());
    }

    /// One oversized definition, 30,000 small ones, and a paragraph per bracket count in
    /// `counts`, each ending in one reference link.
    fn varied_paragraphs(counts: Range<usize>) -> String {
        let mut text = format!("[big]: {}\n\n", "x".repeat(100_000));
        for i in 0..30_000 {
            text.push_str(&format!("[d{i}]: n{i}.md\n"));
        }
        for k in counts {
            text.push_str(&"[x] ".repeat(k));
            text.push_str("[l][d7]\n\n");
        }
        text
    }

    /// Review of #292 (P1): a note's distinct destinations are bounded in bytes.
    #[test]
    fn destination_bytes_are_bounded_per_note() {
        let text: String = (0..1000)
            .map(|i| format!("[l](n{i:04}{}.md) ", "z".repeat(2000)))
            .collect();
        let got = links(&text);
        let bytes: usize = got
            .iter()
            .map(|l| match &l.0 {
                LinkDest::Path(p) | LinkDest::Wiki(p) => p.len(),
            })
            .sum();
        assert!(!got.is_empty() && got.len() < 1000, "{}", got.len());
        assert!(bytes <= MAX_NOTE_DEST_BYTES);
    }

    /// Review of #292 (P2): one long line with many links is read in linear time (each link's
    /// line and context are found without rescanning the paragraph or the line).
    #[test]
    fn many_links_on_one_long_line_stay_linear() {
        // the default suite checks what is found; the time bound is the heavy suite's (#285)
        let got = links(&one_long_line(500));
        assert_eq!(got.len(), 500);
        assert!(got[400].2.contains("[[N400]]"));
    }

    #[test]
    #[ignore = "heavy: the note's link cap on one line against a wall-clock bound (issue #285)"]
    fn heavy_suite_many_links_on_one_long_line_stay_linear() {
        let text = one_long_line(MAX_NOTE_LINKS);
        let t = std::time::Instant::now();
        let got = links(&text);
        assert_eq!(got.len(), MAX_NOTE_LINKS);
        assert!(got[4000].2.contains("[[N4000]]"));
        assert!(t.elapsed() < std::time::Duration::from_secs(20), "{:?}", t.elapsed());
    }

    /// One line of `n` wikilinks with words between them.
    fn one_long_line(n: usize) -> String {
        let filler = "word ".repeat(80);
        (0..n).map(|i| format!("[[N{i}]] {filler}")).collect()
    }

    /// Review of #292 (P2): an image inside a link's text is a link of its own.
    #[test]
    fn images_inside_links_count() {
        let text = "[![preview](Other.md)](Target.md) [![p](Pic.md)](https://x.y) [![[Emb]]](T.md)\n";
        let dests: Vec<LinkDest> = links(text).into_iter().map(|l| l.0).collect();
        assert_eq!(
            dests,
            [
                path("Target.md"),
                path("Other.md"),
                path("https://x.y"),
                path("Pic.md"),
                path("T.md"),
                wiki("Emb")
            ]
        );
    }

    #[test]
    fn literals_find_the_link_again() {
        let doc = Document::parse("See [the\nplan](p.md) and [[X|y]].\n", ParseOptions::default());
        let l = document_links(&doc);
        assert_eq!(l[0].literal, "[the");
        assert_eq!(l[1].literal, "[[X|y]]");
    }

    /// Review of #292, round 2: links near a place are those `document_links` finds there.
    #[test]
    fn links_near_a_place() {
        let text = "[[A]]\n\nsee [[B]] and `[[C]]`\n\n[d]: D.md\n\n[[E]]\n";
        let doc = Document::parse(text, ParseOptions::default());
        let b = text.find("[[B").unwrap();
        let near: Vec<LinkDest> = links_near(&doc, b..b + 1).into_iter().map(|l| l.dest).collect();
        assert_eq!(near, [wiki("B")]);
        assert_eq!(links_near(&doc, 0..text.len()), document_links(&doc));
    }

    #[test]
    fn multi_line_paragraph_offsets() {
        let text = "> first line\n> second [[Two]] here\n";
        let got = links(text);
        assert_eq!(
            got,
            [(wiki("Two"), text.find("[[Two").unwrap(), "second [[Two]] here".into())]
        );
    }
}

//! The outgoing links of a note (spec 06 §2, backlinks issue #288): every wikilink, embed and
//! Markdown link or image in its text, with where it starts and one line of context.
//!
//! Recognition is the parser's own: the inline tree of each paragraph, heading and table cell
//! is walked, so code, math and HTML never hold a link, and reference links arrive with their
//! definitions resolved. Nothing here knows files: which note a link names is decided by the
//! folder index that reads these links.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::Document;
use crate::block::{Block, BlockKind};
use crate::inline::{Inline, InlineContext, InlineKind, parse_inlines};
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

/// Most bytes the reference links of one paragraph, heading or cell may expand to while it is
/// parsed: every reference copies its definition's destination, so a long definition used by
/// many short references would multiply the note's size. Definitions too long for this budget
/// are left out of the parse (their references then read as text here).
const REF_EXPANSION_BUDGET: usize = 4 << 20;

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
    let refs = &doc.ref_context().inline;
    let mut x = Extract {
        doc,
        refs,
        longest_def: refs.link_defs.values().map(def_len).max().unwrap_or(0),
        bounded: HashMap::new(),
        dests: HashSet::new(),
        dest_bytes: 0,
        out: Vec::new(),
    };
    for b in doc.tree() {
        x.visit(&b);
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
    refs: &'d InlineContext,
    /// Length of the longest reference definition (destination and title).
    longest_def: usize,
    /// Reference contexts without the definitions longer than a limit, by limit.
    bounded: HashMap<usize, InlineContext>,
    /// The note's destinations, each stored once.
    dests: HashSet<Arc<str>>,
    dest_bytes: usize,
    out: Vec<NoteLink>,
}

/// The bytes a reference to this definition copies.
fn def_len(d: &(String, Option<String>)) -> usize {
    d.0.len() + d.1.as_ref().map_or(0, String::len)
}

impl<'d> Extract<'d> {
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

    /// The reference context to parse `s` with: the document's, or one without definitions
    /// whose copies could exceed [`REF_EXPANSION_BUDGET`] given the references `s` may hold.
    fn refs_for(&mut self, s: &str) -> Cow<'_, InlineContext> {
        let brackets = memchr::memchr_iter(b'[', s.as_bytes()).count().max(1);
        let limit = REF_EXPANSION_BUDGET / brackets;
        if self.longest_def <= limit {
            return Cow::Borrowed(self.refs);
        }
        let refs = self.refs;
        let ctx = self.bounded.entry(limit).or_insert_with(|| InlineContext {
            link_defs: refs
                .link_defs
                .iter()
                .filter(|(_, d)| def_len(d) <= limit)
                .map(|(k, d)| (k.clone(), d.clone()))
                .collect(),
            footnotes: refs.footnotes.clone(),
        });
        Cow::Borrowed(ctx)
    }

    /// The links of a paragraph or heading: its lines joined with `\n` are parsed as the
    /// editor parses them; content offsets map back to the source through the line spans,
    /// walked once in order.
    fn leaf(&mut self, b: &Block) {
        let doc = self.doc;
        let (text, opts) = (doc.text(), doc.options());
        let content = b.content(text);
        if !content.contains('[') {
            return;
        }
        let nodes = parse_inlines(&content, opts, &self.refs_for(&content));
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
    /// not shown, so not read). A cell's text is parsed in place: a `\|` inside a link reads
    /// as the table's escape, as in the editor.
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
        let columns = rows.first().map_or(0, |l| crate::table::row_cells(text, *l).len());
        for line in rows {
            for cell in crate::table::row_cells(text, line).into_iter().take(columns) {
                let s = cell.slice(text);
                if !s.contains('[') {
                    continue;
                }
                let nodes = parse_inlines(s, opts, &self.refs_for(s));
                let mut found = Vec::new();
                inline_links(s, &nodes, &mut found);
                found.sort_by_key(|f| f.at);
                for f in found {
                    let at = cell.start + f.at;
                    self.push(&f, at, line.slice(text), at - line.start, &s[f.at..f.end]);
                }
            }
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
        let text = format!("{}\n\n[a]: {long}\n[b]: Short.md\n", "[r][a] ".repeat(5000) + "[s][b]");
        let got = links(&text);
        assert_eq!(got.iter().map(|l| &l.0).collect::<Vec<_>>(), [&path("Short.md")]);
        // a definition short enough to name a note, used by so many references in one
        // paragraph that their copies would pass the budget, is left out of that paragraph
        let mid = "y".repeat(1500);
        let text = format!("{}\n\n[m]: {mid}.md\n", "[r][m] ".repeat(4000));
        assert!(links(&text).is_empty());
        // the same destination twice is one allocation
        let doc = Document::parse("[a](N.md) [b](N.md)\n", ParseOptions::default());
        let l = document_links(&doc);
        let (LinkDest::Path(x), LinkDest::Path(y)) = (&l[0].dest, &l[1].dest) else {
            panic!()
        };
        assert!(Arc::ptr_eq(x, y));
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
        let filler = "word ".repeat(80);
        let text: String = (0..MAX_NOTE_LINKS).map(|i| format!("[[N{i}]] {filler}")).collect();
        let t = std::time::Instant::now();
        let got = links(&text);
        assert_eq!(got.len(), MAX_NOTE_LINKS);
        assert!(got[4000].2.contains("[[N4000]]"));
        assert!(t.elapsed() < std::time::Duration::from_secs(20), "{:?}", t.elapsed());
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

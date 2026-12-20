//! The outgoing links of a note (spec 06 §2, backlinks issue #288): every wikilink, embed and
//! Markdown link or image in its text, with where it starts and one line of context.
//!
//! Recognition is the parser's own: the inline tree of each paragraph, heading and table cell
//! is walked, so code, math and HTML never hold a link, and reference links arrive with their
//! definitions resolved. Nothing here knows files: which note a link names is decided by the
//! folder index that reads these links.

use crate::Document;
use crate::block::{Block, BlockKind};
use crate::inline::{Inline, InlineKind, parse_inlines};
use crate::text::Span;

/// Most links kept per note: a guard against generated or hostile files.
pub const MAX_NOTE_LINKS: usize = 5000;

/// Longest context kept per link, in characters (a window around the link on long lines).
pub const MAX_CONTEXT_CHARS: usize = 160;

/// Characters of context kept before a link when the line has to be cut.
const CONTEXT_BEFORE: usize = 60;

/// What a link names, as written.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LinkDest {
    /// A wikilink or embed target (`[[Note#Heading]]` → `Note`; never empty).
    Wiki(String),
    /// A Markdown link or image destination (`[x](Note.md#part)` → `Note.md#part`).
    Path(String),
}

/// One outgoing link of a note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteLink {
    pub dest: LinkDest,
    /// Byte offset of the link's first character in the note's text.
    pub offset: usize,
    /// The line the link is on, container prefixes removed, cut to [`MAX_CONTEXT_CHARS`].
    pub context: String,
}

/// Every outgoing link of a parsed document in text order, at most [`MAX_NOTE_LINKS`].
/// Same-note links (`[[#Heading]]`) are left out.
pub fn document_links(doc: &Document) -> Vec<NoteLink> {
    let mut out = Vec::new();
    for b in doc.tree() {
        visit(doc, &b, &mut out);
    }
    out
}

fn visit(doc: &Document, b: &Block, out: &mut Vec<NoteLink>) {
    if out.len() >= MAX_NOTE_LINKS {
        return;
    }
    match &b.kind {
        BlockKind::Paragraph | BlockKind::Heading { .. } => leaf_links(doc, b, out),
        BlockKind::Table { .. } => table_links(doc, b, out),
        _ => {}
    }
    for c in &b.children {
        visit(doc, c, out);
    }
}

/// The links of a paragraph or heading: its lines joined with `\n` are parsed as the editor
/// parses them; content offsets map back to the source through the line spans.
fn leaf_links(doc: &Document, b: &Block, out: &mut Vec<NoteLink>) {
    let text = doc.text();
    let content = b.content(text);
    if !content.contains('[') {
        return;
    }
    let nodes = parse_inlines(&content, doc.options(), &doc.ref_context().inline);
    let mut found = Vec::new();
    inline_dests(&nodes, &mut found);
    for (at, dest) in found {
        let (line, col) = line_of(&b.lines, at);
        let line_text = b.lines[line].slice(text);
        push(out, dest, b.lines[line].start + col, line_text, col);
    }
}

/// The links of a table, cell by cell as the editor reads them (cells beyond the header's
/// columns are not shown, so not read).
fn table_links(doc: &Document, b: &Block, out: &mut Vec<NoteLink>) {
    let text = doc.text();
    let rows = crate::table::cell_spans(text, b);
    let columns = rows.first().map_or(0, Vec::len);
    for cell in rows.iter().flat_map(|r| r.iter().take(columns)) {
        if !cell.slice(text).contains('[') {
            continue;
        }
        let src = markise_doc::InlineSource::Cell {
            span: *cell,
            cap: usize::MAX,
        };
        let nodes = markise_doc::FormatDoc::inline(doc, src, cell.start).nodes;
        let mut found = Vec::new();
        neutral_dests(&nodes, &mut found);
        for (rel, dest) in found {
            let at = cell.start + rel;
            let (start, end) = source_line(text, at);
            push(out, dest, at, &text[start..end], at - start);
        }
    }
}

fn push(out: &mut Vec<NoteLink>, dest: LinkDest, offset: usize, line: &str, col: usize) {
    if out.len() < MAX_NOTE_LINKS {
        out.push(NoteLink {
            dest,
            offset,
            context: context_window(line, col),
        });
    }
}

/// The links of a `markise-md` inline tree: (content offset, destination).
fn inline_dests(nodes: &[Inline], found: &mut Vec<(usize, LinkDest)>) {
    for n in nodes {
        match &n.kind {
            InlineKind::WikiLink { target, .. } if !target.is_empty() => {
                found.push((n.span.start, LinkDest::Wiki(target.clone())));
            }
            InlineKind::Link { dest, .. } | InlineKind::Image { dest, .. } if !dest.is_empty() => {
                found.push((n.span.start, LinkDest::Path(dest.clone())));
            }
            _ => inline_dests(&n.children, found),
        }
    }
}

/// The links of a neutral inline tree (a table cell): (offset from the cell start, destination).
fn neutral_dests(nodes: &[markise_doc::InlineNode], found: &mut Vec<(usize, LinkDest)>) {
    use markise_doc::InlineKind as K;
    for n in nodes {
        let at = n.source.start as usize;
        match &n.kind {
            K::WikiLink { target, .. } if !target.is_empty() => {
                found.push((at, LinkDest::Wiki(target.to_string())));
            }
            K::Image { src, by_name: true, .. } => found.push((at, LinkDest::Wiki(src.to_string()))),
            K::Link { target, .. } if !target.is_empty() => found.push((at, LinkDest::Path(target.to_string()))),
            K::Image { src, .. } if !src.is_empty() => found.push((at, LinkDest::Path(src.to_string()))),
            _ => neutral_dests(&n.children, found),
        }
    }
}

/// The line (index into `lines`) and column of content offset `at` (lines joined with `\n`).
fn line_of(lines: &[Span], at: usize) -> (usize, usize) {
    let mut start = 0;
    for (i, l) in lines.iter().enumerate() {
        let end = start + l.len();
        if at <= end || i + 1 == lines.len() {
            return (i, at.saturating_sub(start).min(l.len()));
        }
        start = end + 1;
    }
    (0, 0)
}

/// The bounds of the source line holding byte `at` (line terminator excluded).
fn source_line(text: &str, at: usize) -> (usize, usize) {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find(['\n', '\r']).map_or(text.len(), |i| at + i);
    (start, end)
}

/// `line` trimmed, or a window of it around byte `col` with `…` where it was cut.
pub fn context_window(line: &str, col: usize) -> String {
    let chars = line.chars().count();
    if chars <= MAX_CONTEXT_CHARS {
        return line.trim().to_string();
    }
    let at = line.get(..col).map_or(0, |s| s.chars().count());
    let first = at.saturating_sub(CONTEXT_BEFORE).min(chars - MAX_CONTEXT_CHARS);
    let window: String = line.chars().skip(first).take(MAX_CONTEXT_CHARS).collect();
    let mut out = String::with_capacity(window.len() + 6);
    if first > 0 {
        out.push('…');
    }
    out.push_str(window.trim());
    if first + MAX_CONTEXT_CHARS < chars {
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

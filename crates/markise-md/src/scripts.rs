//! Subscript `~x~` and superscript `^x^` (R4.3.1, issue #283).
//!
//! Scripts yield to everything else: the inline parser does not know them, and they are found
//! afterwards in the text it left plain. Both delimiters must be plain text of the same parent;
//! whatever lies between them is complete (a code span, math, a link, a URL, a review mark, a
//! strike…), so a script can enclose another construct but never cut or cross one. The same holds
//! for inline HTML elements, whose tags are nodes of their own.

use crate::inline::{Inline, InlineKind};
use crate::options::ParseOptions;
use crate::text::Span;

/// A script's delimiters in the source.
struct Pair {
    open: usize,
    close: usize,
    kind: InlineKind,
}

/// Wraps the scripts in `nodes`, parsed from `s`, and in their children.
pub(crate) fn apply_scripts(s: &str, nodes: &mut Vec<Inline>, opts: &ParseOptions) {
    if s.bytes().any(|c| script_kind(c, opts).is_some()) {
        apply_in(s, nodes, opts);
    }
}

fn apply_in(s: &str, nodes: &mut Vec<Inline>, opts: &ParseOptions) {
    for n in nodes.iter_mut() {
        apply_in(s, &mut n.children, opts);
    }
    if opts.superscript {
        split_escapes(s, nodes, &|c| c == '^');
    }
    wrap_scripts(s, nodes, opts);
}

fn script_kind(c: u8, opts: &ParseOptions) -> Option<InlineKind> {
    match c {
        b'~' if opts.subscript => Some(InlineKind::Sub),
        b'^' if opts.superscript => Some(InlineKind::Sup),
        _ => None,
    }
}

/// Wraps the scripts between siblings; a script may hold scripts of the other kind.
fn wrap_scripts(s: &str, nodes: &mut Vec<Inline>, opts: &ParseOptions) {
    let pairs = find_pairs(s, nodes, opts);
    if pairs.is_empty() {
        return;
    }
    let mut source = Cutter {
        rest: std::mem::take(nodes).into_iter(),
        held: None,
    };
    for pair in pairs {
        source.move_until(pair.open, nodes);
        source.skip_delimiter();
        let mut content = Vec::new();
        source.move_until(pair.close, &mut content);
        source.skip_delimiter();
        split_nested_escapes(s, &mut content);
        wrap_scripts(s, &mut content, opts);
        nodes.push(Inline {
            kind: pair.kind,
            span: Span::new(pair.open, pair.close + 1),
            children: content,
        });
    }
    source.move_until(usize::MAX, nodes);
}

/// The scripts of a sibling list, in order, without overlaps.
fn find_pairs(s: &str, nodes: &[Inline], opts: &ParseOptions) -> Vec<Pair> {
    let b = s.as_bytes();
    let mut pairs = Vec::new();
    let mut from = 0;
    for (i, n) in nodes.iter().enumerate() {
        if n.kind != InlineKind::Text {
            continue;
        }
        let mut p = n.span.start.max(from);
        while p < n.span.end {
            let close = script_kind(b[p], opts)
                .filter(|_| is_single(b, n.span, p))
                .and_then(|kind| Some((find_closer(s, &nodes[i..], p)?, kind)));
            if let Some((close, kind)) = close {
                pairs.push(Pair { open: p, close, kind });
                from = close + 1;
                p = from;
            } else {
                p += 1;
            }
        }
    }
    pairs
}

/// The delimiter at `p` stands alone in its text (`~~` is not a script's).
fn is_single(b: &[u8], text: Span, p: usize) -> bool {
    let before = p > text.start && b[p - 1] == b[p];
    let after = p + 1 < text.end && b[p + 1] == b[p];
    !before && !after
}

/// The delimiter closing the script opened at `open`, in the first of `nodes`: no unescaped
/// whitespace in between, and the square brackets and HTML elements there are complete.
fn find_closer(s: &str, nodes: &[Inline], open: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut brackets = 0usize;
    let mut elements = Vec::new();
    for n in nodes {
        if n.kind != InlineKind::Text {
            if has_whitespace(s, n) {
                return None;
            }
            track_elements(s, n, &mut elements)?;
            continue;
        }
        let from = n.span.start.max(open + 1);
        let text = &s[from..n.span.end];
        let mut escaped = false;
        for (i, c) in text.char_indices() {
            let p = from + i;
            if c as u32 == u32::from(b[open]) {
                let complete = brackets == 0 && elements.is_empty();
                let closes = p > open + 1 && complete && is_single(b, n.span, p);
                return closes.then_some(p);
            }
            match c {
                '[' => brackets += 1,
                ']' => brackets = brackets.checked_sub(1)?,
                c if blocks_script(c, escaped) => return None,
                _ => {}
            }
            escaped = c == '\\';
        }
    }
    None
}

/// Whitespace ends a script unless it is escaped (R4.3.1); a line break always does.
fn blocks_script(c: char, escaped: bool) -> bool {
    c == '\n' || (c.is_whitespace() && !escaped)
}

/// `n` holds whitespace a script may not contain. Escapes count only where the source is
/// text; whitespace inside an HTML tag is not content.
fn has_whitespace(s: &str, n: &Inline) -> bool {
    let source = n.span.slice(s);
    match n.kind {
        InlineKind::Html | InlineKind::Escape => false,
        InlineKind::Text => {
            let mut escaped = false;
            source.chars().any(|c| {
                let blocks = blocks_script(c, escaped);
                escaped = c == '\\';
                blocks
            })
        }
        _ => {
            // what the children do not cover: delimiters, a link's destination and title
            let mut from = n.span.start;
            for child in &n.children {
                let between = &s[from..child.span.start];
                if between.contains(char::is_whitespace) || has_whitespace(s, child) {
                    return true;
                }
                from = child.span.end;
            }
            s[from..n.span.end].contains(char::is_whitespace)
        }
    }
}

/// Follows the HTML tags in `n` with the names of the `open` elements. `None`: a tag closes an
/// element that was not opened here, so a script would cross it.
fn track_elements<'a>(s: &'a str, n: &Inline, open: &mut Vec<&'a str>) -> Option<()> {
    if n.kind != InlineKind::Html {
        return n.children.iter().try_for_each(|c| track_elements(s, c, open));
    }
    match tag(n.span.slice(s)) {
        Some(Tag::Open(name)) => open.push(name),
        Some(Tag::Close(name)) => {
            let last = open.pop()?;
            if !last.eq_ignore_ascii_case(name) {
                return None;
            }
        }
        None => {}
    }
    Some(())
}

enum Tag<'a> {
    Open(&'a str),
    Close(&'a str),
}

/// HTML elements without content or an end tag.
const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
];

/// The start or end tag `source` is; `None` for void and self-closed elements, comments and
/// the like, which are complete in themselves.
fn tag(source: &str) -> Option<Tag<'_>> {
    let inner = source.strip_prefix('<')?;
    let (inner, closing) = inner.strip_prefix('/').map_or((inner, false), |rest| (rest, true));
    let end = inner.find(|c: char| c.is_whitespace() || matches!(c, '/' | '>'))?;
    let name = &inner[..end];
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let void = VOID_ELEMENTS.iter().any(|v| v.eq_ignore_ascii_case(name));
    match closing {
        _ if void => None,
        true => Some(Tag::Close(name)),
        false if source.ends_with("/>") => None,
        false => Some(Tag::Open(name)),
    }
}

/// Turns escaped whitespace in a script's content into escapes, at every level.
fn split_nested_escapes(s: &str, nodes: &mut Vec<Inline>) {
    for n in nodes.iter_mut() {
        split_nested_escapes(s, &mut n.children);
    }
    split_escapes(s, nodes, &char::is_whitespace);
}

/// Turns a backslash before a character `escapable` accepts into an escape, in plain text.
/// Only scripts know these escapes, so the inline parser leaves them as text.
fn split_escapes(s: &str, nodes: &mut Vec<Inline>, escapable: &dyn Fn(char) -> bool) {
    let next_escape = |from: usize, end: usize| {
        s[from..end].match_indices('\\').find_map(|(i, _)| {
            let c = s[from + i + 1..end].chars().next().filter(|c| escapable(*c))?;
            Some((from + i, from + i + 1 + c.len_utf8()))
        })
    };
    let is_text = |n: &Inline| n.kind == InlineKind::Text;
    if !nodes
        .iter()
        .any(|n| is_text(n) && next_escape(n.span.start, n.span.end).is_some())
    {
        return;
    }
    for n in std::mem::take(nodes) {
        if !is_text(&n) {
            nodes.push(n);
            continue;
        }
        let mut start = n.span.start;
        while let Some((from, to)) = next_escape(start, n.span.end) {
            push_leaf(nodes, InlineKind::Text, start, from);
            push_leaf(nodes, InlineKind::Escape, from, to);
            start = to;
        }
        push_leaf(nodes, InlineKind::Text, start, n.span.end);
    }
}

fn push_leaf(out: &mut Vec<Inline>, kind: InlineKind, start: usize, end: usize) {
    if start < end {
        out.push(Inline {
            kind,
            span: Span::new(start, end),
            children: Vec::new(),
        });
    }
}

/// Hands out a sibling list piece by piece, cutting text nodes at the delimiters.
struct Cutter {
    rest: std::vec::IntoIter<Inline>,
    /// The rest of a node that was cut.
    held: Option<Inline>,
}

impl Cutter {
    fn next(&mut self) -> Option<Inline> {
        self.held.take().or_else(|| self.rest.next())
    }

    /// Moves everything before the offset `end` to `out`.
    fn move_until(&mut self, end: usize, out: &mut Vec<Inline>) {
        while let Some(mut n) = self.next() {
            if n.span.start >= end {
                self.held = Some(n);
                return;
            }
            if n.span.end > end {
                push_leaf(out, InlineKind::Text, n.span.start, end);
                n.span.start = end;
                self.held = Some(n);
                return;
            }
            out.push(n);
        }
    }

    /// Drops the one-byte delimiter the next text node starts with.
    fn skip_delimiter(&mut self) {
        if let Some(mut n) = self.next() {
            n.span.start += 1;
            self.held = (n.span.start < n.span.end).then_some(n);
        }
    }
}

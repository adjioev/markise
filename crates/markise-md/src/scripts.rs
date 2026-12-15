//! Subscript `~x~` and superscript `^x^` (R4.3.1, issue #283).
//!
//! Scripts yield to everything else: the inline parser does not know them, and they are found
//! afterwards in the text it left plain. Both delimiters must be plain text of the same parent;
//! whatever lies between them is complete (a code span, math, a link, a URL, a review mark, a
//! strike…), so a script can enclose another construct but never cut or cross one.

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
        split_escapes(s, nodes, b'^');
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
    let pairs = find_pairs(s.as_bytes(), nodes, opts);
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
        split_escapes(s, &mut content, b' ');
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
fn find_pairs(b: &[u8], nodes: &[Inline], opts: &ParseOptions) -> Vec<Pair> {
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
                .and_then(|kind| Some((find_closer(b, &nodes[i..], p)?, kind)));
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
/// whitespace in between, and the square brackets there are balanced.
fn find_closer(b: &[u8], nodes: &[Inline], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for n in nodes {
        if n.kind != InlineKind::Text {
            let source = &b[n.span.start..n.span.end];
            if n.kind != InlineKind::Escape && source.iter().any(u8::is_ascii_whitespace) {
                return None;
            }
            continue;
        }
        let mut p = n.span.start.max(open + 1);
        while p < n.span.end {
            match b[p] {
                c if c == b[open] => {
                    let closes = p > open + 1 && depth == 0 && is_single(b, n.span, p);
                    return closes.then_some(p);
                }
                b'[' => depth += 1,
                b']' => depth = depth.checked_sub(1)?,
                b'\\' if p + 1 < n.span.end && b[p + 1] == b' ' => p += 1,
                b' ' | b'\t' | b'\n' => return None,
                _ => {}
            }
            p += 1;
        }
    }
    None
}

/// Turns `\c` in plain text into escapes. They mean something only to scripts, so the inline
/// parser leaves them as text.
fn split_escapes(s: &str, nodes: &mut Vec<Inline>, c: u8) {
    let pattern = [b'\\', c];
    let has_escape = |n: &Inline| {
        let source = &s.as_bytes()[n.span.start..n.span.end];
        n.kind == InlineKind::Text && source.windows(2).any(|w| w == pattern)
    };
    if !nodes.iter().any(has_escape) {
        return;
    }
    for n in std::mem::take(nodes) {
        if n.kind != InlineKind::Text {
            nodes.push(n);
            continue;
        }
        let mut start = n.span.start;
        let mut p = start;
        while p + 1 < n.span.end {
            if s.as_bytes()[p..p + 2] != pattern {
                p += 1;
                continue;
            }
            push_leaf(nodes, InlineKind::Text, start, p);
            push_leaf(nodes, InlineKind::Escape, p, p + 2);
            p += 2;
            start = p;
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

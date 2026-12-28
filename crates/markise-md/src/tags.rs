//! Tags (spec 06 §10, ADR 0027): `#tag` in text and `tags:` in front matter.
//!
//! Recognition inside inline content is a pass over the parsed text runs
//! ([`crate::inline::parse_inlines`], [`ParseOptions::tags`](crate::ParseOptions::tags)): what
//! is code, math, HTML, a link or a URL is never a text run, so it never holds a tag. This
//! module holds the character rules, the front-matter reader and [`document_tags`], which the
//! folder index uses, so the index and the editor agree on what a tag is. The source is never
//! rewritten: a tag is a read-only view of its bytes.

use std::cell::Cell;
use std::collections::HashSet;

use crate::Document;
use crate::block::{Block, BlockKind};
use crate::inline::InlineKind;
use crate::note_links::REF_EXPANSION_BUDGET;

/// Longest tag body taken (bytes): a guard against pathological input, far above any real tag.
pub const MAX_TAG_LEN: usize = 256;

/// A character of a tag body: letters, combining marks and digits of any script, `_`, `-`, `/`,
/// other symbols such as emoji, and the zero-width joiner of emoji sequences.
pub fn is_tag_char(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/');
    }
    use unicode_properties::{GeneralCategory, GeneralCategoryGroup, UnicodeGeneralCategory};
    c == '\u{200D}'
        || matches!(
            c.general_category_group(),
            GeneralCategoryGroup::Letter | GeneralCategoryGroup::Mark | GeneralCategoryGroup::Number
        )
        || c.general_category() == GeneralCategory::OtherSymbol
}

/// The length in bytes of the tag body at the start of `s` (the text right after `#`), or
/// `None` when no tag starts there (V10.1): the body ends at the first character that is not
/// a tag character; a `/` that would end the body or start an empty segment is not part of
/// it; a body of digits only (`#1984`) is no tag.
pub fn body_len(s: &str) -> Option<usize> {
    let mut end = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !is_tag_char(c) || i + c.len_utf8() > MAX_TAG_LEN {
            break;
        }
        if c == '/' && chars.peek().is_none_or(|&(_, n)| n == '/' || !is_tag_char(n)) {
            break;
        }
        end = i + c.len_utf8();
    }
    let body = &s[..end];
    (!body.is_empty() && body.starts_with(|c: char| c != '/') && !body.chars().all(|c| c.is_numeric())).then_some(end)
}

/// Whether a tag may start at a `#` preceded by `before` (`None`: the start of the content):
/// at the start, after whitespace or after `(` (V10.1), or right after an emphasis delimiter
/// (`**#tag**`, the boundary rule of bare URLs). `a#b` and URL fragments are no tags.
pub fn may_start_after(before: Option<char>) -> bool {
    before.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '*' | '_' | '~' | '='))
}

/// The tag at byte `pos` of `s` (`s[pos]` is `#`): the end of the tag (exclusive), or `None`.
pub fn tag_at(s: &str, pos: usize) -> Option<usize> {
    if s.as_bytes().get(pos) != Some(&b'#') || !may_start_after(s[..pos].chars().next_back()) {
        return None;
    }
    body_len(&s[pos + 1..]).map(|n| pos + 1 + n)
}

/// The comparison key of a tag: lower case (tags are case-insensitive, V10.3).
pub fn fold(tag: &str) -> String {
    tag.to_lowercase()
}

/// A front-matter item as a tag body: quotes and one leading `#` removed, trimmed. `None` when
/// it is not a whole tag (it holds whitespace or other characters a tag cannot have, V10.2).
fn item_tag(item: &str) -> Option<String> {
    let t = unquote(item.trim());
    let t = t.trim();
    let t = t.strip_prefix('#').unwrap_or(t);
    let t = t.strip_suffix('/').unwrap_or(t);
    (body_len(t) == Some(t.len())).then(|| t.to_string())
}

fn unquote(v: &str) -> &str {
    let b = v.as_bytes();
    if b.len() >= 2 && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\'')) {
        &v[1..v.len() - 1]
    } else {
        v
    }
}

/// A `key: value` line at the top level of the front matter: the key (unquoted) and the value.
fn top_key(line: &str) -> Option<(&str, &str)> {
    if line.starts_with([' ', '\t', '-', '#']) {
        return None;
    }
    let colon = line.find(':')?;
    let key = unquote(line[..colon].trim());
    Some((key, &line[colon + 1..]))
}

/// A value with a trailing ` # comment` removed (not inside quotes or brackets of a flow list).
fn strip_comment(v: &str) -> &str {
    let mut quote = None;
    let mut prev_ws = true;
    for (i, c) in v.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '#') if prev_ws => return v[..i].trim_end(),
            _ => {}
        }
        prev_ws = c.is_whitespace();
    }
    v
}

/// Splits a flow list's inner text on commas outside quotes.
fn flow_items(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut quote = None;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, ',') => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// The tags of front matter `content` (the lines between the delimiters, V9.2, V10.2): the
/// values of `tags` and `tag` (any letter case) as a flow list `[a, b]`, a block list of
/// `- item` lines, or a scalar split on commas and whitespace (`a, b c`). Items are tag bodies
/// with an optional leading `#`; an item that is not a whole tag is ignored. Other keys,
/// nested values and anything not understood are ignored.
pub fn front_matter_tags(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut lines = content.lines().peekable();
    while let Some(line) = lines.next() {
        let line = line.trim_start_matches('\u{FEFF}').trim_end();
        let Some((key, value)) = top_key(line) else { continue };
        if !key.eq_ignore_ascii_case("tags") && !key.eq_ignore_ascii_case("tag") {
            continue;
        }
        let value = strip_comment(value.trim());
        if value.is_empty() {
            // a block list: `- item` lines, indented or not, until the next key
            while let Some(next) = lines.peek() {
                let t = next.trim();
                if t.is_empty() || t.starts_with('#') {
                    lines.next();
                    continue;
                }
                let Some(item) = t
                    .strip_prefix('-')
                    .filter(|r| r.is_empty() || r.starts_with([' ', '\t']))
                else {
                    break;
                };
                lines.next();
                out.extend(item_tag(strip_comment(item.trim())));
            }
        } else if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            out.extend(flow_items(inner).into_iter().filter_map(item_tag));
        } else if value.starts_with(['"', '\'']) {
            out.extend(item_tag(value));
        } else {
            out.extend(
                value
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|s| !s.is_empty())
                    .filter_map(item_tag),
            );
        }
    }
    out
}

/// Most distinct tags kept per note: a guard against generated or hostile files (a real note has
/// a handful), so the index of one note stays small.
pub const MAX_NOTE_TAGS: usize = 1000;

/// The tags of one note in order, each once (compared by [`fold`]; the first casing wins),
/// at most [`MAX_NOTE_TAGS`]. Linear: the keys seen are kept in a set.
#[derive(Default)]
struct Collected {
    tags: Vec<String>,
    seen: HashSet<String>,
}

impl Collected {
    fn full(&self) -> bool {
        self.tags.len() >= MAX_NOTE_TAGS
    }

    fn push(&mut self, tag: &str) {
        if !self.full() && self.seen.insert(fold(tag)) {
            self.tags.push(tag.to_string());
        }
    }

    /// The tags of inline nodes (`s`: the content the spans point into).
    fn inline(&mut self, s: &str, nodes: &[crate::inline::Inline]) {
        for n in nodes {
            match &n.kind {
                InlineKind::Tag => self.push(&s[n.span.start + 1..n.span.end]),
                _ => self.inline(s, &n.children),
            }
        }
    }
}

/// Every tag of a parsed document (spec 06 §6, V10.1–V10.3): front-matter tags first, then the
/// `#tags` of its text in order, each once (compared without regard to case; the first casing
/// is kept). Inline tags are found as the editor finds them (the document's own parse options),
/// with one bound for untrusted folders: reference links copy at most
/// [`REF_EXPANSION_BUDGET`] bytes of definitions in the whole note (issue #297), and references
/// past it read as text. Table cells are read as the editor reads them, `\|` as `|`. Front-matter
/// tags are read whatever the options say.
pub fn document_tags(doc: &Document) -> Vec<String> {
    let budget = Cell::new(REF_EXPANSION_BUDGET);
    let mut out = Collected::default();
    for b in doc.tree() {
        visit_tags(doc, &b, &budget, &mut out);
    }
    out.tags
}

/// The inline tree of `s`, its reference links held to the note's `budget`.
fn bounded(s: &str, doc: &Document, budget: &Cell<usize>) -> Vec<crate::inline::Inline> {
    crate::inline::parse_inlines_shared_budget(s, doc.options(), &doc.ref_context().inline, budget)
}

/// The tags of block `b` and its children (see [`document_tags`]).
fn visit_tags(doc: &Document, b: &Block, budget: &Cell<usize>, out: &mut Collected) {
    if out.full() {
        return;
    }
    let text = doc.text();
    let opts = doc.options();
    match &b.kind {
        BlockKind::FrontMatter { .. } => {
            for t in front_matter_tags(&b.content(text)) {
                out.push(&t);
            }
        }
        BlockKind::Paragraph | BlockKind::Heading { .. } if opts.tags => {
            let c = b.content(text);
            if c.contains('#') {
                out.inline(&c, &bounded(&c, doc, budget));
            }
        }
        BlockKind::Table { .. } if opts.tags => {
            // cell by cell (inline Markdown never spans cells), each as the editor reads it:
            // `\|` is a `|`; a row's cells beyond the header's are not shown, so not read
            let rows = crate::table::cell_spans(text, b, crate::table::CellRules::of(opts));
            let columns = rows.first().map_or(0, Vec::len);
            for cell in rows.iter().flat_map(|r| r.iter().take(columns)) {
                let c = crate::table::CellText::of(cell.slice(text));
                if c.text.contains('#') {
                    out.inline(&c.text, &bounded(&c.text, doc, budget));
                }
            }
        }
        _ => {}
    }
    for c in &b.children {
        visit_tags(doc, c, budget, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bodies() {
        assert_eq!(body_len("idea today"), Some(4));
        assert_eq!(body_len("1984"), None);
        assert_eq!(body_len("y1984"), Some(5));
        assert_eq!(body_len("a/b/c."), Some(5));
        assert_eq!(body_len("tag/"), Some(3));
        assert_eq!(body_len("a//b"), Some(1));
        assert_eq!(body_len("/a"), None);
        assert_eq!(body_len(""), None);
        assert_eq!(body_len(" x"), None);
        assert_eq!(body_len("snake_case-x,"), Some(12));
        assert_eq!(body_len("привет!"), Some("привет".len()));
        assert_eq!(body_len("日本語"), Some("日本語".len()));
        assert_eq!(body_len("🚀ship"), Some("🚀ship".len()));
        assert_eq!(body_len("a.b"), Some(1));
    }

    #[test]
    fn starts() {
        assert_eq!(tag_at("#a", 0), Some(2));
        assert_eq!(tag_at("x #a", 2), Some(4));
        assert_eq!(tag_at("(#a)", 1), Some(3));
        assert_eq!(tag_at("a#b", 1), None);
        assert_eq!(tag_at("/#frag", 1), None);
        assert_eq!(tag_at("# a", 0), None);
    }

    #[test]
    fn front_matter_forms() {
        assert_eq!(front_matter_tags("tags: [a, b/c]"), ["a", "b/c"]);
        assert_eq!(front_matter_tags("tags:\n  - a\n  - \"#b\"\ntitle: x"), ["a", "b"]);
        assert_eq!(front_matter_tags("tags:\n- a\n- b # note\nother: 1"), ["a", "b"]);
        assert_eq!(front_matter_tags("tags: [has space, ok]"), ["ok"]);
        assert_eq!(front_matter_tags("tags: one, two three"), ["one", "two", "three"]);
        assert_eq!(front_matter_tags("tag: single"), ["single"]);
        assert_eq!(front_matter_tags("Tags: '#quoted'"), ["quoted"]);
        assert_eq!(front_matter_tags("tags: [\"a, b\", c]"), ["c"]);
        assert_eq!(
            front_matter_tags("title: x\n  tags: [nested]\ntags: a # comment"),
            ["a"]
        );
        assert_eq!(front_matter_tags("tags:\n\nnext: [x]"), Vec::<String>::new());
        assert_eq!(front_matter_tags("tags: [1984, x1]"), ["x1"]);
    }
}

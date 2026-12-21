//! Neutral block and inline views (ADR 0006 §1.3, §1.4): what layout, caret and commands may
//! know about a document without knowing its format.
//!
//! - [`LeafView`]: one leaf with its container chain and content lines (caret/commands);
//! - [`FlatEvent`]: the block structure as an event stream ([`crate::FormatDoc::flatten`]),
//!   item-relative (each leaf carries its top-level block's origin and relative spans), from
//!   which `markise-layout` builds its items;
//! - [`RichInline`]: the inline tree with marker ranges and **rendered values** (the text a
//!   renderer shows for each leaf node), offsets relative to a caller-chosen base;
//! - [`TableView`], [`HeadingInfo`]: tables and outline contributions;
//! - [`SourceMap`]: rendered text ↔ source pieces of one text fragment (ADR 0006 §2.3).

use std::fmt::Write as _;
use std::ops::Range;

use crate::text::Span;

/// Callout (admonition) kinds; Markdown's GFM alerts map onto the first five.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CalloutKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
    Other(Box<str>),
}

/// The theme colour of a callout (the order of the theme's alert colours, then the quote's).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CalloutAccent {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
    Quote,
}

/// The icon of a callout, drawn by layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CalloutIcon {
    Pencil,
    Info,
    Bulb,
    Star,
    Check,
    Question,
    Warning,
    Cross,
    Bolt,
    Bug,
    List,
    Quote,
    Lines,
    Task,
}

/// How a callout's header shows (ADR 0025). The first line of the quote's first leaf holds its
/// tag: `title` and `tag_end` are offsets into that line, so the view does not depend on where
/// the block is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CalloutView {
    pub accent: CalloutAccent,
    /// `None`: no icon (a bare alert draws its name only).
    pub icon: Option<CalloutIcon>,
    /// `None`: not foldable; else whether it starts open.
    pub open: Option<bool>,
    /// The written title on the first line.
    pub title: Option<std::ops::Range<u32>>,
    /// End of the tag on the first line.
    pub tag_end: u32,
    /// The title when none is written.
    pub label: Box<str>,
}

/// A container around a leaf, outermost first in [`LeafView::containers`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ContainerKind {
    Quote,
    Callout(CalloutKind),
    List { ordered: bool },
    ListItem { ordered: bool, task: Option<bool> },
    Footnote,
}

/// A named container around a position ([`crate::FormatDoc::named_containers_at`]). Its name
/// and arguments are uninterpreted: Markise has no list of names. Absolute spans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedContainer {
    pub name: Box<str>,
    pub args: Box<str>,
    /// The opening line (its syntax only, no line terminator).
    pub opener: Span,
    /// The closing line (its syntax only, no line terminator).
    pub closer: Span,
}

/// A section of a document ([`crate::FormatDoc::section_at`], ADR 0026): what lies between two
/// boundaries a format recognises. Absolute offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionAt {
    /// Its place among the document's sections, from 0.
    pub index: usize,
    /// The boundary that opens it (its syntax, no line terminator). The first section has none.
    pub boundary: Option<Span>,
    /// Where its content starts: after its boundary or the format's document header.
    pub start: usize,
    /// Where the next section's boundary starts, or the end of the text.
    pub end: usize,
}

/// One `key: value` of a section's metadata, as written.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SectionPair {
    pub key: String,
    pub value: String,
    /// Where the value stands in the text, without the blanks around it.
    pub value_span: Span,
}

/// A line of a section's metadata that does not fit its grammar.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FlaggedLine {
    /// The start of the line (absolute).
    pub at: usize,
    /// The start of the line's text, for showing it.
    pub text: String,
    /// What is wrong, in words.
    pub reason: &'static str,
}

/// What a section's metadata says, in the order written. Absolute spans.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SectionMetadata {
    /// The opening line (its syntax only, no line terminator).
    pub opener: Span,
    /// The closing line (its syntax only, no line terminator).
    pub closer: Span,
    pub pairs: Vec<SectionPair>,
    pub flagged: Vec<FlaggedLine>,
}

impl SectionMetadata {
    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs.iter().find(|p| p.key == key).map(|p| p.value.as_str())
    }
}

/// Optional display semantics supplied by a format for otherwise raw markup.
/// These describe presentation, not a parser change; source spans remain authoritative.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RawPresentation {
    DisclosureStart { title: String, open: bool },
    DisclosureSummary { title: String },
    DisclosureEnd { count: usize },
    Comment,
}

/// Kind of a leaf block.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LeafKind {
    Paragraph,
    Heading {
        level: u8,
    },
    CodeBlock {
        info: Box<str>,
    },
    Math,
    /// Raw markup of the format (e.g. an HTML block).
    RawBlock,
    ThematicBreak,
    Table {
        columns: u16,
    },
    /// Document metadata (front matter, Org property drawers).
    Metadata,
    Toc,
    /// A reference/link definition (usually hidden).
    Definition,
    /// The opening or closing line of a named container that holds its content as sibling
    /// leaves (Markdown: a paired `:::name` … `:::`, ADR 0018). Structure, not text: joins never
    /// reach into it and the keyboard does not edit it outside source mode.
    ContainerMarker {
        close: bool,
    },
}

impl LeafKind {
    /// Short neutral name used by debug trees and tests.
    pub fn name(&self) -> String {
        match self {
            LeafKind::Paragraph => "para".into(),
            LeafKind::Heading { level } => format!("h{level}"),
            LeafKind::CodeBlock { info } => format!("code[{info}]"),
            LeafKind::Math => "math".into(),
            LeafKind::RawBlock => "raw".into(),
            LeafKind::ThematicBreak => "hr".into(),
            LeafKind::Table { columns } => format!("table{columns}"),
            LeafKind::Metadata => "meta".into(),
            LeafKind::Toc => "toc".into(),
            LeafKind::Definition => "def".into(),
            LeafKind::ContainerMarker { close: false } => "marker-open".into(),
            LeafKind::ContainerMarker { close: true } => "marker-close".into(),
        }
    }
}

/// A leaf block in outline: what [`LeafView`] says but its lines, of which only the first and the
/// count (folding asks this on every frame, for blocks of any size).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafOutline {
    pub kind: LeafKind,
    pub span: Span,
    /// The first content line.
    pub first_line: Option<Span>,
    pub line_count: usize,
    /// It stands in no container.
    pub at_root: bool,
}

impl LeafOutline {
    /// The outline of a full view.
    pub fn of(leaf: &LeafView) -> LeafOutline {
        LeafOutline {
            kind: leaf.kind.clone(),
            span: leaf.span,
            first_line: leaf.lines.first().copied(),
            line_count: leaf.lines.len(),
            at_root: leaf.containers.is_empty(),
        }
    }
}

/// A leaf block as seen through the seam.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeafView {
    pub kind: LeafKind,
    /// From the first byte of the block (after container prefixes) to the end of its content.
    pub span: Span,
    /// Content span of each physical line (container prefixes excluded).
    pub lines: Vec<Span>,
    /// Enclosing containers, outermost first.
    pub containers: Vec<ContainerKind>,
    /// `true` when the leaf's first line carries a literal-line hint.
    pub hinted: bool,
}

impl LeafView {
    /// From the first content byte to the end of the last content line (`span.start..` for a
    /// leaf without lines).
    pub fn content(&self) -> Span {
        match (self.lines.first(), self.lines.last()) {
            (Some(f), Some(l)) => Span::new(f.start, l.end.max(f.start)),
            _ => Span::new(self.span.start, self.span.start),
        }
    }
    /// The leaf's own syntax before its content (ATX `## `); it can end after the span (the
    /// space of an empty heading `## `).
    pub fn leading_syntax(&self) -> Span {
        Span::new(self.span.start, self.content().start.max(self.span.start))
    }
    /// The leaf's own syntax after its last content line, inside its span (a setext underline
    /// line, an ATX closing sequence).
    pub fn trailing_syntax(&self) -> Span {
        let last = self.lines.last().map_or(self.span.end, |x| x.end);
        Span::new(last.min(self.span.end), self.span.end)
    }
}

/// Kind of an inline node.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum InlineKind {
    Text,
    Emph,
    Strong,
    Underline,
    Strike,
    Highlight,
    Sub,
    Sup,
    Code,
    Link {
        target: Box<str>,
        title: Option<Box<str>>,
    },
    Image {
        src: Box<str>,
        title: Option<Box<str>>,
        /// The size the source asks for, in CSS pixels: a width, and a height when given (the
        /// image keeps its proportions within them). `None`: its own size.
        size: Option<(u32, Option<u32>)>,
        /// `src` is a file name looked up like a wikilink target (any folder of the opened
        /// folder) before it is read as a path relative to the document: a Markdown embed
        /// `![[name.png]]`.
        by_name: bool,
    },
    /// Inline math; `display`: display style (e.g. Markdown `$$…$$` inside a paragraph) while
    /// still positioned inline.
    Math {
        display: bool,
    },
    FootnoteRef {
        label: Box<str>,
    },
    /// A link to another document by name (wikilink, spec 06 V2.1): `target` as written
    /// (trimmed; may be empty for a same-document link), `subpath` after the first `#`. Its
    /// markers are the opening and closing brackets; `content` is the text between them, and
    /// its one child holds the collapsed label (display text, or target and subpath).
    WikiLink {
        target: Box<str>,
        subpath: Option<Box<str>>,
    },
    /// A tag (`#name` in Markdown, spec 06 §10): `name` without the `#`. No markers: its one
    /// `Text` child shows the whole source as written (byte for byte), drawn as a pill.
    Tag {
        name: Box<str>,
    },
    RawInline,
    /// A keyboard key name, with source markers and rich children.
    Keyboard,
    /// Non-rendered annotation, shown as muted source while editing.
    Comment,
    Break {
        hard: bool,
    },
    /// A review mark (CriticMarkup in Markdown, ADR 0012): a suggested insertion, deletion
    /// or substitution, a highlight or a comment. Its markers are the opening and closing
    /// delimiters (a substitution also has its separator as the middle marker). Insertions,
    /// deletions and highlights hold their parsed content as children; a comment holds one
    /// `Text` child with its text; a substitution holds exactly two children,
    /// [`CriticKind::Old`] then [`CriticKind::New`] (marker-less containers of the old and
    /// the new text).
    Critic(CriticKind),
    /// Atomic substitution (entity, escape, emoji…): one caret stop over its source range.
    Atom,
}

/// Kind of a review mark ([`InlineKind::Critic`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CriticKind {
    /// Suggested insertion (`{++…++}`).
    Insert,
    /// Suggested deletion (`{--…--}`).
    Delete,
    /// Suggested replacement (`{~~old~>new~~}`); children: [`CriticKind::Old`], [`CriticKind::New`].
    Substitute,
    /// Highlighted passage (`{==…==}`), usually followed by a comment.
    Highlight,
    /// Comment (`{>>…<<}`).
    Comment,
    /// The old text of a substitution (child of [`CriticKind::Substitute`]).
    Old,
    /// The new text of a substitution (child of [`CriticKind::Substitute`]).
    New,
}

impl CriticKind {
    /// Short name used by debug trees and tests (`insert`, `delete`, …).
    pub fn name(self) -> &'static str {
        match self {
            CriticKind::Insert => "insert",
            CriticKind::Delete => "delete",
            CriticKind::Substitute => "substitute",
            CriticKind::Highlight => "highlight",
            CriticKind::Comment => "comment",
            CriticKind::Old => "old",
            CriticKind::New => "new",
        }
    }

    /// A suggestion the user can accept or reject.
    pub fn is_suggestion(self) -> bool {
        matches!(self, CriticKind::Insert | CriticKind::Delete | CriticKind::Substitute)
    }
}

/// One inline node. Ranges are byte offsets relative to the request's base
/// ([`InlineSource`]; for [`crate::FormatDoc::inlines`] the leaf's first content byte), so
/// they stay valid when text above the leaf changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineNode {
    pub kind: InlineKind,
    pub source: Range<u32>,
    /// The content between the markers (equal to `source` for marker-less nodes).
    pub content: Range<u32>,
    /// Marker ranges (e.g. the two `**` of strong text).
    pub markers: Vec<Range<u32>>,
    pub children: Vec<InlineNode>,
    /// The rendered value of a leaf node — a range of [`RichInline::text`]: the text of
    /// `Text`, the substitution of an `Atom` (entity, escape, emoji), the normalised content of
    /// `Code`, the TeX of `Math`, the markup of `RawInline`, the alt text of `Image`; empty for
    /// containers and breaks.
    pub text: Range<u32>,
}

impl InlineNode {
    /// A marker-less leaf node.
    pub fn leaf(kind: InlineKind, source: Range<u32>, text: Range<u32>) -> Self {
        InlineNode {
            kind,
            content: source.clone(),
            source,
            markers: Vec::new(),
            children: Vec::new(),
            text,
        }
    }
}

/// The neutral inline tree of one leaf (or cell, or segment).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RichInline {
    pub nodes: Vec<InlineNode>,
    /// Pool of rendered values ([`InlineNode::text`]).
    pub text: String,
}

impl RichInline {
    /// The rendered value of `n`.
    #[inline]
    pub fn value(&self, n: &InlineNode) -> &str {
        &self.text[n.text.start as usize..n.text.end as usize]
    }

    /// Plain rendered text of `nodes` (alt texts, outline entries): leaf values concatenated,
    /// breaks as spaces.
    pub fn plain(&self, nodes: &[InlineNode]) -> String {
        fn go(r: &RichInline, nodes: &[InlineNode], out: &mut String) {
            for n in nodes {
                match &n.kind {
                    InlineKind::Comment => {}
                    InlineKind::Break { .. } => out.push(' '),
                    InlineKind::Image { .. } => out.push_str(r.value(n)),
                    _ if n.children.is_empty() => out.push_str(r.value(n)),
                    _ => go(r, &n.children, out),
                }
            }
        }
        let mut out = String::new();
        go(self, nodes, &mut out);
        out
    }

    /// Compact dump: `strong[0..8 m:0..2,6..8](text[2..6])`.
    pub fn debug(&self) -> String {
        fn go(n: &InlineNode, out: &mut String) {
            let name = match &n.kind {
                InlineKind::Link { .. } => "link".to_string(),
                InlineKind::Image { .. } => "image".to_string(),
                InlineKind::FootnoteRef { .. } => "fnref".to_string(),
                InlineKind::WikiLink { .. } => "wikilink".to_string(),
                InlineKind::Tag { .. } => "tag".to_string(),
                InlineKind::Critic(k) => format!("critic.{}", k.name()),
                InlineKind::Math { .. } => "math".to_string(),
                InlineKind::Break { hard } => if *hard { "hardbreak" } else { "softbreak" }.to_string(),
                k => format!("{k:?}").to_lowercase(),
            };
            let _ = write!(out, "{name}[{}..{}", n.source.start, n.source.end);
            if !n.markers.is_empty() {
                let m: Vec<String> = n.markers.iter().map(|m| format!("{}..{}", m.start, m.end)).collect();
                let _ = write!(out, " m:{}", m.join(","));
            }
            out.push(']');
            if !n.children.is_empty() {
                out.push('(');
                for (i, c) in n.children.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    go(c, out);
                }
                out.push(')');
            }
        }
        let mut out = String::new();
        for (i, n) in self.nodes.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            go(n, &mut out);
        }
        out
    }
}

/// What [`crate::FormatDoc::inline`] builds an inline tree for.
#[derive(Clone, Copy, Debug)]
pub enum InlineSource<'a> {
    /// Content lines (absolute spans, container prefixes excluded) joined with line breaks: a
    /// whole leaf, or a part of one (a segment of a very large paragraph, a callout body).
    Lines(&'a [Span]),
    /// One table cell (absolute span of its raw content), shown truncated to at most `cap`
    /// bytes (a truncated cell gets a synthetic ` …`).
    Cell { span: Span, cap: usize },
}

// ---- block structure (flatten) -------------------------------------------------------------

/// Marker of a list item.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ListMarker {
    Bullet,
    /// Ordered item: its number and delimiter (`.` / `)`).
    Number {
        n: u64,
        delim: char,
    },
    Task {
        checked: bool,
    },
}

/// A container opened in the [`FlatEvent`] stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlatContainer {
    Quote {
        callout: Option<std::sync::Arc<CalloutView>>,
    },
    List {
        ordered: bool,
        tight: bool,
    },
    ListItem {
        marker: ListMarker,
    },
    Footnote {
        label: Box<str>,
    },
    /// A named container (ADR 0018). Emitted around each top-level block it holds, so it may
    /// open and close many times; the markers carry the name.
    Card,
}

/// A leaf in the [`FlatEvent`] stream. Spans are relative to `origin` (the origin of the
/// enclosing top-level block): absolute offset = `origin` + relative offset.
#[derive(Clone, Debug)]
pub struct FlatLeaf<'a> {
    pub kind: LeafKind,
    pub origin: usize,
    /// From the first byte of the block (after container prefixes) to the end of its content.
    pub span: Span,
    /// Content span of each physical line (container prefixes excluded).
    pub lines: &'a [Span],
    /// Index of the enclosing top-level block.
    pub top: usize,
}

impl FlatLeaf<'_> {
    /// Absolute span of the leaf.
    #[inline]
    pub fn abs_span(&self) -> Span {
        Span::new(self.origin + self.span.start, self.origin + self.span.end)
    }
    /// Absolute content lines.
    pub fn abs_lines(&self) -> impl ExactSizeIterator<Item = Span> + '_ {
        let o = self.origin;
        self.lines.iter().map(move |l| Span::new(o + l.start, o + l.end))
    }
}

/// One event of [`crate::FormatDoc::flatten`]: the leaves in document order with their
/// container chains as balanced `Open`/`Close` pairs.
#[derive(Clone, Debug)]
pub enum FlatEvent<'a> {
    Open(FlatContainer),
    /// A container whose beginning lies before the emitted region
    /// ([`crate::FormatDoc::flatten_region`]): its first-leaf decorations (list marker, quote
    /// start, footnote label) are already spent.
    Resume(FlatContainer),
    Close,
    Leaf(FlatLeaf<'a>),
    /// The innermost open container (a list item or footnote) has no leaf at all; `span`
    /// (absolute) is the container's own span.
    Empty {
        span: Span,
        top: usize,
    },
}

// ---- tables and outline --------------------------------------------------------------------

/// Column alignment of a table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColumnAlign {
    #[default]
    None,
    Left,
    Center,
    Right,
}

/// A fenced code block (spec 02 §7): its opening fence, info string and content lines, for the
/// language field and copying the code. Absolute spans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeFenceView {
    /// The opening fence line (from the fence characters, container prefixes excluded,
    /// trailing whitespace excluded).
    pub opener: Span,
    /// The trimmed info string. Without one, an empty span right after the fence characters
    /// (where a new info string goes).
    pub info: Span,
    /// Content lines without their terminators (container prefixes and fence indentation
    /// excluded).
    pub lines: Vec<Span>,
}

impl CodeFenceView {
    /// The language: the first word of the info string (spec 01 R3.5.2), as an absolute span
    /// (empty at `info.start` when there is none).
    pub fn lang(&self, text: &str) -> Span {
        let info = self.info.slice(text);
        let end = info.find(char::is_whitespace).unwrap_or(info.len());
        Span::new(self.info.start, self.info.start + end)
    }

    /// The code as stored: the content lines joined with the line endings that follow them in
    /// the source (no terminator after the last line; empty for an empty block).
    pub fn content(&self, text: &str) -> String {
        let mut out = String::new();
        for (i, l) in self.lines.iter().enumerate() {
            if i > 0 {
                let prev = self.lines[i - 1];
                out.push_str(if text[prev.end..].starts_with("\r\n") {
                    "\r\n"
                } else {
                    "\n"
                });
            }
            out.push_str(l.slice(text));
        }
        out
    }
}

/// A table leaf: column alignments and the physical rows (absolute spans; row 0 is the header,
/// row 1 the delimiter row when the format has one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableView {
    pub aligns: Vec<ColumnAlign>,
    pub rows: Vec<Span>,
}

impl TableView {
    pub fn columns(&self) -> usize {
        self.aligns.len().max(1)
    }
}

/// What a heading contributes to the outline and anchors (ADR 0006 §7.4).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct HeadingInfo {
    /// Plain rendered text (untrimmed).
    pub text: String,
    /// Anchor key: the base slug (compared case-insensitively).
    pub key: String,
}

// ---- source maps ---------------------------------------------------------------------------

/// How a piece of rendered text relates to the source (ADR 0006 §2.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PieceKind {
    /// Byte-for-byte copy of the source.
    Visible,
    /// A revealed marker (byte-for-byte; only present while revealed).
    Marker,
    /// One atomic substitution (entity, escape, emoji, line break, transformed text): the whole
    /// rendered range maps to the whole source range.
    Atom,
    /// Generated text without source (bullets, decorations, TOC entries); snaps to `source`
    /// (an empty range: the adjacent caret stop).
    Synthetic,
}

/// One piece of a [`SourceMap`]: `text` (bytes of the fragment's rendered text) ↔ `source`
/// (item-relative source bytes).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MapPiece {
    pub text: Range<u32>,
    pub source: Range<u32>,
    pub kind: PieceKind,
}

/// Item-relative source map of one text fragment: sorted, non-overlapping pieces by `text`.
/// Rendered bytes without a piece (e.g. padding) have no source.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SourceMap {
    pub pieces: Vec<MapPiece>,
}

impl SourceMap {
    /// Appends a piece, merging it into the previous one when both are `Visible` and
    /// contiguous in text and source.
    pub fn push(&mut self, text: Range<u32>, source: Range<u32>, kind: PieceKind) {
        if text.is_empty() && kind != PieceKind::Synthetic {
            return;
        }
        if kind == PieceKind::Visible
            && let Some(last) = self.pieces.last_mut()
            && last.kind == PieceKind::Visible
            && last.text.end == text.start
            && last.source.end == source.start
        {
            last.text.end = text.end;
            last.source.end = source.end;
            return;
        }
        self.pieces.push(MapPiece { text, source, kind });
    }

    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    /// Rendered byte `t` → item-relative source offset (`None` when `t` has no source).
    /// Inside a `Visible`/`Marker` piece byte for byte; inside an `Atom` the source start
    /// (its end for `t` at the piece end); `Synthetic` pieces map to their (empty) source.
    pub fn to_source(&self, t: u32) -> Option<u32> {
        let i = self.pieces.partition_point(|p| p.text.end < t);
        let p = self.pieces.get(i)?;
        if t < p.text.start {
            return None;
        }
        Some(match p.kind {
            PieceKind::Visible | PieceKind::Marker => p.source.start + (t - p.text.start),
            PieceKind::Atom if t >= p.text.end => p.source.end,
            PieceKind::Atom | PieceKind::Synthetic => p.source.start,
        })
    }

    /// Item-relative source offset `s` → rendered byte. A source position inside a hidden
    /// marker or prefix maps to the nearest rendered boundary after it (before it at the end
    /// of the fragment); inside an atom to the atom's start (its end at the atom's end).
    pub fn to_text(&self, s: u32) -> Option<u32> {
        let mut best: Option<u32> = None;
        for p in &self.pieces {
            if p.kind == PieceKind::Synthetic {
                continue;
            }
            if s >= p.source.start && s <= p.source.end {
                return Some(match p.kind {
                    PieceKind::Visible | PieceKind::Marker => p.text.start + (s - p.source.start),
                    _ if s == p.source.end => p.text.end,
                    _ => p.text.start,
                });
            }
            if p.source.start > s {
                return Some(p.text.start);
            }
            best = Some(p.text.end);
        }
        best
    }

    /// The pieces of rendered range `r`, re-based to start at 0 (for a fragment shaped from a
    /// part of a text, e.g. one justified row).
    pub fn slice(&self, r: Range<u32>) -> SourceMap {
        let mut out = SourceMap::default();
        for p in &self.pieces {
            let a = p.text.start.max(r.start);
            let b = p.text.end.min(r.end);
            if a > b || (a == b && !(p.text.is_empty() && p.text.start >= r.start && p.text.start < r.end)) {
                continue;
            }
            let source = match p.kind {
                PieceKind::Visible | PieceKind::Marker => {
                    p.source.start + (a - p.text.start)..p.source.start + (b - p.text.start)
                }
                _ => p.source.clone(),
            };
            out.pieces.push(MapPiece {
                text: a - r.start..b - r.start,
                source,
                kind: p.kind,
            });
        }
        out
    }
}

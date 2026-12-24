//! Layout of one [`Item`](crate::Item) into positioned primitives.
//!
//! Text is described backend-neutrally ([`StyledText`]) and shaped through the [`TextShaper`]
//! seam (ADR 0005 T2) into [`TextBlock`]s (parley, ADR 0005 T9). Coordinates in a [`BlockLayout`] are relative to the item's
//! top-left corner (left edge of the content column).

use std::ops::Range;
use std::sync::Arc;

use epaint::text::{FontData, FontDefinitions, FontFamily};
use epaint::{Color32, Pos2, Rect, Stroke, emath::Align, pos2, vec2};
use markise_doc::{
    CalloutView, ColumnAlign, CriticKind, FormatDoc, InlineKind, InlineNode, InlineSource, PieceKind, RichInline,
    SourceMap, Span,
};
use markise_theme::{BoxStyle, Rgba, TextAlign, TextTransform, Theme, TokenKind, TokenRun};

use crate::diagram::DiagramState;
use crate::math::{MATH_SCALE, MathBox, MathQuery, MathState};
use crate::model::{Container, DocModel, Gap, ItemKind, Marker, Segment as BlockSegment};
use crate::text::{FontRole, FragmentId, FragmentKind, StyledText, TextBlock, TextShaper, TextStyle};
use crate::{
    FAMILY_BODY, FAMILY_BOLD, FAMILY_HEADING, FAMILY_HEADING_BOLD, FAMILY_MONO, FAMILY_MONO_BOLD, FAMILY_SIDEBAR,
    FAMILY_SIDEBAR_BOLD,
};

/// Long code blocks and TOCs are split into text blocks of this many lines so painting can
/// skip the off-screen parts of a block taller than the viewport.
pub const CHUNK_LINES: usize = 48;

/// Emoji-presentation characters: egui has no color emoji font, so themes' emoji in generated
/// content (`content: "💡"`) would render as small monochrome outlines.
fn is_emoji(c: char) -> bool {
    // Emoji_Presentation characters (default emoji style); text-style dingbats such as
    // `❝` or `✓` stay drawable
    matches!(c as u32,
        0x1F000..=0x1FAFF
            | 0xFE0F
            | 0x200D
            | 0x231A..=0x231B
            | 0x23E9..=0x23EC
            | 0x23F0
            | 0x23F3
            | 0x25FD..=0x25FE
            | 0x2614..=0x2615
            | 0x2648..=0x2653
            | 0x267F
            | 0x2693
            | 0x26A1
            | 0x26AA..=0x26AB
            | 0x26BD..=0x26BE
            | 0x26C4..=0x26C5
            | 0x26CE
            | 0x26D4
            | 0x26EA
            | 0x26F2..=0x26F3
            | 0x26F5
            | 0x26FA
            | 0x26FD
            | 0x2705
            | 0x270A..=0x270B
            | 0x2728
            | 0x274C
            | 0x274E
            | 0x2753..=0x2755
            | 0x2757
            | 0x2795..=0x2797
            | 0x27B0
            | 0x27BF
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55)
}

/// Whether generated content (`::before`/`::after` text of a theme) can be drawn: every
/// character has a glyph in the font chain and none is an emoji. Undrawable content is
/// skipped (and listed in the theme report) instead of showing tofu or odd fallbacks.
pub fn generated_drawable(text: &str, mut has_glyph: impl FnMut(&str) -> bool) -> bool {
    !text.chars().any(is_emoji) && has_glyph(text)
}

/// The theme's generated content strings that cannot be drawn with the current fonts:
/// (where, text).
pub fn undrawable_generated(theme: &Theme, shaper: &mut dyn TextShaper) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (i, d) in theme.heading_decor.iter().enumerate() {
        let role = if theme.headings[i].bold {
            FontRole::HeadingBold
        } else {
            FontRole::Heading
        };
        let font = TextStyle::new(theme.headings[i].size, theme.headings[i].size, role, Color32::BLACK);
        for (what, t) in [("::before", &d.prefix), ("::after", &d.suffix)] {
            if let Some(t) = t.as_deref().filter(|t| !t.trim().is_empty())
                && !generated_drawable(t.trim(), |s| shaper.has_glyphs(&font, s))
            {
                out.push((format!("h{}{what}", i + 1), t.to_string()));
            }
        }
    }
    if let Some(t) = theme.quote_prefix.as_deref().filter(|t| !t.trim().is_empty()) {
        let font = TextStyle::new(theme.font_size, theme.font_size, FontRole::Body, Color32::BLACK);
        if !generated_drawable(t.trim(), |s| shaper.has_glyphs(&font, s)) {
            out.push(("blockquote::before".into(), t.to_string()));
        }
    }
    out
}

/// Load state of an image, as far as layout is concerned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageState {
    /// Not decoded yet: a placeholder is laid out.
    Pending,
    /// Decoded; natural size in pixels.
    Ready {
        size: [u32; 2],
    },
    Failed(String),
}

/// Image size provider (the UI owns decoding and textures); also the source of rendered math
/// ([`crate::math`]).
pub trait Images {
    /// `src` is the resolved path or URL.
    fn state(&self, src: &str) -> ImageState;

    /// Render state of a formula; asking queues it for rendering (cheap when cached or queued).
    /// Default: no math renderer (formulas stay styled source).
    fn math(&self, _q: &MathQuery) -> MathState {
        MathState::Unavailable
    }
}

/// Every image pending (tests, headless measurement).
pub struct NoImages;

impl Images for NoImages {
    fn state(&self, _src: &str) -> ImageState {
        ImageState::Pending
    }
}

/// A positioned drawing primitive.
#[derive(Clone, Debug)]
pub enum Prim {
    /// Shaped text placed with its anchor at `pos` (see [`crate::text`]).
    Text {
        pos: Pos2,
        frag: FragmentId,
        text: Arc<dyn TextBlock>,
    },
    Rect {
        rect: Rect,
        fill: Color32,
        stroke: Stroke,
        radius: f32,
    },
    Line {
        a: Pos2,
        b: Pos2,
        stroke: Stroke,
    },
    /// A block as its site draws it ([`crate::native::SitePicture`]): drawn by the host, which has it.
    Picture {
        rect: Rect,
        id: u64,
    },
    /// A package's icon on a native block ([`crate::native`]): drawn by the host, which has it.
    Icon {
        rect: Rect,
        name: Arc<str>,
        tint: Color32,
    },
    Circle {
        center: Pos2,
        radius: f32,
        fill: Color32,
        stroke: Stroke,
    },
    Checkbox {
        rect: Rect,
        checked: bool,
        border: Color32,
        fill: Color32,
    },
    /// A polyline or polygon (diagrams). Filled polygons are convex or nearly so (epaint
    /// fills convex paths); `dash` = dash and gap length of the stroke.
    Path {
        points: Vec<Pos2>,
        closed: bool,
        fill: Color32,
        stroke: Stroke,
        dash: Option<[f32; 2]>,
    },
    /// An image; the UI draws the texture when available, otherwise `placeholder`.
    Image {
        rect: Rect,
        src: String,
        placeholder: Color32,
        /// Its source in the document, relative to the item's start.
        source: Range<u32>,
    },
    /// A rendered formula's bitmap (padding included); `key` names it in the renderer's cache,
    /// `query` lets the painter ask for it again after an eviction.
    Math {
        rect: Rect,
        key: u64,
        query: Arc<MathQuery>,
        /// Paint only inside this rectangle (table cells).
        clip: Option<Rect>,
    },
}

/// A clickable link inside a text primitive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkHit {
    /// Index of the [`Prim::Text`] in [`BlockLayout::prims`].
    pub prim: usize,
    /// Byte range in the text block's text.
    pub range: Range<usize>,
    pub target: String,
}

/// A review comment shown in the item (ADR 0012): where its bubble glyph (or, while its
/// source is revealed, its raw text) is, which source it stands for and its text, so the
/// viewer can show it as a card in the margin or a popover.
#[derive(Clone, Debug, PartialEq)]
pub struct CommentHit {
    /// Item-local rectangle of the glyph (revealed: of the first row of the raw text).
    pub rect: Rect,
    /// Item-relative source of the whole mark (`{>>…<<}`) and of its text.
    pub source: Range<u32>,
    pub content: Range<u32>,
    /// The comment's text, lines separated by `\n` (plain text, as written).
    pub text: Arc<str>,
    /// The caret is inside: the raw source is shown.
    pub revealed: bool,
}

/// Result of laying out one item.
#[derive(Clone, Debug, Default)]
pub struct BlockLayout {
    /// Total height including the gap above the item.
    pub height: f32,
    /// The gap above the item's content (part of [`BlockLayout::height`]): a click there is
    /// between this item and the one before it (issue #166).
    pub gap: f32,
    pub prims: Vec<Prim>,
    pub links: Vec<LinkHit>,
    /// Clickable header of a collapsible block (front matter).
    pub toggle: Option<Rect>,
    /// Task checkboxes (item-local rectangles) and the list item each belongs to, as the
    /// ordinal among the leaf's enclosing list items (0 = outermost): one leaf can draw the
    /// boxes of several items (`- [ ] - [x] a`).
    pub tasks: Vec<(Rect, u16)>,
    /// Caret anchor of an item without rendered text (empty paragraph or heading, ADR 0006
    /// §2.2 "explicit anchors"): the caret rectangle (item-local, zero width) and the
    /// item-relative source offset it stands for.
    pub empty_anchor: Option<(Rect, u32)>,
    /// Caret rectangle (item-local) of the editor-only empty paragraph shown after the item
    /// ([`ItemFocus::virtual_after`], ADR 0006 §2.2).
    pub virtual_caret: Option<Rect>,
    /// Review comments of the item (glyph positions and texts, ADR 0012).
    pub comments: Vec<CommentHit>,
    /// The row reserved under a rendered diagram (item-local) for its hover controls, so they
    /// never cover the picture (issue #174).
    pub diagram_controls: Option<Rect>,
    /// The top edge of the card this item opens (item-local, left and right ends).
    pub card_top: Option<(Pos2, Pos2)>,
    /// A native view's grounds and bars in this item, bottom first. They go through
    /// [`merged_bands`], not the prims: one block's are one rectangle however many items it has.
    pub bands: Vec<Band>,
    /// Where a section's boundary has its row: its controls stand there.
    pub divider_mid: Option<f32>,
    /// The warning on the card this item opens (item-local).
    pub warning: Option<Rect>,
    /// The quiet reason this card shows no picture (item-local).
    pub note: Option<Rect>,
    /// The plaque this item shows (item-local).
    pub plaque: Option<Rect>,
    /// Where the buttons of a practised block go (item-local, on its closer).
    pub practice_row: Option<Rect>,
    /// The line or lines of a practised answer, its control and text (item-local).
    pub practice_answer: Option<Rect>,
}

impl BlockLayout {
    /// Estimated heap bytes held (shaped text dominates), for the cache's memory bound.
    pub fn cost(&self) -> usize {
        let mut b = std::mem::size_of::<Self>() + self.prims.len() * std::mem::size_of::<Prim>();
        for p in &self.prims {
            match p {
                Prim::Text { text, .. } => b += text.cost(),
                Prim::Path { points, .. } => b += points.capacity() * std::mem::size_of::<Pos2>(),
                _ => {}
            }
        }
        for l in &self.links {
            b += 32 + l.target.len();
        }
        for c in &self.comments {
            b += std::mem::size_of::<CommentHit>() + c.text.len();
        }
        b
    }

    /// It shows a block as a picture (ADR 0023).
    pub fn has_picture(&self) -> bool {
        self.prims.iter().any(|p| matches!(p, Prim::Picture { .. }))
    }

    /// Target of the link at item-local position `pos`, if any.
    pub fn link_at(&self, pos: Pos2) -> Option<&str> {
        for l in &self.links {
            if let Some(Prim::Image { rect, .. }) = self.prims.get(l.prim)
                && rect.contains(pos)
            {
                return Some(&l.target);
            }
            let Some(Prim::Text { pos: p, text, .. }) = self.prims.get(l.prim) else {
                continue;
            };
            let local = (pos - *p).to_pos2();
            let Some(bi) = text.char_at(local) else {
                continue;
            };
            if l.range.contains(&bi) {
                return Some(&l.target);
            }
        }
        None
    }
}

/// Parameters that, together with the item, fully determine its layout.
#[derive(Clone, Copy, Debug)]
pub struct LayoutParams<'a> {
    pub theme: &'a Theme,
    /// Width of the content column in points.
    pub width: f32,
    /// Paired disclosure header and child indentation, supplied by the view.
    pub disclosure: Option<(&'a str, bool)>,
    pub disclosure_depth: usize,
    /// A foldable callout's header (its first leaf): whether it is open now.
    pub callout_open: Option<bool>,
    /// A code block the reader folded (issue #291), on the items showing its first line: only
    /// that line shows, the last of them with a note saying how many lines follow.
    pub code_folded: Option<CodeFold>,
    /// Collapsible block (front matter) expanded.
    pub expanded: bool,
    /// Highlight runs of a code item (content offsets, see [`crate::highlight`]); `None` =
    /// plain.
    pub code_runs: Option<&'a [TokenRun]>,
    /// Editing state of the focused item (marker reveal, virtual paragraph); `None` for every
    /// other item.
    pub focus: Option<&'a ItemFocus>,
    /// State of a diagram item ([`crate::diagram`]); `None` = shown as source.
    pub diagram: Option<&'a DiagramState>,
    /// Physical pixels per point (rendered math is sized in pixels).
    pub ppp: f32,
    /// Which wikilink targets exist (unresolved links are styled apart).
    pub links: &'a dyn crate::links::LinkTargets,
    /// How review marks are shown (issue #88).
    pub review: ReviewView,
    /// The view of the block around the item, when it shows natively (ADR 0021).
    pub native: Option<crate::native::NativeParams<'a>>,
    /// Why the block this item opens is outside what it declares (ADR 0021).
    pub warnings: Option<&'a [String]>,
    /// The block's picture, instead of what it holds (ADR 0023).
    pub site: Option<crate::view::SiteLook>,
    /// Why the card this item opens shows no picture.
    pub note: Option<&'a str>,
    /// What a section makes of this item: a boundary's divider, a metadata block's plaque (ADR 0026).
    pub section: Option<crate::view::SectionLook<'a>>,
    /// The outline's entries a table of contents leaves out, by their place in it (ADR 0024).
    pub toc_hidden: Option<&'a [bool]>,
}

/// What a folded code block's item shows (see [`LayoutParams::code_folded`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeFold {
    /// The lines the fold hides.
    pub hidden_lines: usize,
    /// The last item of those showing the first line: the box closes and the note stands under it.
    pub last: bool,
}

/// How review marks (CriticMarkup, ADR 0012) are shown in the rendered view (issue #88). Display
/// only: the text is never changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReviewView {
    /// Highlights, comment glyphs (with cards in the UI) and coloured suggestions.
    #[default]
    All,
    /// Comment glyphs and coloured suggestions; no highlight tint (and no cards in the UI).
    Simple,
    /// The text as if every suggestion were accepted; comments and highlights hidden.
    Final,
    /// The text as if every suggestion were rejected; comments and highlights hidden.
    Original,
}

impl ReviewView {
    /// A clean preview of the text (Final, Original): the marks are not shown at all.
    pub fn is_clean(self) -> bool {
        matches!(self, ReviewView::Final | ReviewView::Original)
    }
}

/// Layout input of the item holding the caret (ADR 0006 §2.4): part of that item's cache key
/// only, so caret moves that keep it unchanged cost no layout.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ItemFocus {
    /// Item-relative source ranges of the inline nodes whose markers are shown
    /// ([`reveal_set`]).
    pub reveal: Vec<Range<u32>>,
    pub raw_source: bool,
    /// Show the editor-only empty paragraph after the item (the caret is in it).
    pub virtual_after: bool,
    /// Containers around the item the virtual paragraph has left (a list counts as two
    /// levels: list and item; ADR 0006 §2.2, `virt - 1`): it is drawn at their indentation.
    pub virtual_exit: u16,
    /// Show the spaces and tabs from this item-relative source offset on (the end of the
    /// rendered content of the paragraph, heading or table cell holding the caret), which the
    /// collapsed rendering drops: a space just typed at the end of the text needs a caret stop
    /// after it (issue #31). Set only while the caret is inside that whitespace.
    pub trailing_ws: Option<u32>,
    /// The length in bytes of that whitespace. Part of the cache key: after an ATX heading the
    /// whitespace lies outside the item's source span, so the item hash does not change while
    /// it grows (issue #16).
    pub trailing_len: u32,
    /// The IME composition shown in this item (ADR 0005 §4.4): set by the view on every item
    /// the composition touches, also when the caret is elsewhere.
    pub compose: Option<crate::compose::ItemCompose>,
}

impl ItemFocus {
    pub fn is_empty(&self) -> bool {
        self.reveal.is_empty()
            && !self.raw_source
            && !self.virtual_after
            && self.trailing_ws.is_none()
            && self.compose.is_none()
    }
}

/// What may follow the trailing whitespace of rendered content ([`trailing_ws_len`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WsEnd {
    /// A paragraph: the end of the text or a line break.
    Line,
    /// A heading: also an ATX closing sequence (`# Title #`).
    Heading,
    /// A table cell: also the cell's closing pipe.
    Cell,
}

/// Length in bytes of the spaces and tabs that start `after` (the source after the rendered
/// content of a paragraph, heading or table cell) when nothing rendered follows them on the
/// line (see [`WsEnd`]); else 0.
pub fn trailing_ws_len(after: &str, end: WsEnd) -> usize {
    let b = after.as_bytes();
    let ws = |from: usize| from + b[from..].iter().take_while(|c| matches!(c, b' ' | b'\t')).count();
    let eol = |at: usize| matches!(b.get(at), None | Some(b'\n' | b'\r'));
    let n = ws(0);
    if n == 0 || eol(n) {
        return n;
    }
    let closed = match end {
        WsEnd::Line => false,
        WsEnd::Cell => b[n] == b'|',
        WsEnd::Heading => {
            let h = n + b[n..].iter().take_while(|&&c| c == b'#').count();
            h > n && eol(ws(h))
        }
    };
    if closed { n } else { 0 }
}

/// The reveal set for a caret at item-relative offset `caret` (ADR 0006 §2.4, spec 02 §3.2):
/// every inline node with markers whose source range contains or touches the caret, at all
/// nesting levels. Images and inline math (rendered objects, one atomic caret stop each) and
/// atoms stay collapsed.
pub fn reveal_set(rich: &RichInline, caret: u32) -> Vec<Range<u32>> {
    fn go(nodes: &[InlineNode], caret: u32, out: &mut Vec<Range<u32>>) {
        for n in nodes {
            if n.source.start > caret {
                break;
            }
            if n.source.end < caret {
                continue;
            }
            // images and formulas render as one object: one atomic caret stop, not revealed
            // a comment opens only with the caret in its text, not next to the mark (owner,
            // ADR 0012): it is one caret stop until then
            let comment_closed = n.kind == InlineKind::Critic(CriticKind::Comment)
                && !(n.content.start <= caret && caret <= n.content.end);
            if !n.markers.is_empty()
                && !comment_closed
                && !matches!(n.kind, InlineKind::Image { .. } | InlineKind::Math { .. })
            {
                out.push(n.source.clone());
            }
            go(&n.children, caret, out);
        }
    }
    let mut out = Vec::new();
    go(&rich.nodes, caret, &mut out);
    out
}

/// Nothing of `rich` shows: all its nodes are hidden notes and the caret reveals none of them.
fn only_hidden(rich: &RichInline, focus: Option<&ItemFocus>) -> bool {
    !rich.nodes.is_empty()
        && rich.nodes.iter().all(|n| n.kind == InlineKind::Comment)
        && focus.is_none_or(|f| f.reveal.is_empty())
}

/// The glyph a collapsed comment shows in the text (ADR 0012).
pub const COMMENT_GLYPH: &str = "\u{1F4AC}";

pub fn color(c: Rgba) -> Color32 {
    let [r, g, b, a] = c.0;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// Concrete faces for one font role, in fallback order (first = preferred). Names must be
/// unique across the whole [`FontSet`] (they key egui's font data).
#[derive(Clone, Default)]
pub struct RoleFaces {
    pub regular: Vec<(String, Arc<FontData>)>,
    pub bold: Vec<(String, Arc<FontData>)>,
}

/// The faces the layout's font families are built from. Empty roles fall back to egui's
/// bundled fonts; a missing bold face falls back to the regular face (no synthetic bold).
#[derive(Clone, Default)]
pub struct FontSet {
    /// Optional prose faces selected for a script in Preferences.
    pub scripts: std::collections::BTreeMap<String, RoleFaces>,
    pub body: RoleFaces,
    /// Headings; `None` = same as `body`.
    pub heading: Option<RoleFaces>,
    pub mono: RoleFaces,
    /// Sidebar items; `None` = egui's UI (proportional) fonts.
    pub sidebar: Option<RoleFaces>,
}

/// Registers the Markise families ([`FAMILY_BODY`], [`FAMILY_BOLD`], [`FAMILY_HEADING`],
/// [`FAMILY_HEADING_BOLD`], [`FAMILY_MONO`], [`FAMILY_MONO_BOLD`]): each role's faces in front of
/// egui's default proportional / monospace fallback chain (which keeps any fallbacks already in
/// `defs`, e.g. a CJK font).
pub fn register_families(defs: &mut FontDefinitions, set: &FontSet) {
    let prop = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mono_default = defs.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let mut add = |faces: &[(String, Arc<FontData>)], tail: &[String]| -> Vec<String> {
        let mut list = Vec::with_capacity(faces.len() + tail.len());
        for (name, data) in faces {
            // shared, not copied
            defs.font_data.entry(name.clone()).or_insert_with(|| data.clone());
            if !list.contains(name) {
                list.push(name.clone());
            }
        }
        for n in tail {
            if !list.contains(n) {
                list.push(n.clone());
            }
        }
        list
    };
    let body = add(&set.body.regular, &prop);
    let bold = add(&set.body.bold, &body);
    let (heading, heading_bold) = match &set.heading {
        Some(h) => {
            let r = add(&h.regular, &prop);
            let b = add(&h.bold, &r);
            (r, b)
        }
        None => (body.clone(), bold.clone()),
    };
    let mono = add(&set.mono.regular, &mono_default);
    let mono_bold = add(&set.mono.bold, &mono);
    let (side, side_bold) = match &set.sidebar {
        Some(sf) => {
            let r = add(&sf.regular, &prop);
            let b = add(&sf.bold, &r);
            (r, b)
        }
        None => (prop.clone(), prop.clone()),
    };
    for (fam, list) in [
        (FAMILY_BODY, body),
        (FAMILY_BOLD, bold),
        (FAMILY_HEADING, heading),
        (FAMILY_HEADING_BOLD, heading_bold),
        (FAMILY_MONO, mono),
        (FAMILY_MONO_BOLD, mono_bold),
        (FAMILY_SIDEBAR, side),
        (FAMILY_SIDEBAR_BOLD, side_bold),
    ] {
        defs.families.insert(FontFamily::Name(fam.into()), list);
    }
    for (script, faces) in &set.scripts {
        for role in [FontRole::Body, FontRole::Bold, FontRole::Heading, FontRole::HeadingBold] {
            let bold = matches!(role, FontRole::Bold | FontRole::HeadingBold);
            let selected = if bold && !faces.bold.is_empty() {
                &faces.bold
            } else {
                &faces.regular
            };
            let base = role.family_name();
            let mut names = Vec::new();
            for (name, data) in selected {
                defs.font_data.entry(name.clone()).or_insert_with(|| data.clone());
                names.push(name.clone());
            }
            if !names.is_empty() {
                let tail = defs
                    .families
                    .get(&FontFamily::Name(base.into()))
                    .cloned()
                    .unwrap_or_default();
                for name in tail {
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
                defs.families.insert(
                    FontFamily::Name(crate::text::fallback::script_family(base, script).into()),
                    names,
                );
            }
        }
    }
    crate::text::fallback::register_variants(defs);
}

#[derive(Clone)]
struct Style {
    size: f32,
    line_height: f32,
    fam: FontRole,
    italic: bool,
    color: Color32,
    bg: Color32,
    underline: bool,
    strike: bool,
    /// Baseline shift in points, positive up ([`TextStyle::baseline_shift`]).
    shift: f32,
    /// `letter-spacing` in points.
    letter_spacing: f32,
    /// Background grows by this much around the text (inline code padding).
    expand_bg: f32,
    transform: TextTransform,
    /// Wraps as one unit ([`TextStyle::keep_together`]: an inline formula's placeholder).
    keep_together: bool,
}

impl Style {
    fn base(size: f32, line_height: f32, color: Color32) -> Self {
        Style {
            size,
            line_height,
            fam: FontRole::Body,
            italic: false,
            color,
            bg: Color32::TRANSPARENT,
            underline: false,
            strike: false,
            shift: 0.0,
            letter_spacing: 0.0,
            expand_bg: 0.0,
            transform: TextTransform::None,
            keep_together: false,
        }
    }

    fn text_style(&self) -> TextStyle {
        TextStyle {
            size: self.size,
            line_height: self.line_height,
            role: self.fam,
            italic: self.italic,
            color: self.color,
            background: self.bg,
            expand_bg: self.expand_bg,
            underline: self.underline,
            strike: self.strike,
            baseline_shift: self.shift,
            keep_together: self.keep_together,
            letter_spacing: self.letter_spacing,
        }
    }
}

/// The base direction of a chunked block's pieces (ADR 0005 §4.2 degraded mode: each piece is
/// analysed alone, with the whole block's direction); `Auto` for an unchunked block, whose one
/// layout finds the block's first strong character itself.
fn segment_base_dir(seg: Option<&BlockSegment>) -> crate::text::BaseDir {
    match seg {
        Some(BlockSegment::Lines { rtl: true, .. }) => crate::text::BaseDir::Rtl,
        Some(BlockSegment::Lines { rtl: false, .. }) => crate::text::BaseDir::Ltr,
        _ => crate::text::BaseDir::Auto,
    }
}

/// Size of a subscript, superscript or footnote reference relative to its parent: CSS `font-size: smaller`, as
/// browsers draw `<sub>` and `<sup>` (issue #283).
const SCRIPT_SCALE: f32 = 5.0 / 6.0;

/// Baseline raise of a superscript (and footnote reference) in a run of `parent` points:
/// a third of the parent's size, as browsers place `vertical-align: super`.
fn superscript_shift(parent: f32) -> f32 {
    parent / 3.0
}

/// Baseline drop of a subscript: a fifth of the parent's size (`vertical-align: sub`).
fn subscript_shift(parent: f32) -> f32 {
    -parent / 5.0
}

/// Link byte ranges of a job and their targets.
type Links = Vec<(Range<usize>, Mark)>;

/// What a byte range of a job carries besides its text format.
#[derive(Clone, Debug)]
enum Mark {
    /// A link target (hit testing; underlined when the theme says so).
    Link(String),
    /// Strikethrough drawn through the glyphs (a run strikethrough would sit at the line-box centre,
    /// far below the glyphs when the line height is large).
    Strike(Color32),
    /// Underline just below the baseline (suggested insertions, ADR 0012).
    Underline(Color32),
    /// A review comment's glyph or revealed text (ADR 0012): recorded as a [`CommentHit`].
    Comment(Arc<CommentHit>),
    /// A background box hugging the glyphs (inline code, `mark`): padding, corner radius.
    /// The padding is part of the run's advance (neighbours keep their distance).
    /// `stretch`: spaces inside may be widened by justification (not inside code).
    Box {
        stroke: Stroke,
        fill: Color32,
        pad: f32,
        radius: f32,
        stretch: bool,
    },
    /// Room reserved for a rendered inline formula: the range is its invisible placeholder
    /// (see [`InlineBuilder::push_math`]); the bitmap is placed over it after shaping.
    Math {
        query: Arc<MathQuery>,
        mbox: MathBox,
        ppp: f32,
    },
}

/// One run of a paragraph: text (with its item-relative source map) or a block-level image.
enum Segment {
    Text(StyledText, Links),
    /// `link`: the target of a link wrapping only this image.
    Image {
        src: String,
        /// The path as the document has it, which is what a person knows it by.
        written: String,
        alt: String,
        link: Option<String>,
        /// The image's own source, relative as an inline node's.
        source: Range<u32>,
        /// The size the source asks for (CSS pixels: width, height).
        size: Option<(u32, Option<u32>)>,
    },
}

/// Line height of an inline formula's 1 pt strut: rows centre every run in its line height, so
/// a strut of the text's line height plus twice the larger excess gives the formula its room
/// above and below the text; without excess the strut is kept shorter than the text's own line
/// box (it must not grow the row).
fn strut_line_height(line_height: f32, extra_above: f32, extra_below: f32) -> f32 {
    let extra = extra_above.max(extra_below);
    if extra > 0.0 { line_height + 2.0 * extra } else { 1.0 }
}

/// The strut of one rendered inline formula: its byte offset in the job, the text line height
/// and the formula's excess over the text's ascent / descent room (points).
struct Strut {
    at: usize,
    line_height: f32,
    extra_above: f32,
    extra_below: f32,
}

/// Builds styled text from a neutral inline tree ([`RichInline`], ADR 0006 §1.3), recording an
/// item-relative [`SourceMap`] for every text job (ADR 0006 §2.3).
struct InlineBuilder<'a> {
    theme: &'a Theme,
    model: &'a DocModel,
    job: StyledText,
    links: Links,
    /// Source map of `job` (rendered bytes ↔ item-relative source bytes).
    map: SourceMap,
    segments: Vec<Segment>,
    split_images: bool,
    /// Inside a link: emphasis keeps the link color.
    in_link: bool,
    /// Space owed before the next run (right padding of an inline box).
    pending_lead: f32,
    /// Revealed nodes (item-relative source ranges, [`ItemFocus::reveal`]) …
    reveal: &'a [Range<u32>],
    /// … where the shown trailing whitespace starts ([`ItemFocus::trailing_ws`]) …
    trailing: Option<u32>,
    /// … and the item's source (marker text), starting at the item start.
    src: &'a str,
    /// Math renderer and pixels per point (`None`: inline math stays source).
    math: Option<(&'a dyn Images, f32)>,
    /// Placeholder struts of the current job (sized in [`InlineBuilder::finish`]).
    struts: Vec<Strut>,
    /// Column width in points (see [`InlineBuilder::with_math`]).
    math_width: f32,
    /// Formulas are only measured, never drawn (see [`InlineBuilder::measuring`]).
    measure: bool,
    /// Which wikilink targets exist (`None`: all shown resolved).
    link_targets: Option<&'a dyn crate::links::LinkTargets>,
    /// How review marks are shown (issue #88).
    review: ReviewView,
    /// The IME composition shown in the item ([`ItemFocus::compose`]).
    compose: Option<&'a crate::compose::ItemCompose>,
}

impl<'a> InlineBuilder<'a> {
    fn new(theme: &'a Theme, model: &'a DocModel, split_images: bool) -> Self {
        InlineBuilder {
            theme,
            model,
            job: StyledText::default(),
            links: Vec::new(),
            map: SourceMap::default(),
            segments: Vec::new(),
            split_images,
            in_link: false,
            pending_lead: 0.0,
            reveal: &[],
            trailing: None,
            src: "",
            math: None,
            struts: Vec::new(),
            math_width: f32::INFINITY,
            measure: false,
            link_targets: None,
            review: ReviewView::All,
            compose: None,
        }
    }

    /// Shows review marks as `v` says (issue #88).
    fn review_view(mut self, v: ReviewView) -> Self {
        self.review = v;
        self
    }

    /// Styles wikilinks by whether their target exists.
    fn with_links(mut self, l: &'a dyn crate::links::LinkTargets) -> Self {
        self.link_targets = Some(l);
        self
    }

    /// A wikilink (spec 06 §2.2): collapsed, its label as one caret stop over the whole
    /// source; revealed (caret inside or touching), the brackets as markers and the text
    /// between them verbatim. Unresolved targets use a muted link color.
    fn wikilink(
        &mut self,
        r: &RichInline,
        n: &InlineNode,
        target: &str,
        subpath: Option<&str>,
        st: &Style,
        revealed: bool,
    ) {
        let resolved = self.link_targets.is_none_or(|l| l.resolves(target));
        let mut c = st.clone();
        c.color = color(self.theme.link);
        if !resolved {
            c.color = c.color.gamma_multiply(0.55);
        }
        let start = self.job.text.len();
        if revealed {
            self.markers(n, st, true);
            let raw = self
                .src
                .get(n.content.start as usize..n.content.end as usize)
                .unwrap_or("")
                .to_string();
            let mut rs = c.clone();
            rs.transform = TextTransform::None;
            self.push_src(&raw, &rs, &n.content, true);
            self.markers(n, st, false);
        } else {
            let label = n.children.first().map(|ch| r.value(ch)).unwrap_or("").to_string();
            self.push_src(&label, &c, &n.source, false);
        }
        let end = self.job.text.len();
        if end > start {
            let link = match subpath {
                Some(sp) => format!("[[{target}#{sp}]]"),
                None => format!("[[{target}]]"),
            };
            self.links.push((start..end, Mark::Link(link)));
        }
    }

    /// Shows the markers of the nodes in `reveal` (`src`: the item's source from its start).
    fn reveal(mut self, src: &'a str, focus: Option<&'a ItemFocus>) -> Self {
        if let Some(f) = focus {
            self.reveal = &f.reveal;
            self.trailing = f.trailing_ws;
            self.src = src;
            self.compose = f.compose.as_ref();
        }
        self
    }

    /// Pushes the trailing whitespace after item-relative offset `end` (the end of the rendered
    /// content) when it is shown ([`ItemFocus::trailing_ws`]), byte-for-byte, so the caret has
    /// stops inside and after it.
    fn trailing_ws(&mut self, end: u32, st: &Style) {
        if self.trailing != Some(end) {
            return;
        }
        let end = end as usize;
        let Some(after) = self.src.get(end..) else { return };
        let n = after.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        if n > 0 {
            let mut ws = st.clone();
            ws.transform = TextTransform::None;
            self.push_src(&after[..n], &ws, &(end as u32..(end + n) as u32), true);
        }
    }

    /// Pushes the revealed markers of `n` before (`open`) or after its content.
    fn markers(&mut self, n: &InlineNode, st: &Style, open: bool) {
        let mut ms = st.clone();
        ms.color = color(self.theme.meta_text);
        ms.transform = TextTransform::None;
        for m in &n.markers {
            let side = if open {
                m.end <= n.content.start
            } else {
                m.start >= n.content.end
            };
            if !side || m.is_empty() {
                continue;
            }
            let Some(text) = self.src.get(m.start as usize..m.end as usize) else {
                continue;
            };
            let a = self.job.text.len() as u32;
            self.append(text, 0.0, &ms);
            let b = self.job.text.len() as u32;
            self.map.push(a..b, m.clone(), PieceKind::Marker);
        }
    }

    /// Renders inline math through `images` at `ppp` pixels per point.
    /// Natural-width pass: formulas reserve their shown size but render no pixels; the job must
    /// not be painted (its formulas have no bitmaps).
    fn measuring(mut self, on: bool) -> Self {
        self.measure = on;
        self
    }

    /// `width`: the column width in points (formulas are never rendered wider).
    fn with_math(mut self, images: &'a dyn Images, ppp: f32, width: f32) -> Self {
        self.math = Some((images, ppp));
        self.math_width = width.max(1.0);
        self
    }

    /// Reserves room for a rendered inline formula: an invisible no-break-space *strut* whose
    /// line height makes the row tall enough for the formula and whose letter spacing is the
    /// formula's width, then a no-break space of the text's own style. No-break spaces offer no
    /// line break between the two and the pair is never broken inside
    /// ([`TextStyle::keep_together`]), so it wraps as one unit. The bitmap is placed over the
    /// pair on the baseline of the second space (the text baseline) in [`Out::text`].
    ///
    /// Line boxes centre each run in its line height (CSS half-leading), so a strut taller than
    /// the text grows its row by the same amount above and below: a formula with excess ascent
    /// or descent gets a strut of the text's line height plus twice the larger excess
    /// ([`InlineBuilder::finish`]). A formula that fits gets a strut too short to change the row.
    fn push_math(&mut self, st: &Style, src: &Range<u32>, query: Arc<MathQuery>, mbox: MathBox, ppp: f32) {
        let w = mbox.width / ppp;
        let ascent = mbox.ascent / ppp;
        let descent = mbox.descent / ppp;
        // text descent below the baseline in a row (about a quarter em of the glyphs plus half
        // the line gap) and the room above it
        let below = (st.line_height - st.size).max(0.0) * 0.5 + st.size * 0.25;
        let above = st.line_height - below;
        let extra_above = (ascent + 1.0 - above).max(0.0);
        let extra_below = (descent + 1.0 - below).max(0.0);
        // final strut heights are set in `finish`
        let strut_lh = strut_line_height(st.line_height, extra_above, extra_below);
        let mut strut = st.clone();
        strut.size = 1.0;
        strut.color = Color32::TRANSPARENT;
        strut.bg = Color32::TRANSPARENT;
        strut.underline = false;
        strut.strike = false;
        strut.shift = 0.0;
        strut.letter_spacing = 0.0;
        strut.line_height = strut_lh;
        strut.keep_together = true;
        let mut space = strut.clone();
        space.size = st.size;
        space.line_height = st.line_height;
        // the formula's width is the strut's letter spacing, not a leading inline box: the
        // pair then has no break opportunity inside and wraps as one unit (an inline box is
        // one); the no-break space itself is about a fifth of an em wide
        strut.letter_spacing = (w - st.size * 0.2).max(0.0);
        let a = self.job.text.len() as u32;
        self.append("\u{a0}", 0.0, &strut);
        self.struts.push(Strut {
            at: a as usize,
            line_height: st.line_height,
            extra_above,
            extra_below,
        });
        self.append("\u{a0}", 0.0, &space);
        let b = self.job.text.len() as u32;
        self.map.push(a..b, src.clone(), PieceKind::Atom);
        self.links
            .push((a as usize..b as usize, Mark::Math { query, mbox, ppp }));
    }

    /// Pushes `s` (styled `st`) as the rendering of source range `src`: `Visible` when the
    /// rendered bytes are the source bytes, else one `Atom`.
    fn push_src(&mut self, s: &str, st: &Style, src: &Range<u32>, verbatim: bool) {
        let a = self.job.text.len() as u32;
        self.push(s, st);
        let b = self.job.text.len() as u32;
        let kind = if verbatim && (b - a) as usize == src.len() {
            PieceKind::Visible
        } else {
            PieceKind::Atom
        };
        self.map.push(a..b, src.clone(), kind);
    }

    /// Pushes generated text without source, snapping to source offset `at`.
    fn push_synthetic(&mut self, s: &str, st: &Style, at: u32) {
        let a = self.job.text.len() as u32;
        self.push(s, st);
        let b = self.job.text.len() as u32;
        if b > a {
            self.map.push(a..b, at..at, PieceKind::Synthetic);
        }
    }

    /// Appends `s` with `lead` points of extra space before it (plus any owed padding).
    fn append(&mut self, s: &str, lead: f32, st: &Style) {
        let lead = lead + std::mem::take(&mut self.pending_lead);
        self.job.append(s, lead, st.text_style());
    }

    /// Pushes a run inside a padded box: the padding is added to the advance on both sides.
    fn push_padded(&mut self, s: &str, st: &Style, pad: f32) {
        if s.is_empty() {
            return;
        }
        self.append(s, pad, st);
        self.pending_lead = pad;
    }

    fn push(&mut self, s: &str, st: &Style) {
        if s.is_empty() {
            return;
        }
        match st.transform {
            TextTransform::None => self.append(s, 0.0, st),
            TextTransform::Uppercase => self.append(&s.to_uppercase(), 0.0, st),
            TextTransform::Lowercase => self.append(&s.to_lowercase(), 0.0, st),
            TextTransform::Capitalize => {
                let mut out = String::with_capacity(s.len());
                // continue a word across runs (`**Bo**ld`)
                let mut start = !self.job.text.chars().next_back().is_some_and(char::is_alphanumeric);
                for c in s.chars() {
                    if start && c.is_alphanumeric() {
                        out.extend(c.to_uppercase());
                    } else {
                        out.push(c);
                    }
                    start = !c.is_alphanumeric();
                }
                self.append(&out, 0.0, st);
            }
        }
    }

    /// Materialises owed right padding of a trailing inline box as an invisible zero-width
    /// character after it, so the padding is part of the measured advance.
    /// Ends the job: owed right padding of a trailing box is dropped (it never leaks into a
    /// later segment); its room is reserved by wrapping narrower (see [`box_reserve`]).
    fn close(&mut self) {
        self.pending_lead = 0.0;
    }

    /// Ends a job: sets the final heights of its math struts ([`strut_line_height`]).
    fn finish(&mut self, job: &mut StyledText) {
        for s in std::mem::take(&mut self.struts) {
            let lh = strut_line_height(s.line_height, s.extra_above, s.extra_below);
            match job.runs.iter_mut().find(|r| r.range.start == s.at) {
                Some(r) if r.range.end == s.at + '\u{a0}'.len_utf8() => r.style.line_height = lh,
                _ => debug_assert!(false, "math strut merged into another run"),
            }
        }
    }

    /// Takes the finished job (its source map attached) and its marks.
    fn take(&mut self) -> (StyledText, Links) {
        self.close();
        let mut job = std::mem::take(&mut self.job);
        self.finish(&mut job);
        job.source_map = Some(Arc::new(std::mem::take(&mut self.map)));
        let mut links = std::mem::take(&mut self.links);
        self.show_composition(&mut job, &mut links);
        (job, links)
    }

    /// Hides the replaced selection and inserts the preedit (ADR 0005 §4.4), moving the
    /// marks with the text.
    fn show_composition(&self, job: &mut StyledText, links: &mut Links) {
        let Some(c) = self.compose else { return };
        let Some(splice) = crate::compose::apply(job, c) else {
            return;
        };
        for (r, _) in links.iter_mut() {
            *r = splice.map_range(r);
        }
        links.retain(|(r, _)| !r.is_empty());
    }

    fn flush(&mut self) {
        self.close();
        if !self.job.text.is_empty() {
            let mut job = std::mem::take(&mut self.job);
            self.finish(&mut job);
            job.source_map = Some(Arc::new(std::mem::take(&mut self.map)));
            let mut links = std::mem::take(&mut self.links);
            self.show_composition(&mut job, &mut links);
            self.segments.push(Segment::Text(job, links));
        } else {
            self.map = SourceMap::default();
            self.struts.clear();
        }
    }

    /// An image's file: a by-name reference is looked up in the opened folder first, else
    /// taken relative to the document as written (not a URL: no decoding).
    fn resolve_image(&self, src: &str, by_name: bool) -> String {
        if !by_name {
            return self.resolve(src);
        }
        if let Some(f) = self.link_targets.and_then(|l| l.file(src)) {
            return f;
        }
        let dir = self.model.base_dir.clone().unwrap_or_default();
        dir.join(src.trim_start_matches('/')).to_string_lossy().into_owned()
    }

    fn resolve(&self, dest: &str) -> String {
        // the one resource resolver shared with the HTML and PDF/PNG exports (query/fragment,
        // percent-decoding, `file:` URLs, resource root); non-local references stay as written
        let dir = self.model.base_dir.clone().unwrap_or_default();
        match markise_doc::resource::local_file(&dir, self.model.root_url.as_deref(), dest) {
            Some(l) => l.path.to_string_lossy().into_owned(),
            None => dest.to_string(),
        }
    }

    fn nodes(&mut self, r: &RichInline, nodes: &[InlineNode], st: &Style, top: bool) {
        for n in nodes {
            self.node(r, n, st, top);
        }
    }

    fn node(&mut self, r: &RichInline, n: &InlineNode, st: &Style, top: bool) {
        if n.kind == InlineKind::Comment {
            if self.reveal.contains(&n.source) {
                let mut muted = st.clone();
                muted.color = color(self.theme.meta_text);
                self.push_src(r.value(n), &muted, &n.source, true);
            }
            return;
        }
        if let InlineKind::Critic(k) = n.kind {
            if self.review.is_clean() {
                // Final / Original (issue #88): the text as if resolved, no marks, no reveal
                self.critic_clean(r, n, k, st);
                return;
            }
            let revealed = !self.reveal.is_empty() && !n.markers.is_empty() && self.reveal.contains(&n.source);
            self.critic(r, n, k, st, revealed);
            return;
        }
        if let InlineKind::WikiLink { target, subpath } = &n.kind {
            let revealed = !self.reveal.is_empty() && self.reveal.contains(&n.source);
            self.wikilink(r, n, target, subpath.as_deref(), st, revealed);
            return;
        }
        let revealed = !self.reveal.is_empty()
            && !n.markers.is_empty()
            && !matches!(
                n.kind,
                InlineKind::Image { .. } | InlineKind::Math { .. } | InlineKind::Atom | InlineKind::Text
            )
            && !(top
                && self.split_images
                && n.children.len() == 1
                && matches!(n.children[0].kind, InlineKind::Image { .. }))
            && self.reveal.contains(&n.source);
        if revealed {
            self.markers(n, st, true);
        }
        self.node_inner(r, n, st, top);
        if revealed {
            self.markers(n, st, false);
        }
    }

    /// A review mark (ADR 0012): insertions green and underlined, deletions red and struck
    /// through, a substitution as both, highlights on the highlight colour, a comment as a
    /// small bubble with its text (one caret stop); the caret inside shows the raw source
    /// (spec 02 inline reveal), styled the same.
    /// A review mark in the Final or Original view (issue #88): the text it resolves to, plain
    /// (insertions and new text kept in Final, deletions and old text in Original; highlights
    /// keep their text; comments vanish). Hidden source has no rendered piece (like an HTML
    /// comment), so the caret steps over it.
    fn critic_clean(&mut self, r: &RichInline, n: &InlineNode, k: CriticKind, st: &Style) {
        let fin = self.review == ReviewView::Final;
        match k {
            CriticKind::Insert | CriticKind::New if fin => self.nodes(r, &n.children, st, false),
            CriticKind::Delete | CriticKind::Old if !fin => self.nodes(r, &n.children, st, false),
            CriticKind::Highlight => self.nodes(r, &n.children, st, false),
            CriticKind::Substitute => {
                for c in &n.children {
                    if let InlineKind::Critic(ck) = c.kind {
                        self.critic_clean(r, c, ck, st);
                    }
                }
            }
            _ => {}
        }
    }

    fn critic(&mut self, r: &RichInline, n: &InlineNode, k: CriticKind, st: &Style, revealed: bool) {
        let rc = self.theme.review_colors();
        if revealed {
            self.markers(n, st, true);
        }
        match k {
            CriticKind::Insert | CriticKind::New => {
                let mut c = st.clone();
                c.color = color(rc.insert);
                let start = self.job.text.len();
                self.nodes(r, &n.children, &c, false);
                self.links.push((start..self.job.text.len(), Mark::Underline(c.color)));
            }
            CriticKind::Delete | CriticKind::Old => {
                let mut c = st.clone();
                c.color = color(rc.delete);
                let start = self.job.text.len();
                self.nodes(r, &n.children, &c, false);
                self.links.push((start..self.job.text.len(), Mark::Strike(c.color)));
            }
            CriticKind::Substitute => {
                if let Some(old) = n.children.first() {
                    self.critic(r, old, CriticKind::Old, st, false);
                }
                // the separator `~>` (the middle marker) while revealed
                if revealed
                    && let Some(m) = n.markers.get(1).filter(|_| n.markers.len() == 3)
                    && let Some(text) = self.src.get(m.start as usize..m.end as usize)
                {
                    let mut ms = st.clone();
                    ms.color = color(self.theme.meta_text);
                    ms.transform = TextTransform::None;
                    let a = self.job.text.len() as u32;
                    self.append(text, 0.0, &ms);
                    let b = self.job.text.len() as u32;
                    self.map.push(a..b, m.clone(), PieceKind::Marker);
                }
                if let Some(new) = n.children.get(1) {
                    self.critic(r, new, CriticKind::New, st, false);
                }
            }
            CriticKind::Highlight if self.review == ReviewView::Simple && !revealed => {
                // Simple (issue #88): no highlight tint
                self.nodes(r, &n.children, st, false);
            }
            CriticKind::Highlight => {
                let start = self.job.text.len();
                self.pending_lead += 1.0;
                self.nodes(r, &n.children, st, false);
                self.pending_lead += 1.0;
                self.links.push((
                    start..self.job.text.len(),
                    Mark::Box {
                        stroke: Stroke::NONE,
                        fill: color(rc.highlight_bg),
                        pad: 1.0,
                        radius: 2.0,
                        stretch: true,
                    },
                ));
            }
            CriticKind::Comment => {
                // the card's text: the lines as written (plain text)
                let mut text = String::new();
                for ch in &n.children {
                    match ch.kind {
                        InlineKind::Break { .. } => text.push('\n'),
                        _ => text.push_str(r.value(ch)),
                    }
                }
                let hit = Arc::new(CommentHit {
                    rect: Rect::NOTHING,
                    source: n.source.clone(),
                    content: n.content.clone(),
                    text: text.into(),
                    revealed,
                });
                let start = self.job.text.len();
                if revealed {
                    // the raw text, byte for byte (caret stops inside), plain and upright
                    let mut c = st.clone();
                    c.color = color(rc.comment_text);
                    c.transform = TextTransform::None;
                    self.nodes(r, &n.children, &c, false);
                    if n.children.is_empty() {
                        self.push_src("", &c, &n.content, true);
                    }
                    let end = self.job.text.len();
                    if end > start {
                        self.links.push((
                            start..end,
                            Mark::Box {
                                stroke: Stroke::NONE,
                                fill: color(rc.comment_bg),
                                pad: 2.0,
                                radius: 3.0,
                                stretch: false,
                            },
                        ));
                    }
                } else {
                    // collapsed: a speech-bubble glyph in the accent colour (the text is in
                    // the margin card or the popover)
                    let mut c = st.clone();
                    c.color = color(self.theme.chrome.accent);
                    c.transform = TextTransform::None;
                    c.italic = false;
                    self.push_src(COMMENT_GLYPH, &c, &n.source, false);
                }
                let end = self.job.text.len();
                let range = if end > start { start..end } else { start..start };
                self.links.push((range, Mark::Comment(hit)));
            }
        }
        if revealed {
            self.markers(n, st, false);
        }
    }

    fn node_inner(&mut self, r: &RichInline, n: &InlineNode, st: &Style, top: bool) {
        let t = self.theme;
        match &n.kind {
            InlineKind::Text => self.push_src(r.value(n), st, &n.source, st.transform == TextTransform::None),
            InlineKind::Atom => self.push_src(r.value(n), st, &n.source, false),
            InlineKind::Comment => {} // handled before generic marker reveal
            InlineKind::Keyboard => {
                let mut key = st.clone();
                key.fam = st.fam.mono();
                key.size = (st.size * t.mono_scale).round();
                key.color = color(t.inline_code.text);
                key.transform = TextTransform::None;
                let start = self.job.text.len();
                self.pending_lead += 3.0;
                self.nodes(r, &n.children, &key, false);
                self.pending_lead += 3.0;
                self.links.push((
                    start..self.job.text.len(),
                    Mark::Box {
                        fill: color(t.inline_code.background),
                        stroke: Stroke::new(1.0, color(t.rule)),
                        pad: 3.0,
                        radius: 3.0,
                        stretch: false,
                    },
                ));
            }
            InlineKind::Code => {
                let c = r.value(n);
                let mut cs = st.clone();
                cs.fam = st.fam.mono();
                cs.size = (st.size * t.mono_scale).round();
                cs.color = color(t.inline_code.text);
                cs.letter_spacing = 0.0;
                cs.transform = TextTransform::None;
                let pad = t.inline_code.padding.clamp(0.0, 6.0);
                let start = self.job.text.len();
                self.push_padded(c, &cs, pad);
                let verbatim = c.len() == n.content.len();
                let (a, b) = (start as u32, self.job.text.len() as u32);
                let (src, kind) = if verbatim {
                    (n.content.clone(), PieceKind::Visible)
                } else {
                    (n.source.clone(), PieceKind::Atom)
                };
                self.map.push(a..b, src, kind);
                self.links.push((
                    start..self.job.text.len(),
                    Mark::Box {
                        stroke: Stroke::NONE,
                        fill: color(t.inline_code.background),
                        pad,
                        radius: t.inline_code.radius,
                        stretch: false,
                    },
                ));
            }
            // A23: single line breaks stay visible in the live view.
            InlineKind::Break { .. } => self.push_src("\n", st, &n.source, false),
            InlineKind::Emph => {
                let mut c = st.clone();
                c.italic = true;
                if let Some(col) = t.inline.em
                    && !self.in_link
                {
                    c.color = color(col);
                }
                self.nodes(r, &n.children, &c, false);
            }
            InlineKind::Strong => {
                let mut c = st.clone();
                c.fam = c.fam.bold();
                if let Some(col) = t.inline.strong
                    && !self.in_link
                {
                    c.color = color(col);
                }
                self.nodes(r, &n.children, &c, false);
            }
            InlineKind::Strike => {
                let mut c = st.clone();
                if let Some(col) = t.inline.del {
                    c.color = color(col);
                }
                let start = self.job.text.len();
                self.nodes(r, &n.children, &c, false);
                self.links.push((start..self.job.text.len(), Mark::Strike(c.color)));
            }
            InlineKind::Highlight => {
                let mut c = st.clone();
                if let Some(col) = t.inline.mark_text {
                    c.color = color(col);
                }
                let start = self.job.text.len();
                self.pending_lead += 1.0;
                self.nodes(r, &n.children, &c, false);
                self.pending_lead += 1.0;
                self.links.push((
                    start..self.job.text.len(),
                    Mark::Box {
                        stroke: Stroke::NONE,
                        fill: color(t.highlight_bg),
                        pad: 1.0,
                        radius: 2.0,
                        stretch: true,
                    },
                ));
            }
            // a tag (spec 06 V10.4): its text as written on a pill in the link colour;
            // Cmd/Ctrl+click lists the notes with it (the target `tag:#name`)
            InlineKind::Tag { name } => {
                let (text, bg) = t.tag_colors();
                let mut c = st.clone();
                c.color = color(text);
                let start = self.job.text.len();
                self.pending_lead += 3.0;
                self.nodes(r, &n.children, &c, false);
                self.pending_lead += 3.0;
                let end = self.job.text.len();
                self.links.push((
                    start..end,
                    Mark::Box {
                        stroke: Stroke::NONE,
                        fill: color(bg),
                        pad: 3.0,
                        radius: 8.0,
                        stretch: false,
                    },
                ));
                self.links.push((
                    start..end,
                    Mark::Link(format!("{}{name}", crate::links::TAG_LINK_PREFIX)),
                ));
            }
            InlineKind::Sub | InlineKind::Sup => {
                let mut c = st.clone();
                c.size = (st.size * SCRIPT_SCALE).round();
                let sup = matches!(n.kind, InlineKind::Sup);
                c.shift = st.shift
                    + if sup {
                        superscript_shift(st.size)
                    } else {
                        subscript_shift(st.size)
                    };
                self.nodes(r, &n.children, &c, false);
            }
            InlineKind::Link { target, .. } => {
                // a link wrapping only an image (badge pattern) splits like an image
                if top
                    && self.split_images
                    && n.children.len() == 1
                    && let InlineKind::Image {
                        src: isrc,
                        size,
                        by_name,
                        ..
                    } = &n.children[0].kind
                {
                    let alt = r.value(&n.children[0]).to_string();
                    self.flush();
                    let src = self.resolve_image(isrc, *by_name);
                    self.segments.push(Segment::Image {
                        src,
                        written: isrc.to_string(),
                        alt,
                        link: Some(target.to_string()),
                        source: n.children[0].source.clone(),
                        size: *size,
                    });
                    return;
                }
                // links are distinguished by color only: egui draws underlines at the bottom
                // of the (1.6×) line box, far below the baseline
                let mut c = st.clone();
                c.color = color(t.link);
                let start = self.job.text.len();
                let was = std::mem::replace(&mut self.in_link, true);
                self.nodes(r, &n.children, &c, false);
                self.in_link = was;
                let end = self.job.text.len();
                if end > start {
                    self.links.push((start..end, Mark::Link(target.to_string())));
                }
            }
            InlineKind::Image { src, size, by_name, .. } => {
                let alt = r.value(n);
                if top && self.split_images {
                    let alt = alt.to_string();
                    self.flush();
                    let written = src.to_string();
                    let src = self.resolve_image(src, *by_name);
                    self.segments.push(Segment::Image {
                        src,
                        written,
                        alt,
                        link: None,
                        source: n.source.clone(),
                        size: *size,
                    });
                } else {
                    let mut c = st.clone();
                    c.color = color(t.meta_text);
                    let shown = format!("[{}]", if alt.is_empty() { "image" } else { alt });
                    self.push_src(&shown, &c, &n.source, false);
                }
            }
            InlineKind::RawInline => {
                // M1: raw inline HTML is shown as de-emphasised source
                let mut c = st.clone();
                c.color = color(t.meta_text);
                self.push_src(r.value(n), &c, &n.source, st.transform == TextTransform::None);
            }
            InlineKind::Math { display } => {
                let mut failed = false;
                if let Some((images, ppp)) = self.math {
                    let tex = r.value(n);
                    let q = MathQuery {
                        tex: tex.into(),
                        // display style (`$$…$$` in a paragraph), still placed in the text flow
                        display: *display,
                        px_per_em: st.size * MATH_SCALE * ppp,
                        color: st.color,
                        max_width: None,
                        measure: self.measure,
                    };
                    let (query, state) = ask_math(images, q, self.math_width * ppp);
                    match state {
                        MathState::Ready(mbox) => {
                            self.push_math(st, &n.source, query, mbox, ppp);
                            return;
                        }
                        MathState::Empty => {
                            self.push_src("", st, &n.source, false);
                            return;
                        }
                        MathState::Failed(_) => failed = true,
                        MathState::Pending | MathState::Unavailable => {}
                    }
                }
                // not rendered (yet): TeX source in monospace (like the export's C36 placeholder)
                let mut c = st.clone();
                c.fam = st.fam.mono();
                c.size = (st.size * t.mono_scale).round();
                c.color = if failed {
                    color(t.alert[4])
                } else {
                    color(t.math_block.text)
                };
                c.transform = TextTransform::None;
                let v = r.value(n);
                let verbatim = v.len() == n.content.len();
                let a = self.job.text.len() as u32;
                self.push(v, &c);
                let b = self.job.text.len() as u32;
                if verbatim {
                    self.map.push(a..b, n.content.clone(), PieceKind::Visible);
                } else {
                    self.map.push(a..b, n.source.clone(), PieceKind::Atom);
                }
            }
            InlineKind::FootnoteRef { label } => {
                let mut c = st.clone();
                c.size = (st.size * SCRIPT_SCALE).round();
                c.shift = st.shift + superscript_shift(st.size);
                c.color = color(t.link);
                self.push_src(&format!("[{label}]"), &c, &n.source, false);
            }
            InlineKind::Underline => self.nodes(r, &n.children, st, false),
            // handled in `node` (they need the reveal state)
            InlineKind::WikiLink { .. } | InlineKind::Critic(_) => {}
        }
    }
}

struct Out {
    prims: Vec<Prim>,
    links: Vec<LinkHit>,
    comments: Vec<CommentHit>,
    /// Underline links in this color (`text-decoration: underline` on `a`).
    underline: Option<Color32>,
    /// Column bounds (item-local x): inline boxes are clamped to them, so a box starting a
    /// row (whose left padding epaint drops at the line start) or ending one never paints
    /// outside the column.
    col: (f32, f32),
}

impl Out {
    fn text(&mut self, pos: Pos2, text: Arc<dyn TextBlock>, marks: Links, frag: FragmentId) {
        let mut after = Vec::new();
        for (range, mark) in &marks {
            // only the marks that draw or record something ask for their geometry
            let spans = || text.ink_spans(range);
            match mark {
                Mark::Box {
                    fill,
                    pad,
                    radius,
                    stroke,
                    ..
                } => {
                    for sp in spans() {
                        let (c0, c1) = (self.col.0 - pos.x, self.col.1 - pos.x);
                        let rect = Rect::from_min_max(
                            pos2((sp.x0 - pad).max(c0.min(sp.x0)), sp.baseline - sp.ascent - pad * 0.5),
                            pos2((sp.x1 + pad).min(c1.max(sp.x1)), sp.baseline + sp.descent + pad * 0.5),
                        );
                        self.prims.push(Prim::Rect {
                            rect: rect.translate(pos.to_vec2()),
                            fill: *fill,
                            stroke: *stroke,
                            radius: *radius,
                        });
                    }
                }
                Mark::Strike(c) => {
                    for sp in spans() {
                        let y = sp.baseline - sp.ascent * 0.32;
                        after.push(Prim::Line {
                            a: pos + vec2(sp.x0, y),
                            b: pos + vec2(sp.x1, y),
                            stroke: Stroke::new(sp.stroke, *c),
                        });
                    }
                }
                Mark::Comment(c) => {
                    if let Some(sp) = spans().first().copied() {
                        let rect = Rect::from_min_max(
                            pos2(sp.x0, sp.baseline - sp.ascent),
                            pos2(sp.x1, sp.baseline + sp.descent),
                        )
                        .translate(pos.to_vec2());
                        self.comments.push(CommentHit { rect, ..(**c).clone() });
                    }
                }
                Mark::Underline(c) => {
                    for sp in spans() {
                        let y = sp.baseline + (sp.descent * 0.35).max(1.5);
                        after.push(Prim::Line {
                            a: pos + vec2(sp.x0, y),
                            b: pos + vec2(sp.x1, y),
                            stroke: Stroke::new(sp.stroke, *c),
                        });
                    }
                }
                Mark::Link(_) => {
                    if let Some(c) = self.underline {
                        for sp in spans() {
                            let y = sp.baseline + (sp.ascent * 0.12).max(1.5);
                            self.prims.push(Prim::Line {
                                a: pos + vec2(sp.x0, y),
                                b: pos + vec2(sp.x1, y),
                                stroke: Stroke::new(sp.stroke, c),
                            });
                        }
                    }
                }
                Mark::Math { query, .. } if query.measure => {}
                Mark::Math { query, mbox, ppp } => {
                    // the placeholder pair never breaks: one span; its last glyph (the
                    // text-style space) carries the text baseline
                    let Some(sp) = spans().last().copied() else { continue };
                    let base = text
                        .ink_spans(&(range.end.saturating_sub(2)..range.end))
                        .last()
                        .map_or(sp.baseline, |s| s.baseline);
                    let w = mbox.width / ppp;
                    let x = (sp.x0 + sp.x1 - w) * 0.5;
                    let size = vec2(mbox.size[0] as f32, mbox.size[1] as f32) / *ppp;
                    let min = pos2(x - mbox.pad / ppp, base - mbox.baseline / ppp);
                    after.push(Prim::Math {
                        rect: Rect::from_min_size(min, size).translate(pos.to_vec2()),
                        key: mbox.key,
                        query: query.clone(),
                        clip: None,
                    });
                }
            }
        }
        let prim = self.prims.len();
        self.prims.push(Prim::Text { pos, frag, text });
        self.prims.extend(after);
        for (range, mark) in marks {
            if let Mark::Link(target) = mark {
                self.links.push(LinkHit { prim, range, target });
            }
        }
    }
}

/// Asks for a formula shown at most `limit_px` wide (its column or table cell). The provider
/// renders it at natural size when it fits and scaled to the column (bucketed) when not, and
/// keeps geometry apart from pixels (`markise_blocks::math::MathService`), so neither a column
/// resize nor cache pressure from full-size bitmaps re-renders formulas that are shown as-is.
fn ask_math(images: &dyn Images, mut q: MathQuery, limit_px: f32) -> (Arc<MathQuery>, MathState) {
    q.max_width = Some(limit_px.max(1.0));
    let state = images.math(&q);
    (Arc::new(q), state)
}

/// Places a rendered display formula centred in the column with half an em above and below;
/// a formula wider than the column is scaled down to fit. Returns the new `y`.
#[allow(clippy::too_many_arguments)]
fn math_display(
    out: &mut Out,
    mbox: &MathBox,
    query: Arc<MathQuery>,
    x: f32,
    y: f32,
    width: f32,
    font_size: f32,
    ppp: f32,
) -> f32 {
    let margin = font_size * 0.5;
    let pad = mbox.pad / ppp;
    let (w, h) = (mbox.size[0] as f32 / ppp, mbox.size[1] as f32 / ppp);
    let s = if w - 2.0 * pad > width && w > 0.0 {
        (width / (w - 2.0 * pad)).min(1.0)
    } else {
        1.0
    };
    let (dw, dh) = (w * s, h * s);
    let min = pos2(x + (width - dw) * 0.5, y + margin);
    out.prims.push(Prim::Math {
        rect: Rect::from_min_size(min, vec2(dw, dh)),
        key: mbox.key,
        query,
        clip: None,
    });
    y + margin + dh + margin
}

/// Horizontal room to keep free at the right edge of a wrapped job so the right padding of an
/// inline box (code, `mark`) at the end of a row stays inside the column: the largest box
/// padding in the job. Wrapping at `width - reserve` keeps the padding attached to its box —
/// it can never wrap to another row on its own, and the painted box cannot overflow.
fn box_reserve(marks: &Links) -> f32 {
    marks
        .iter()
        .filter_map(|(_, m)| match m {
            Mark::Box { pad, .. } => Some(*pad),
            _ => None,
        })
        .fold(0.0, f32::max)
}

/// Largest extra width per space, in multiples of the normal space width: a justified space is
/// at most 1.5× its normal width (owner decision); rows that would need more stay ragged.
pub const JUSTIFY_MAX_EXTRA: f32 = 0.5;

/// Characters justification may widen (word separators), CSS Text §7.
fn is_stretch_space(c: char) -> bool {
    matches!(c, ' ' | '\u{a0}' | '\u{3000}' | '\u{1361}')
}

/// Justified paragraph text: shaped once with left alignment for line breaking, then each
/// row that should be justified is re-built as its own job whose inter-word spaces carry the
/// extra width (as leading space of the following run). Letters are never spaced apart.
/// Not justified: the last row, rows ending in a hard break, rows with fewer than two
/// stretchable spaces, rows whose per-space expansion would exceed [`JUSTIFY_MAX_EXTRA`] × the
/// normal space width (left ragged instead), and spaces inside code spans. Returns (height, first row
/// height).
fn justify_text(
    out: &mut Out,
    shaper: &mut dyn TextShaper,
    job: StyledText,
    marks: Links,
    at: Pos2,
    width: f32,
    frag: FragmentId,
) -> (f32, f32) {
    let g = shaper.shape(&job, wrapped(width));
    let first_h = g.first_line_height().unwrap_or(0.0);
    let total_h = g.size().y;
    let text = &job.text;
    let no_stretch: Vec<Range<usize>> = marks
        .iter()
        .filter(|(_, m)| matches!(m, Mark::Box { stretch: false, .. } | Mark::Math { .. }))
        .map(|(r, _)| r.clone())
        .collect();
    let lines = g.lines();
    let clusters = g.clusters();
    // per row: (byte range, byte offsets of stretch spaces, extra per space)
    let mut plans: Vec<(Range<usize>, Vec<usize>, f32)> = Vec::new();
    let nrows = lines.len();
    let mut any = false;
    let mut k = 0usize;
    for (ri, line) in lines.iter().enumerate() {
        let start = k;
        while k < clusters.len() && clusters[k].line == ri {
            k += 1;
        }
        let row = &clusters[start..k];
        let mut spaces = Vec::new();
        let mut extra = 0.0;
        let last = ri + 1 == nrows || line.ends_with_newline;
        let first_ink = row.iter().position(|c| !c.ch.is_whitespace());
        let last_ink = row.iter().rposition(|c| !c.ch.is_whitespace());
        if !last && let (Some(fi), Some(li)) = (first_ink, last_ink) {
            // the cap must hold for every participating space: compare with the narrowest
            let mut space_w: f32 = f32::MAX;
            for c in row.iter().take(li).skip(fi + 1) {
                if is_stretch_space(c.ch) && !no_stretch.iter().any(|r| r.contains(&c.byte)) {
                    spaces.push(c.byte);
                    space_w = space_w.min(c.advance);
                }
            }
            // clusters come in visual order: in RTL or mixed rows the offsets are not ascending
            spaces.sort_unstable();
            spaces.dedup();
            let right = row[li].x + row[li].advance;
            let slack = width - right;
            if spaces.len() >= 2 && slack > 0.0 {
                let e = slack / spaces.len() as f32;
                if e <= JUSTIFY_MAX_EXTRA * space_w {
                    extra = e;
                    any = true;
                } else {
                    spaces.clear();
                }
            } else {
                spaces.clear();
            }
        }
        plans.push((line.range.clone(), spaces, extra));
    }
    if !any {
        out.text(at, g, marks, frag);
        return (total_h, first_h);
    }
    for (line, (range, spaces, extra)) in lines.iter().zip(plans) {
        // the row's text, runs clipped to the row; a stretched space gives its extra width
        // to the run that follows it
        let mut rj = StyledText {
            break_on_newline: false,
            source_map: job
                .source_map
                .as_ref()
                .map(|m| Arc::new(m.slice(range.start as u32..(range.start + row_len(text, &range)) as u32))),
            ..StyledText::default()
        };
        let row_text = &text[range.clone()];
        let row_text = row_text.strip_suffix('\n').unwrap_or(row_text);
        let end = range.start + row_text.len();
        let mut cuts: Vec<usize> = spaces
            .iter()
            .map(|&b| b + text[b..].chars().next().map_or(1, char::len_utf8))
            .collect();
        cuts.retain(|&c| c > range.start && c < end);
        cuts.sort_unstable();
        cuts.dedup();
        for run in &job.runs {
            let s0 = run.range.start.max(range.start);
            let s1 = run.range.end.min(end);
            if s0 >= s1 {
                continue;
            }
            let mut pos = s0;
            let mut lead = if run.range.start >= range.start { run.lead } else { 0.0 };
            // a stretched space just before this run: its extra width leads the run
            if cuts.contains(&s0) {
                lead += extra;
            }
            for &c in cuts.iter().filter(|&&c| c > s0 && c < s1) {
                rj.append(&text[pos..c], lead, run.style.clone());
                pos = c;
                lead = extra;
            }
            rj.append(&text[pos..s1], lead, run.style.clone());
        }
        if rj.text.is_empty() {
            continue;
        }
        let row_marks: Links = marks
            .iter()
            .filter_map(|(r, m)| {
                let a = r.start.max(range.start);
                let b = r.end.min(end);
                (a < b).then(|| (a - range.start..b - range.start, m.clone()))
            })
            .collect();
        let rg = shaper.shape(&rj, None);
        let row_frag = FragmentId {
            offset: range.start as u32,
            ..frag
        };
        out.text(at + vec2(line.origin.x, line.origin.y), rg, row_marks, row_frag);
    }
    (total_h, first_h)
}

/// Length of a justified row's text without its trailing `\n`.
fn row_len(text: &str, range: &Range<usize>) -> usize {
    let t = &text[range.clone()];
    t.strip_suffix('\n').unwrap_or(t).len()
}

/// Horizontal offset of a galley anchor for `halign` within `width` (epaint places centered
/// rows around x = 0 and right-aligned rows left of it).
fn align_dx(a: Align, width: f32) -> f32 {
    match a {
        Align::Center => width * 0.5,
        Align::Max => width,
        Align::Min => 0.0,
    }
}

fn halign(a: TextAlign) -> (Align, bool) {
    match a {
        TextAlign::Start => (Align::Min, false),
        TextAlign::Center => (Align::Center, false),
        TextAlign::End => (Align::Max, false),
        TextAlign::Justify => (Align::Min, true),
    }
}

/// Marker text for list item number `n` in CSS `list-style-type` `style`.
fn format_number(n: u64, style: &str) -> Option<String> {
    let alpha = |upper: bool| -> String {
        // bijective base 26: 1 = a, 26 = z, 27 = aa
        let mut n = n.max(1);
        let mut v = Vec::new();
        while n > 0 {
            n -= 1;
            let c = (b'a' + (n % 26) as u8) as char;
            v.push(if upper { c.to_ascii_uppercase() } else { c });
            n /= 26;
        }
        v.iter().rev().collect()
    };
    let roman = |upper: bool| -> String {
        if n == 0 || n >= 4000 {
            return n.to_string();
        }
        let table = [
            (1000, "m"),
            (900, "cm"),
            (500, "d"),
            (400, "cd"),
            (100, "c"),
            (90, "xc"),
            (50, "l"),
            (40, "xl"),
            (10, "x"),
            (9, "ix"),
            (5, "v"),
            (4, "iv"),
            (1, "i"),
        ];
        let mut n = n;
        let mut out = String::new();
        for (v, s) in table {
            while n >= v {
                out.push_str(s);
                n -= v;
            }
        }
        if upper { out.to_uppercase() } else { out }
    };
    Some(match style {
        "lower-alpha" | "lower-latin" => alpha(false),
        "upper-alpha" | "upper-latin" => alpha(true),
        "lower-roman" => roman(false),
        "upper-roman" => roman(true),
        "decimal-leading-zero" => format!("{n:02}"),
        "decimal" => n.to_string(),
        _ => return None,
    })
}

/// Wrap width for [`TextShaper::shape`] (at least 1 point).
fn wrapped(width: f32) -> Option<f32> {
    Some(width.max(1.0))
}

const CARD_LABEL_CHARS: usize = 200;

/// A card's padding: between its edges and its content, on every side (ADR 0018).
pub(crate) fn card_padding(t: &Theme) -> f32 {
    (t.font_size * 0.8).round()
}

/// The part of a native block's ground or bar that lies in one item (ADR 0021).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub rect: Rect,
    pub fill: Color32,
    /// The block's first item: this starts another block, whatever came before it.
    pub opens: bool,
    /// Its last: nothing below it goes on from it, whatever looks the same.
    pub closes: bool,
    /// An edge around all of it, and how round its corners are: a section's frame (ADR 0026).
    pub stroke: Stroke,
    pub radius: f32,
}

/// All of a band, however many items it takes up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandRun {
    pub rect: Rect,
    pub fill: Color32,
    pub stroke: Stroke,
    pub radius: f32,
}

/// The bands of the items on screen, in order, each with where its item stands, as whole rectangles.
/// A host moves each item to a pixel of its own, so an item's bottom and the next one's top need not
/// be the same `y`: painted item by item, a translucent ground leaves a line of nothing or of twice
/// the tint there. Here a band goes on from where the one before it in the same block went.
pub fn merged_bands<'a>(items: impl IntoIterator<Item = (Pos2, &'a [Band])>) -> Vec<BandRun> {
    let mut runs: Vec<BandRun> = Vec::new();
    // of each run: it comes from above what is here, and it has ended
    let mut ends: Vec<(bool, bool)> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for (origin, bands) in items {
        let mut going = Vec::with_capacity(bands.len());
        for b in bands {
            let r = b.rect.translate(origin.to_vec2());
            let run = (!b.opens)
                .then(|| {
                    open.iter().copied().find(|&i| {
                        let had = &runs[i];
                        had.fill == b.fill
                            && had.stroke == b.stroke
                            && had.rect.min.x == r.min.x
                            && had.rect.max.x == r.max.x
                    })
                })
                .flatten();
            let at = match run {
                Some(i) => {
                    runs[i].rect.max.y = r.max.y;
                    i
                }
                None => {
                    runs.push(BandRun {
                        rect: r,
                        fill: b.fill,
                        stroke: b.stroke,
                        radius: b.radius,
                    });
                    ends.push((!b.opens, false));
                    runs.len() - 1
                }
            };
            if b.closes {
                ends[at].1 = true;
            } else {
                going.push(at);
            }
        }
        open = going;
    }
    // what goes on past what is here goes straight off it: an edge or a corner is for a true end only.
    // A host is given the items on screen, so that much past them is off it.
    for (run, (from_above, ended)) in runs.iter_mut().zip(ends) {
        let reach = if run.stroke.width > 0.0 || run.radius > 0.0 {
            run.radius + run.stroke.width + 1.0
        } else {
            0.0
        };
        if from_above {
            run.rect.min.y -= reach;
        }
        if !ended {
            run.rect.max.y += reach;
        }
    }
    runs
}

/// A native opener with no label row, without the gap before it: what makes the space above the
/// block's first field its padding, as below its last.
pub(crate) fn quiet_opener_height(t: &Theme) -> f32 {
    (card_padding(t) - t.block_spacing).max(0.0)
}

/// How far below a card's top edge its controls reach (the viewer's buttons: a margin, then a side).
pub(crate) fn card_controls_reach(t: &Theme) -> f32 {
    4.0 + t.line_px().min(22.0)
}

/// Height of a card's opener without the gap before it: padding, then one line of label.
pub(crate) fn card_opener_height(t: &Theme) -> f32 {
    let size = t.font_size * 0.85;
    card_padding(t) + size * 1.4
}

/// The shown label of a named container: name and arguments on one line, at most
/// [`CARD_LABEL_CHARS`] characters. The source keeps them whole.
fn card_label(name: &str, args: &str) -> String {
    let mut out = String::with_capacity(name.len().min(CARD_LABEL_CHARS) + args.len().min(CARD_LABEL_CHARS) + 4);
    let joined = name
        .chars()
        .chain(" ".chars().filter(|_| !args.is_empty()))
        .chain(args.chars());
    let mut count = 0;
    let mut blank = false;
    for c in joined {
        if c.is_whitespace() || c.is_control() {
            blank = !out.is_empty();
            continue;
        }
        count += 1 + usize::from(blank);
        if count >= CARD_LABEL_CHARS {
            out.push('…');
            break;
        }
        if blank {
            out.push(' ');
            blank = false;
        }
        out.push(c);
    }
    out
}

/// Room at the right end of a card's first row for its buttons.
const CARD_BUTTONS_ROOM: f32 = 60.0;

/// `text` shaped on one row of at most `room` points, cut with `…` to fit. The shaper has the last
/// word on what fits: it is cut in proportion until it does.
fn one_row(shaper: &mut dyn TextShaper, text: &str, st: &Style, room: f32) -> Arc<dyn TextBlock> {
    let mut g = shaper.shape(&StyledText::single(text.to_string(), st.text_style()), None);
    let mut chars = text.chars().count();
    while g.size().x > room && chars > 1 {
        chars = (chars - 1).min((chars as f32 * room / g.size().x) as usize).max(1);
        let cut: String = text.chars().take(chars).chain(['…']).collect();
        g = shaper.shape(&StyledText::single(cut, st.text_style()), None);
        if chars == 1 {
            break;
        }
    }
    g
}

/// Lays out item `idx` of `model` (a view model of `doc`). The result is item-relative: it
/// does not depend on where the item is in the document (positions, fragment ids and source
/// maps are relative to the item's start), so it is cached by content.
pub fn layout_item(
    doc: &dyn FormatDoc,
    model: &DocModel,
    idx: usize,
    p: &LayoutParams,
    shaper: &mut dyn TextShaper,
    images: &dyn Images,
) -> BlockLayout {
    let t = p.theme;
    let Some(item) = model.items.get(idx) else {
        return BlockLayout::default();
    };
    if item.kind == ItemKind::Hidden
        || (item.raw.as_deref() == Some(&markise_doc::RawPresentation::Comment)
            && !p.focus.is_some_and(|f| f.raw_source))
    {
        return BlockLayout::default();
    }
    let origin = model.item_start(idx);
    let text = doc.text();
    // content lines of the item (absolute): its segment's pieces, or the leaf's lines
    let lines: Vec<Span> = match &item.kind {
        ItemKind::Empty | ItemKind::Rule | ItemKind::Toc | ItemKind::ContainerMarker { .. } => Vec::new(),
        _ => model.item_lines(doc, idx),
    };

    let gap = match item.gap {
        // a card's closer: only the card's padding between the last block and the edge
        _ if item.kind == (ItemKind::ContainerMarker { close: true }) => 0.0,
        // a native title's size is its own, whatever its level (ADR 0021)
        Gap::Normal if p.native.is_some() => t.block_spacing,
        Gap::None => 0.0,
        Gap::Tight => 3.0,
        Gap::Normal => match item.kind {
            ItemKind::Heading { level } => t.headings[(level as usize - 1).min(5)].margin_top.max(t.block_spacing),
            _ => t.block_spacing,
        },
    };

    // ---- containers: indentation, quote bars, markers
    let mut x = (p.disclosure_depth.min(16) as f32 * 16.0).min(p.width * 0.4);
    let mut text_color = color(t.text);
    let mut deco: Vec<Prim> = Vec::new();
    // (x, marker) drawn after the content height is known
    let mut markers: Vec<(f32, f32, MarkerKind)> = Vec::new();
    let mut quote_bars: Vec<(f32, Color32, bool)> = Vec::new();
    if p.disclosure_depth > 0 {
        quote_bars.push(((x - 8.0).max(0.0), color(t.rule), false));
    }
    let mut quote_bgs: Vec<(f32, bool)> = Vec::new();
    let mut callout_head: Option<(&CalloutView, Color32)> = None;
    let mut callout_closed = false;
    // plain (non-alert) quote styling of the innermost quote
    let mut in_quote = false;
    // first leaf of a quote with generated `::before` text
    let mut quote_prefix_here = false;
    // x before each container and its level count (for the virtual paragraph's indentation)
    let mut level_x: Vec<(f32, u16)> = Vec::new();
    // ordinal of the next list item container (outermost first)
    let mut list_item = 0u16;
    // left edge and right margin of each card around the item (ADR 0018)
    let mut cards: Vec<(f32, f32)> = Vec::new();
    let mut card_right = 0.0;
    let card_inset = card_padding(t);
    for c in item.containers.iter() {
        level_x.push((x, if matches!(c, Container::ListItem { .. }) { 2 } else { 1 }));
        match c {
            Container::Card => {
                cards.push((x, card_right));
                x += card_inset;
                card_right += card_inset;
                quote_prefix_here = false;
            }
            Container::Quote {
                callout: alert,
                head,
                first,
            } => {
                let bar = match alert {
                    Some(k) => color(crate::callout::accent_rgba(t, *k)),
                    None => color(t.quote_bar),
                };
                if t.quote_bar_width > 0.0 || alert.is_some() {
                    quote_bars.push((x, bar, *first));
                }
                if alert.is_none() && t.quote_bg.0[3] > 0 {
                    quote_bgs.push((x, *first));
                }
                in_quote = alert.is_none();
                quote_prefix_here = alert.is_none() && *first && t.quote_prefix.is_some();
                callout_head = head.as_deref().map(|h| (h, bar)).or(callout_head);
                x += t.quote_indent;
                if alert.is_none() {
                    text_color = color(t.quote_text);
                }
            }
            Container::ListItem { marker, .. } => {
                quote_prefix_here = false;
                if let Some(m) = marker {
                    markers.push((x, t.list_indent, MarkerKind::List(m.clone(), list_item)));
                }
                list_item += 1;
                x += t.list_indent;
            }
            Container::Footnote { label } => {
                quote_prefix_here = false;
                if let Some(l) = label {
                    markers.push((x, t.list_indent * 1.4, MarkerKind::Footnote(l.clone())));
                }
                x += t.list_indent * 1.4;
            }
        }
    }
    let width = (p.width - x - card_right).max(40.0);
    let line_px = t.line_px();
    let mut diagram_controls = None;
    let mut out = Out {
        prims: Vec::new(),
        links: Vec::new(),
        comments: Vec::new(),
        underline: t.link_underline.then(|| color(t.link)),
        col: (x, x + width),
    };
    let mut y = gap;
    let mut divider_mid = None;
    let mut toggle = None;
    let mut empty_anchor = None;
    let mut warning = None;
    let mut plaque_rect = None;
    let mut note = None;
    let mut practice_row = None;
    let mut practice_answer = None;

    if let Some((head, accent)) = callout_head {
        // the quote bar's colour is too faint for text
        let accent = if head.accent == markise_doc::CalloutAccent::Quote {
            color(t.quote_text)
        } else {
            accent
        };
        let mut st = Style::base(t.font_size, line_px, accent);
        st.fam = FontRole::Bold;
        let open = head.open.map(|written| p.callout_open.unwrap_or(written));
        callout_closed = open == Some(false);
        let icon_x = x + open.map_or(0.0, |_| crate::callout::CHEVRON_SLOT);
        let text_x = icon_x + head.icon.map_or(0.0, |_| crate::callout::ICON_SLOT);
        let room = (width - (text_x - x)).max(40.0);
        let written = head.title.as_ref().zip(lines.first()).map(|(r, first)| {
            let at = first.start + r.start as usize;
            doc.inline(
                InlineSource::Lines(&[Span::new(at, first.start + r.end as usize)]),
                origin,
            )
        });
        let top = y;
        let mut b = InlineBuilder::new(t, model, true)
            .with_math(images, p.ppp, room)
            .with_links(p.links)
            .review_view(p.review)
            .reveal(&text[origin..], p.focus);
        if let Some(rich) = &written {
            b.nodes(rich, &rich.nodes, &st, true);
            b.flush();
        }
        let mut drawn = false;
        for seg in b.segments {
            if let Segment::Text(job, links) = seg {
                let g = shaper.shape(&job, wrapped(room));
                let h = g.size().y;
                out.text(pos2(text_x, y), g, links, FragmentId::new(FragmentKind::Title));
                y += h;
                drawn = true;
            }
        }
        if !drawn {
            let g = shaper.shape(
                &StyledText::single(head.label.to_string(), st.text_style()),
                wrapped(room),
            );
            let h = g.size().y;
            out.text(pos2(text_x, y), g, Vec::new(), FragmentId::label());
            y += h;
        }
        if let Some(icon) = head.icon {
            let center = pos2(icon_x + crate::callout::ICON_SLOT / 2.0 - 2.0, top + line_px / 2.0);
            out.prims.extend(crate::callout::icon_prims(icon, center, 14.0, accent));
        }
        if let Some(open) = open {
            out.prims.push(crate::callout::chevron(
                pos2(x + 7.0, top + line_px / 2.0),
                open,
                accent,
            ));
            // the whole header is the control (no caret from a click there)
            toggle = Some(Rect::from_min_size(pos2(x, top), vec2(width, y - top)));
        }
        y += 2.0;
    }

    let content_top = y;
    let mut first_line_h = line_px;
    // whether the first line is text (not a block image): markers centre on its glyphs
    let mut first_is_text = true;
    match &item.kind {
        _ if item.raw.is_some() && p.focus.is_some_and(|f| f.raw_source) => {
            y = code_box(
                &mut out,
                shaper,
                t,
                &t.meta_block,
                &lines,
                origin,
                item.segment.as_ref(),
                text,
                "html",
                x,
                y,
                width,
                p.focus.and_then(|f| f.compose.as_ref()),
            );
        }
        _ if p.disclosure.is_some() => {
            let (title, open) = p.disclosure.unwrap();
            let mut st = Style::base(t.font_size, line_px, text_color);
            st.fam = FontRole::Bold;
            let mut job = StyledText::single(title.to_owned(), st.text_style());
            let mut map = SourceMap::default();
            map.push(0..job.text.len() as u32, 0..0, PieceKind::Synthetic);
            job.source_map = Some(Arc::new(map));
            let g = shaper.shape(&job, wrapped((width - 36.0).max(1.0)));
            let h = g.size().y + 12.0;
            let rect = Rect::from_min_size(pos2(x, y), vec2(width, h));
            out.prims.push(Prim::Rect {
                rect,
                fill: color(t.meta_block.background),
                stroke: Stroke::new(1.0, color(t.rule)),
                radius: 4.0,
            });
            let center = pos2(x + 14.0, y + h / 2.0);
            let offsets = if open {
                [[-4.0, -2.0], [4.0, -2.0], [0.0, 3.0]]
            } else {
                [[-2.0, -4.0], [-2.0, 4.0], [3.0, 0.0]]
            };
            out.prims.push(Prim::Path {
                points: offsets.into_iter().map(|[dx, dy]| center + vec2(dx, dy)).collect(),
                closed: true,
                fill: text_color,
                stroke: Stroke::NONE,
                dash: None,
            });
            out.text(pos2(x + 28.0, y + 6.0), g, Vec::new(), FragmentId::label());
            toggle = Some(rect);
            y += h;
        }
        ItemKind::Paragraph => {
            // a segment of a very large paragraph shows its line pieces: inline markup
            // spanning segment borders is not matched (documented approximation)
            let mut content_lines: &[Span] = &lines;
            if callout_head.is_some() {
                // drop the `[!KIND]` marker line (spec 01 R3.3.4), as the export does
                content_lines = content_lines.get(1..).unwrap_or(&[]);
            }
            if callout_closed {
                content_lines = &[];
            }
            // (lines joined with `\n` are empty only for no lines or one empty line)
            let mut empty = content_lines.is_empty() || (content_lines.len() == 1 && content_lines[0].is_empty());
            let rich = (!empty).then(|| doc.inline(InlineSource::Lines(content_lines), origin));
            // a leaf of nothing but a hidden note is a place for the caret like an empty one, until
            // the caret there shows the note
            if rich.as_ref().is_some_and(|r| only_hidden(r, p.focus)) {
                empty = true;
            }
            let titled = callout_head.is_some_and(|(h, _)| h.title.is_some());
            // (a closed callout offers no place in what it hides)
            if empty && item.segment.is_none() && !titled && !callout_closed {
                let rel = content_lines.first().map_or(0, |l| l.start.saturating_sub(origin)) as u32;
                empty_anchor = Some((Rect::from_min_size(pos2(x, y), vec2(0.0, line_px)), rel));
            }
            if let Some(rich) = rich.filter(|_| !empty) {
                let mut st = Style::base(t.font_size, line_px, text_color);
                st.italic = in_quote && t.quote_italic;
                let mut b = InlineBuilder::new(t, model, true)
                    .with_math(images, p.ppp, width)
                    .with_links(p.links)
                    .review_view(p.review)
                    .reveal(&text[origin..], p.focus);
                if quote_prefix_here
                    && item.segment.as_ref().is_none_or(BlockSegment::first)
                    && let Some(pre) = &t.quote_prefix
                    && generated_drawable(pre.trim(), |s| shaper.has_glyphs(&st.text_style(), s))
                {
                    b.push_synthetic(pre, &st, 0);
                    if !pre.ends_with(char::is_whitespace) {
                        // CSS themes space the generated marker with a margin
                        b.push_synthetic("\u{2009}", &st, 0);
                    }
                }
                b.nodes(&rich, &rich.nodes, &st, true);
                if let Some(n) = rich.nodes.last() {
                    b.trailing_ws(n.source.end, &st);
                }
                b.flush();
                let (ha, justify) = halign(t.text_align);
                let only_image = b.segments.len() == 1 && matches!(b.segments[0], Segment::Image { .. });
                let multi = b.segments.len() > 1;
                let mut first = true;
                for (si, seg) in b.segments.into_iter().enumerate() {
                    match seg {
                        Segment::Text(mut job, links) => {
                            // whitespace-only runs between images collapse
                            if job.text.trim().is_empty() {
                                continue;
                            }
                            job.base_dir = segment_base_dir(item.segment.as_ref());
                            let frag = FragmentId::new(if multi {
                                FragmentKind::Run(si as u32)
                            } else {
                                FragmentKind::Para
                            });
                            let tw = (width - box_reserve(&links)).max(40.0);
                            let (h, first_h) = if justify {
                                justify_text(&mut out, shaper, job, links, pos2(x, y), tw, frag)
                            } else {
                                job.halign = ha;
                                let g = shaper.shape(&job, wrapped(tw));
                                let fh = g.first_line_height().unwrap_or(line_px);
                                let h = g.size().y;
                                out.text(pos2(x + align_dx(ha, tw), y), g, links, frag);
                                (h, fh)
                            };
                            if first {
                                first_line_h = first_h;
                            }
                            y += h;
                        }
                        Segment::Image {
                            src,
                            written,
                            alt,
                            link,
                            source,
                            size,
                        } => {
                            if let Some(target) = link {
                                // (the image's primitive comes first in `layout_image`)
                                out.links.push(LinkHit {
                                    prim: out.prims.len(),
                                    range: 0..0,
                                    target,
                                });
                            }
                            let h = layout_image(
                                &mut out, shaper, images, t, &src, &written, &alt, x, y, width, only_image, source,
                                size,
                            );
                            if first {
                                first_line_h = h.min(line_px);
                                first_is_text = false;
                            }
                            y += h;
                            // a picture's caption, in a view made for pictures
                            if p.native
                                .is_some_and(|n| n.view.kind == crate::native::NativeKind::Media)
                                && !alt.trim().is_empty()
                            {
                                let size = t.font_size * 0.85;
                                let st = Style::base(size, size * 1.4, color(t.meta_text));
                                let g = shaper.shape(&StyledText::single(alt.clone(), st.text_style()), wrapped(width));
                                let cap = g.size().y;
                                out.text(pos2(x, y + 2.0), g, Vec::new(), FragmentId::label());
                                y += cap + 2.0;
                            }
                        }
                    }
                    first = false;
                }
            }
        }
        ItemKind::Heading { level } => {
            let li = (*level as usize - 1).min(5);
            let title = p.native.map(|n| crate::native::title_style(n.view, t));
            let hs = title.as_ref().map_or(&t.headings[li], |(hs, _)| hs);
            let d = title.as_ref().map_or(&t.heading_decor[li], |(_, d)| d);
            let rich = doc.inline(InlineSource::Lines(&lines), origin);
            let mut st = Style::base(hs.size, hs.size * 1.3, color(hs.color));
            st.fam = if hs.bold {
                FontRole::HeadingBold
            } else {
                FontRole::Heading
            };
            st.italic = d.italic;
            st.letter_spacing = d.letter_spacing;
            st.transform = d.transform;
            let mut b = InlineBuilder::new(t, model, false)
                .with_math(images, p.ppp, width)
                .with_links(p.links)
                .review_view(p.review)
                .reveal(&text[origin..], p.focus);
            let head_font = st.text_style();
            if let Some(pre) = d
                .prefix
                .as_deref()
                .filter(|p| !p.trim().is_empty() && generated_drawable(p.trim(), |s| shaper.has_glyphs(&head_font, s)))
            {
                let mut ps = st.clone();
                if let Some(c) = d.prefix_color {
                    ps.color = color(c);
                }
                ps.transform = TextTransform::None;
                b.push_synthetic(pre, &ps, 0);
            }
            b.nodes(&rich, &rich.nodes, &st, true);
            if let Some(n) = rich.nodes.last() {
                b.trailing_ws(n.source.end, &st);
            }
            if let Some(suf) = d
                .suffix
                .as_deref()
                .filter(|p| !p.trim().is_empty() && generated_drawable(p.trim(), |s| shaper.has_glyphs(&head_font, s)))
            {
                let mut ss = st.clone();
                ss.transform = TextTransform::None;
                let end = item.len as u32;
                b.push_synthetic(suf, &ss, end);
            }
            let (job, links) = b.take();
            let empty_heading = job.text.is_empty();
            let job = if job.text.is_empty() {
                StyledText::single(" ", st.text_style())
            } else {
                job
            };
            // box: optional left bar, padding, background (full width or hugging the text)
            let bar_w = d.bar.map_or(0.0, |(w, _)| w);
            let [pad_x, pad_y] = [d.padding[0].min(width * 0.25), d.padding[1]];
            let inner_w = (width - bar_w - 2.0 * pad_x - box_reserve(&links)).max(40.0);
            // justification of headings is not applied (single lines in practice)
            let (ha, _) = halign(d.align);
            let mut job = job;
            job.halign = ha;
            let g = shaper.shape(&job, wrapped(inner_w));
            first_line_h = g.first_line_height().unwrap_or(line_px) + pad_y;
            let h = g.size().y;
            let text_x = x + bar_w + pad_x + align_dx(ha, inner_w);
            let box_h = h + 2.0 * pad_y;
            if let Some(bg) = d.background {
                let rect = if d.fit {
                    // the text rect is anchor-relative (negative for centred rows)
                    let gr = g.rect().translate(vec2(text_x, 0.0));
                    Rect::from_min_size(
                        pos2(gr.min.x - pad_x - bar_w, y),
                        vec2(gr.width() + 2.0 * pad_x + bar_w, box_h),
                    )
                } else {
                    Rect::from_min_size(pos2(x, y), vec2(width, box_h))
                };
                out.prims.push(Prim::Rect {
                    rect,
                    fill: color(bg),
                    stroke: Stroke::NONE,
                    radius: d.radius,
                });
            }
            if let Some((w, c)) = d.bar {
                out.prims.push(Prim::Rect {
                    rect: Rect::from_min_size(pos2(x, y), vec2(w, box_h)),
                    fill: color(c),
                    stroke: Stroke::NONE,
                    radius: 0.0,
                });
            }
            if empty_heading {
                let rel = lines.first().map_or(0, |l| l.start.saturating_sub(origin)) as u32;
                empty_anchor = Some((Rect::from_min_size(pos2(text_x, y + pad_y), vec2(0.0, h)), rel));
            }
            out.text(pos2(text_x, y + pad_y), g, links, FragmentId::new(FragmentKind::Para));
            y += box_h;
            if let Some(rule) = hs.rule {
                y += 5.0;
                out.prims.push(Prim::Line {
                    a: pos2(x, y),
                    b: pos2(x + width, y),
                    stroke: Stroke::new(1.0, color(rule)),
                });
                y += 1.0;
            }
            y += hs.margin_bottom;
        }
        ItemKind::Code { lang } => {
            let hl = match (p.code_runs, &item.code) {
                (Some(runs), Some(c)) => Some(CodeHl { runs, offset: c.offset }),
                _ => None,
            };
            // folded: the first line alone, drawn as a whole block
            let folded_seg = p.code_folded.and_then(|cf| folded_segment(item.segment.as_ref(), cf));
            let (shown, segment) = match p.code_folded {
                Some(_) => (first_line(&lines), folded_seg.as_ref()),
                None => (&lines[..], item.segment.as_ref()),
            };
            y = code_box_hl(
                &mut out,
                shaper,
                t,
                &t.code_block,
                shown,
                origin,
                segment,
                text,
                lang,
                x,
                y,
                width,
                hl,
                p.focus.and_then(|f| f.compose.as_ref()),
            );
            if let Some(cf) = p.code_folded.filter(|cf| cf.last) {
                y = code_fold_note(&mut out, shaper, t, cf.hidden_lines, x, y, width);
            }
        }
        ItemKind::Math => {
            // a whole block (not one part of a huge one) is rendered; otherwise, while pending,
            // and for invalid TeX the source box is shown (invalid: in the error color)
            let mut state = MathState::Unavailable;
            let mut query = None;
            if item.segment.is_none() {
                let tex: Vec<&str> = lines.iter().map(|l| l.slice(text)).collect();
                let q = MathQuery {
                    tex: tex.join("\n").into(),
                    display: true,
                    px_per_em: t.font_size * MATH_SCALE * p.ppp,
                    color: text_color,
                    max_width: None,
                    measure: false,
                };
                let (q, st) = ask_math(images, q, width * p.ppp);
                state = st;
                query = Some(q);
            }
            match (state, query) {
                (MathState::Ready(mbox), Some(q)) => {
                    y = math_display(&mut out, &mbox, q, x, y, width, t.font_size, p.ppp);
                }
                (state, _) => {
                    let mut style = t.math_block;
                    if matches!(state, MathState::Failed(_)) {
                        style.text = t.alert[4];
                    }
                    y = code_box(
                        &mut out,
                        shaper,
                        t,
                        &style,
                        &lines,
                        origin,
                        item.segment.as_ref(),
                        text,
                        "math",
                        x,
                        y,
                        width,
                        p.focus.and_then(|f| f.compose.as_ref()),
                    );
                }
            }
        }
        ItemKind::Diagram { lang } => {
            let first = !matches!(item.segment, Some(BlockSegment::Lines { first: false, .. }));
            if let Some(DiagramState::Done(r)) = p.diagram
                && let Ok(scene) = &**r
            {
                if !first {
                    // the first segment draws the whole scene
                    return BlockLayout::default();
                }
                y = diagram_scene(&mut out, shaper, t, scene, x, y, width);
                let row = diagram_controls_height(t);
                diagram_controls = Some(Rect::from_min_size(pos2(x, y), vec2(width, row)));
                y += row;
            } else {
                if let Some(DiagramState::Done(r)) = p.diagram
                    && let Err(e) = &**r
                    && first
                {
                    let msg = e.to_string();
                    // the notice above the source (spec 02 §8: errors shown inline)
                    let size = t.font_size * 0.85;
                    let st = Style::base(size, (size * 1.4).round(), color(t.alert[3]));
                    let g = shaper.shape(&StyledText::single(msg, st.text_style()), wrapped(width));
                    let h = g.size().y;
                    out.text(pos2(x, y), g, Vec::new(), FragmentId::label());
                    y += h + 4.0;
                }
                let label = format!("{lang} diagram");
                y = code_box(
                    &mut out,
                    shaper,
                    t,
                    &t.math_block,
                    &lines,
                    origin,
                    item.segment.as_ref(),
                    text,
                    &label,
                    x,
                    y,
                    width,
                    p.focus.and_then(|f| f.compose.as_ref()),
                );
            }
        }
        ItemKind::Html => {
            y = code_box(
                &mut out,
                shaper,
                t,
                &t.meta_block,
                &lines,
                origin,
                item.segment.as_ref(),
                text,
                "html",
                x,
                y,
                width,
                p.focus.and_then(|f| f.compose.as_ref()),
            );
        }
        ItemKind::Table => {
            y = layout_table(
                &mut out,
                shaper,
                t,
                doc,
                model,
                origin,
                item.segment.as_ref(),
                text_color,
                x,
                y,
                width,
                images,
                p.ppp,
                p.focus,
                p.links,
                p.review,
            );
        }
        // no height of its own: the picture above it is the block
        ItemKind::ContainerMarker { close: true }
            if p.site.is_some() || matches!(p.section, Some(crate::view::SectionLook::End)) => {}
        ItemKind::ContainerMarker { close: true } => {
            if p.native
                .is_some_and(|n| n.practice == Some(crate::native::PracticeItem::Row))
            {
                let h = crate::native::practice_row_height(t);
                // the gap a paragraph has before it, then a line
                y += t.block_spacing;
                practice_row = Some(Rect::from_min_size(pos2(x, y), vec2(width, h)));
                y += h;
            }
            y += card_inset;
        }
        ItemKind::ContainerMarker { close: false }
            if matches!(p.section, Some(crate::view::SectionLook::Plaque(_))) =>
        {
            if let (Some(crate::view::SectionLook::Plaque(plaque)), Some(&(left, right))) = (p.section, cards.last()) {
                let (rect, why) = layout_plaque(&mut out, shaper, t, plaque, left, p.width - right, y);
                plaque_rect = Some(rect);
                warning = why;
                y = rect.bottom();
            }
        }
        ItemKind::ContainerMarker { close: false } if p.site.is_some() => {
            if let (Some(crate::view::SiteLook::Picture(picture)), Some(&(left, right))) = (p.site, cards.last()) {
                let w = (p.width - left - right).max(40.0);
                let h = picture.height * w / picture.width.max(1.0);
                out.prims.push(Prim::Picture {
                    rect: Rect::from_min_size(pos2(left, y), vec2(w, h)),
                    id: picture.id,
                });
                y += h;
            }
        }
        // no label and nothing else for the row: the block's own first field comes first
        ItemKind::ContainerMarker { close: false }
            if p.native.is_some_and(|n| !n.view.label_row) && p.warnings.is_none() && p.note.is_none() =>
        {
            y += crate::block::quiet_opener_height(t);
        }
        ItemKind::ContainerMarker { close: false } => {
            // the name and arguments as written: uninterpreted, cut for display at a size that
            // lays out at once (a marker is one item, not segmented like a long paragraph)
            let label = match p.native {
                // a row only for what else it holds
                Some(n) if !n.view.label_row => String::new(),
                // data from a package: one row of it, whatever it holds
                Some(n) => card_label(&n.view.label, ""),
                None => doc
                    .named_containers_at(origin)
                    .last()
                    .map_or_else(String::new, |c| card_label(&c.name, &c.args)),
            };
            y += card_inset;
            let size = t.font_size * 0.85;
            // a view with no fill keeps its accent to its bar and its marks
            let ink = p.native.filter(|n| n.view.fill).map_or(color(t.meta_block.text), |n| {
                crate::native::accent_color(n.view.accent.as_deref(), t)
            });
            let mut st = Style::base(size, size * 1.4, ink);
            st.fam = FontRole::Bold;
            // what the row holds, from the left: the icon, the label, the warning. The row is one line
            // in a native view or with a warning, and then each part keeps to its room.
            let row_right = x + width
                - if p.native.is_some() {
                    CARD_BUTTONS_ROOM
                } else {
                    BADGE_RIGHT_ROOM
                };
            let mut label_x = x;
            if let Some(name) =
                (p.native.filter(|n| n.icon_ready && n.view.label_row)).and_then(|n| n.view.icon.as_deref())
            {
                let side = size * 1.2;
                let rect = Rect::from_min_size(pos2(x, y + (size * 1.4 - side) * 0.5), vec2(side, side));
                out.prims.push(Prim::Icon {
                    rect,
                    name: name.into(),
                    tint: ink,
                });
                label_x += side + size * 0.4;
            }
            let room = (row_right - label_x).max(size);
            let why = p.warnings.and_then(|w| w.first().map(|first| (first, w.len())));
            // with a warning the label leaves room for it: at least the symbol and a few words
            let label_room = if why.is_some() {
                (room - size * 12.0).max(room * 0.4)
            } else {
                room
            };
            let g = if p.native.is_some() || why.is_some() {
                one_row(shaper, &label, &st, label_room)
            } else {
                shaper.shape(&StyledText::single(label, st.text_style()), wrapped(width))
            };
            let h = g.size().y.max(size * 1.4);
            let label_w = g.size().x;
            out.text(pos2(label_x, y), g, Vec::new(), FragmentId::label());
            if let Some(why) = why {
                warning = warning_badge(&mut out, shaper, t, why, pos2(label_x + label_w + size, y), row_right);
            } else if let Some(text) = p.note {
                let at = pos2(label_x + label_w + size, y);
                let st = Style::base(size, size * 1.4, color(t.meta_block.text));
                let g = one_row(shaper, &card_label(text, ""), &st, (row_right - at.x).max(size * 2.0));
                note = Some(Rect::from_min_size(at, g.size()));
                out.text(at, g, Vec::new(), FragmentId::label());
            }
            y += h;
        }
        ItemKind::Rule if matches!(p.section, Some(crate::view::SectionLook::Divider { .. })) => {
            if let Some(crate::view::SectionLook::Divider { number, name, style }) = p.section {
                let m = divider_metrics(t, style.frame);
                let mid = y + m.row + line_px * 0.5;
                layout_divider(&mut out, shaper, t, number, name, style, x, width, mid, true);
                divider_mid = Some(mid);
                y += m.end;
            }
        }
        ItemKind::Rule if matches!(p.section, Some(crate::view::SectionLook::Hint(_))) => {
            if let Some(crate::view::SectionLook::Hint(label)) = p.section {
                layout_quiet_rule(&mut out, shaper, t, label, x, width, y + line_px * 0.5);
            }
            y += line_px;
        }
        ItemKind::Rule => {
            let mid = y + line_px * 0.5;
            out.prims.push(Prim::Line {
                a: pos2(x, mid),
                b: pos2(x + width, mid),
                stroke: Stroke::new(1.5, color(t.rule)),
            });
            y += line_px;
        }
        ItemKind::FrontMatter => {
            let bx = &t.meta_block;
            let n = lines.len();
            let mut st = Style::base(t.font_size * 0.85, t.font_size * 0.85 * 1.5, color(bx.text));
            let header = if p.expanded {
                "Front matter (click to collapse)".to_string()
            } else {
                format!(
                    "Front matter · {n} line{} (click to expand)",
                    if n == 1 { "" } else { "s" }
                )
            };
            let hg = shaper.shape(
                &StyledText::single(header, st.text_style()),
                wrapped(width - 2.0 * bx.padding),
            );
            let mut inner = hg.size().y;
            let mut body = None;
            if p.expanded {
                st.fam = FontRole::Mono;
                st.size = t.code_block_size() * 0.95;
                st.line_height = st.size * 1.45;
                let mut body_job = StyledText::single(lines_text(text, &lines), st.text_style());
                body_job.source_map = Some(Arc::new(lines_map(&lines, origin)));
                if let Some(c) = p.focus.and_then(|f| f.compose.as_ref()) {
                    crate::compose::apply(&mut body_job, c);
                }
                let g = shaper.shape(&body_job, wrapped(width - 2.0 * bx.padding));
                inner += 4.0 + g.size().y;
                body = Some(g);
            }
            let rect = Rect::from_min_size(pos2(x, y), vec2(width, inner + 2.0 * bx.padding));
            push_box(&mut out, rect, bx);
            toggle = Some(Rect::from_min_size(
                pos2(x, y),
                vec2(width, hg.size().y + 2.0 * bx.padding),
            ));
            let hh = hg.size().y;
            out.text(
                pos2(x + bx.padding, y + bx.padding),
                hg,
                Vec::new(),
                FragmentId::label(),
            );
            if let Some(g) = body {
                let frag = FragmentId::new(FragmentKind::CodeChunk(0));
                out.text(pos2(x + bx.padding, y + bx.padding + hh + 4.0), g, Vec::new(), frag);
            }
            y = rect.max.y;
        }
        ItemKind::Toc => {
            let st = Style::base(t.font_size, line_px, color(t.link));
            let min_level = model.outline_min_level();
            if model.outline.is_empty() {
                let mut e = st.clone();
                e.color = color(t.meta_text);
                let g = shaper.shape(
                    &StyledText::single("Table of contents (no headings)", e.text_style()),
                    wrapped(width),
                );
                let h = g.size().y;
                out.text(pos2(x, y), g, Vec::new(), FragmentId::label());
                y += h;
            }
            // chunked: off-screen chunks of a long TOC are culled when painting
            let entries = match &item.segment {
                Some(BlockSegment::Toc { start, end, .. }) => {
                    &model.outline[(*start as usize).min(model.outline.len())..(*end as usize).min(model.outline.len())]
                }
                _ => &model.outline[..],
            };
            // (a heading it leaves out only in Practice: a table of contents with none left says nothing else)
            let kept: Vec<crate::model::OutlineEntry>;
            let entries = match p.toc_hidden {
                Some(hidden) => {
                    let first = match &item.segment {
                        Some(BlockSegment::Toc { start, .. }) => *start as usize,
                        _ => 0,
                    };
                    let shown = |(k, _): &(usize, &crate::model::OutlineEntry)| {
                        !hidden.get(first + k).copied().unwrap_or(false)
                    };
                    kept = entries
                        .iter()
                        .enumerate()
                        .filter(shown)
                        .map(|(_, o)| o.clone())
                        .collect();
                    &kept[..]
                }
                None => entries,
            };
            for (ci, chunk) in entries.chunks(CHUNK_LINES).enumerate() {
                let mut job = StyledText::default();
                let mut links = Vec::new();
                for (i, o) in chunk.iter().enumerate() {
                    if i > 0 {
                        job.append("\n", 0.0, st.text_style());
                    }
                    let start = job.text.len();
                    let indent = (o.level - min_level) as f32 * t.list_indent * 0.75;
                    job.append(if o.text.is_empty() { " " } else { &o.text }, indent, st.text_style());
                    links.push((start..job.text.len(), Mark::Link(format!("#{}", o.anchor))));
                }
                // TOC entries are generated: one synthetic piece snapping to the `[toc]` start
                let mut map = SourceMap::default();
                map.push(0..job.text.len() as u32, 0..0, PieceKind::Synthetic);
                job.source_map = Some(Arc::new(map));
                let g = shaper.shape(&job, wrapped(width));
                let h = g.size().y;
                out.text(
                    pos2(x, y),
                    g,
                    links,
                    FragmentId::new(FragmentKind::CodeChunk(ci as u32)),
                );
                y += h;
            }
        }
        ItemKind::Empty => {
            // an empty list item / footnote: the caret sits at the end of its syntax
            // (after the marker's spacing, ADR 0006 §2.2 explicit anchors)
            let rel = item.len as u32;
            empty_anchor = Some((Rect::from_min_size(pos2(x, y), vec2(0.0, line_px)), rel));
            y += line_px;
        }
        ItemKind::Hidden | ItemKind::Page(_) => {}
    }
    // a quiet word under a paragraph; a rule's stands on its own row
    if let (crate::view::SectionLook::Hint(text), ItemKind::Paragraph) =
        (p.section.unwrap_or(crate::view::SectionLook::End), &item.kind)
    {
        let size = t.font_size * 0.8;
        let st = Style::base(size, size * 1.4, color(t.alert[3]));
        let g = one_row(shaper, &format!("⚠ {text}"), &st, width);
        out.text(pos2(x, y), g, Vec::new(), FragmentId::label());
        y += size * 1.4;
    }
    let content_bottom = y;

    // ---- markers aligned with the first line
    // epaint (since 0.37) centres the glyphs in a taller line box, like CSS half-leading:
    // measure that offset on the body style and centre markers on the text, not on the row
    let lead = if markers.is_empty() || !first_is_text {
        0.0
    } else {
        let st = Style::base(t.font_size, line_px, color(t.list_marker));
        let g = shaper.shape(&StyledText::single("x", st.text_style()), None);
        g.half_leading()
    };
    let mut tasks = Vec::new();
    for (mx, mw, m) in markers {
        let cy = content_top + lead + (t.font_size * 0.62).min(first_line_h * 0.5);
        match m {
            MarkerKind::List(Marker::Bullet { depth }, _) => {
                let center = pos2(mx + mw * 0.45, cy);
                let c = color(t.list_marker);
                let styled = (!t.list_styles.bullets.is_empty()).then(|| {
                    let b = &t.list_styles.bullets;
                    b[(depth as usize).min(b.len() - 1)].as_str()
                });
                let shape = match styled {
                    Some("disc") => 0,
                    Some("circle") => 1,
                    Some("square") => 2,
                    Some("none") => 3,
                    _ => depth % 3,
                };
                match shape {
                    3 => {}
                    0 => deco.push(Prim::Circle {
                        center,
                        radius: 2.6,
                        fill: c,
                        stroke: Stroke::NONE,
                    }),
                    1 => deco.push(Prim::Circle {
                        center,
                        radius: 2.6,
                        fill: Color32::TRANSPARENT,
                        stroke: Stroke::new(1.0, c),
                    }),
                    _ => deco.push(Prim::Rect {
                        rect: Rect::from_center_size(center, vec2(4.6, 4.6)),
                        fill: c,
                        stroke: Stroke::NONE,
                        radius: 0.0,
                    }),
                }
            }
            MarkerKind::List(Marker::Task { checked }, li) => {
                let s = (t.font_size * 0.85).round();
                let rect = Rect::from_center_size(
                    pos2(mx + (mw * 0.45).min(mw - s * 0.5 - 5.0).max(s * 0.5), cy),
                    vec2(s, s),
                );
                tasks.push((rect, li));
                if let Some(n) = p.native.filter(|n| n.role == Some(crate::native::NativeRole::Answer)) {
                    // in Practice what the file says stays unsaid, and the mark is the reader's
                    let (checked, verdict) = match n.practice {
                        Some(crate::native::PracticeItem::Answer { selected, correct }) => (selected, correct),
                        Some(_) => (false, None),
                        None => (checked, None),
                    };
                    // a tint is the file's mark in the native view; in Practice a row stays a list line
                    answer_mark(
                        &mut deco,
                        n.view,
                        t,
                        rect,
                        checked,
                        n.practice.is_none(),
                        (x - mw, content_bottom, gap),
                        p.width - card_right,
                    );
                    if n.practice.is_some() {
                        let right = p.width - card_right;
                        practice_answer = Some(Rect::from_min_max(
                            pos2(x - mw, content_top),
                            pos2(right, content_bottom),
                        ));
                    }
                    if let Some(correct) = verdict {
                        verdict_mark(&mut deco, &out.prims, t, correct, checked, cy, p.width - card_right);
                    }
                    continue;
                }
                deco.push(Prim::Checkbox {
                    rect,
                    checked,
                    border: color(t.checkbox_border),
                    fill: color(t.checkbox_checked),
                });
            }
            MarkerKind::List(Marker::Number(n), _) => {
                let n = match t.list_styles.numbers.first().map(String::as_str) {
                    Some("none") => String::new(),
                    Some(style) => {
                        let digits = n.trim_end_matches(['.', ')']);
                        let suffix = &n[digits.len()..];
                        match digits.parse::<u64>().ok().and_then(|v| format_number(v, style)) {
                            Some(f) => format!("{f}{suffix}"),
                            None => n,
                        }
                    }
                    None => n,
                };
                let st = Style::base(t.font_size, line_px, color(t.list_marker));
                let g = shaper.shape(&StyledText::single(n, st.text_style()), None);
                let w = g.size().x;
                let h = g.size().y;
                let _ = h;
                // same font and line height as the text: share its row top
                deco.push(Prim::Text {
                    pos: pos2(mx + mw - (t.font_size * 0.45).max(6.0) - w, content_top),
                    frag: FragmentId::label(),
                    text: g,
                });
            }
            MarkerKind::Footnote(label) => {
                let st = Style::base(t.font_size * 0.8, t.font_size, color(t.link));
                let g = shaper.shape(&StyledText::single(format!("[^{label}]"), st.text_style()), None);
                let h = g.size().y;
                deco.push(Prim::Text {
                    pos: pos2(mx, cy - h * 0.5),
                    frag: FragmentId::label(),
                    text: g,
                });
            }
        }
    }
    // ---- quote backgrounds (`blockquote` background), continuous like the bars
    for (bx, first) in quote_bgs {
        let top = if first { gap } else { 0.0 };
        deco.insert(
            0,
            Prim::Rect {
                rect: Rect::from_min_max(pos2(bx, top), pos2(p.width, content_bottom)),
                fill: color(t.quote_bg),
                stroke: Stroke::NONE,
                radius: 0.0,
            },
        );
    }
    // ---- quote bars: continuous with the previous item of the same quote
    for (bx, c, first) in quote_bars {
        let top = if first { gap } else { 0.0 };
        deco.push(Prim::Rect {
            rect: Rect::from_min_max(pos2(bx, top), pos2(bx + t.quote_bar_width, content_bottom)),
            fill: c,
            stroke: Stroke::NONE,
            radius: 0.0,
        });
    }

    // ---- the editor-only empty paragraph after the item (caret in it)
    let mut height = content_bottom;
    let mut virtual_caret = None;
    if p.focus.is_some_and(|f| f.virtual_after) {
        height += t.block_spacing;
        let mut vx = x;
        // after a closer it stands outside that card
        if item.kind == (ItemKind::ContainerMarker { close: true })
            && let Some(&(left, _)) = cards.last()
        {
            vx = left;
        }
        let mut left = p.focus.map_or(0, |f| f.virtual_exit);
        for &(xb, n) in level_x.iter().rev() {
            if left < n {
                break;
            }
            left -= n;
            vx = xb;
        }
        virtual_caret = Some(Rect::from_min_size(pos2(vx, height), vec2(0.0, line_px)));
        height += line_px;
    }

    // ---- cards: side edges over the item's whole height, the virtual paragraph included, so
    // they are continuous from item to item; top and bottom edges at the markers
    let stroke = Stroke::new(1.0, color(t.rule));
    let mut card_top = None;
    let mut bands = Vec::new();
    for (i, &(left, right)) in cards.iter().enumerate() {
        let (l, r) = (left, p.width - right);
        // a marker is its own card's top or bottom edge, the innermost around it
        let own = i + 1 == cards.len();
        let opens = own && item.kind == (ItemKind::ContainerMarker { close: false });
        let closes = own && item.kind == (ItemKind::ContainerMarker { close: true });
        let top = if opens { gap } else { 0.0 };
        // a virtual paragraph after a closer is outside that card
        let bottom = if closes { content_bottom } else { height };
        let plaque = matches!(
            p.section,
            Some(crate::view::SectionLook::Plaque(_) | crate::view::SectionLook::End)
        );
        // a plaque is no card to act on: it has no buttons but its own
        if opens && !plaque {
            card_top = Some((pos2(l, top), pos2(r, top)));
        }
        // a picture or a plaque draws its own edges
        if own && (p.site.is_some() || plaque) {
            continue;
        }
        if own && let Some(n) = p.native {
            native_chrome(
                &mut deco,
                &mut bands,
                n.view,
                t,
                Rect::from_min_max(pos2(l, top), pos2(r, bottom)),
                opens,
                closes,
            );
            continue;
        }
        for ex in [l, r] {
            deco.push(Prim::Line {
                a: pos2(ex, top),
                b: pos2(ex, bottom),
                stroke,
            });
        }
        if opens {
            deco.push(Prim::Line {
                a: pos2(l, top),
                b: pos2(r, top),
                stroke,
            });
        }
        if closes {
            deco.push(Prim::Line {
                a: pos2(l, bottom),
                b: pos2(r, bottom),
                stroke,
            });
        }
    }

    // decorations first (painted below text); shift link prim indices accordingly
    let shift = deco.len();
    let mut prims = deco;
    prims.extend(out.prims);
    let comments = out.comments;
    let links = out
        .links
        .into_iter()
        .map(|mut l| {
            l.prim += shift;
            l
        })
        .collect();
    BlockLayout {
        height,
        gap,
        prims,
        links,
        toggle,
        tasks,
        empty_anchor,
        virtual_caret,
        comments,
        diagram_controls,
        card_top,
        bands,
        divider_mid,
        warning,
        note,
        plaque: plaque_rect,
        practice_row,
        practice_answer,
    }
}

/// Room for the card's button at its right end.
const BADGE_RIGHT_ROOM: f32 = 34.0;

/// `⚠` and the first reason on a card's first row, cut to the room there: the symbol always shows.
/// It does not wrap: a card's first row has one height. Returns where it is.
fn warning_badge(
    out: &mut Out,
    shaper: &mut dyn TextShaper,
    t: &Theme,
    (first, count): (&String, usize),
    at: Pos2,
    right: f32,
) -> Option<Rect> {
    let size = t.font_size * 0.85;
    let room = (right - at.x).max(size * 2.0);
    let st = Style::base(size, size * 1.4, color(t.alert[3]));
    let mut text = format!("⚠ {}", card_label(first, ""));
    if count > 1 {
        text.push_str(&format!(" (+{})", count - 1));
    }
    let g = one_row(shaper, &text, &st, room);
    let rect = Rect::from_min_size(at, g.size());
    out.text(at, g, Vec::new(), FragmentId::label());
    Some(rect)
}

/// The height of a plaque's one row, for estimates.
pub(crate) fn plaque_row_height(t: &Theme) -> f32 {
    t.font_size * 0.85 * 1.4 + 2.0 * PLAQUE_PAD
}

const PLAQUE_PAD: f32 = 4.0;

/// A section's metadata as a compact plaque from `left` to `right`, `key: value` as written. Returns
/// where it is, and where its warning is if it has one. Everything is in points from the theme.
fn layout_plaque(
    out: &mut Out,
    shaper: &mut dyn TextShaper,
    t: &Theme,
    plaque: &crate::view::Plaque,
    left: f32,
    right: f32,
    y: f32,
) -> (Rect, Option<Rect>) {
    let size = t.font_size * 0.85;
    let st = Style::base(size, size * 1.4, color(t.meta_block.text));
    let x = left + 2.0 * PLAQUE_PAD;
    let room = (right - x - CARD_BUTTONS_ROOM).max(size * 4.0);
    let said: Vec<String> = plaque
        .pairs
        .iter()
        .map(|p| format!("{}: {}", p.key, card_label(&p.value, "")))
        .collect();
    let text = if said.is_empty() {
        "No section metadata".to_string()
    } else {
        said.join("   ")
    };
    let g = shaper.shape(&StyledText::single(text, st.text_style()), wrapped(room));
    let row = g.size().y.max(size * 1.4);
    let at = pos2(x, y + PLAQUE_PAD);
    let mut bottom = at.y + row;
    let fill = Prim::Rect {
        // its size is known below
        rect: Rect::NOTHING,
        fill: color(t.meta_block.background),
        stroke: Stroke::new(1.0, color(t.rule)),
        radius: t.meta_block.radius,
    };
    let fill_at = out.prims.len();
    out.prims.push(fill);
    out.text(at, g, Vec::new(), FragmentId::label());
    let why = plaque.warnings.first().map(|first| (first, plaque.warnings.len()));
    let warning = why.and_then(|why| {
        let w = warning_badge(out, shaper, t, why, pos2(x, bottom), right - PLAQUE_PAD);
        bottom += size * 1.4;
        w
    });
    let rect = Rect::from_min_max(pos2(left, y), pos2(right, bottom + PLAQUE_PAD));
    if let Prim::Rect { rect: r, .. } = &mut out.prims[fill_at] {
        *r = rect;
    }
    (rect, warning)
}

/// A rule nearly a boundary says so, quietly, then the line to the right edge, on the line's own row.
fn layout_quiet_rule(out: &mut Out, shaper: &mut dyn TextShaper, t: &Theme, label: &str, x: f32, width: f32, mid: f32) {
    let size = t.font_size * 0.8;
    let st = Style::base(size, size * 1.4, color(t.meta_block.text));
    let g = one_row(shaper, &card_label(label, ""), &st, width * 0.7);
    let (w, h) = (g.size().x, g.size().y);
    out.text(pos2(x, mid - h * 0.5), g, Vec::new(), FragmentId::label());
    out.prims.push(Prim::Line {
        a: pos2(x + w + size * 0.6, mid),
        b: pos2(x + width, mid),
        stroke: Stroke::new(1.0, color(t.rule)),
    });
}

/// Where the parts of a boundary stand, from where its gap ends (ADR 0026).
#[derive(Clone, Copy, Debug)]
pub(crate) struct DividerMetrics {
    /// With a frame: where the frame above ends.
    pub tail: f32,
    /// With a frame: where the frame below starts.
    pub opens: f32,
    /// The top of the row of its number and name.
    pub row: f32,
    /// Its end.
    pub end: f32,
}

/// How far a section's frame stands out from what it holds.
pub(crate) fn section_frame_padding(t: &Theme) -> f32 {
    (t.font_size * 1.4).round()
}

/// The row is there whatever it says, as a boundary's controls stand on it.
pub(crate) fn divider_metrics(t: &Theme, frame: bool) -> DividerMetrics {
    let line = t.line_px();
    let row_h = line;
    if frame {
        let pad = section_frame_padding(t);
        let opens = pad + line * 1.4;
        let row = opens + pad * 0.8;
        DividerMetrics {
            tail: pad,
            opens,
            row,
            end: row + row_h,
        }
    } else {
        let row = line * 1.9;
        DividerMetrics {
            tail: 0.0,
            opens: 0.0,
            row,
            end: row + row_h + line * 0.5,
        }
    }
}

/// What a boundary is drawn in: stronger than a rule, whatever the theme.
pub(crate) fn section_color(style: &crate::view::SectionStyle, t: &Theme) -> Color32 {
    match style.accent.as_deref() {
        Some(a) if !a.eq_ignore_ascii_case(crate::native::NO_ACCENT) => crate::native::accent_color(Some(a), t),
        _ => color(t.text).lerp_to_gamma(color(t.page_bg), if t.dark { 0.35 } else { 0.45 }),
    }
}

/// A section's boundary: a badge with its number at the start, its name if it has one to say, and with
/// no frame the line to the right edge.
#[allow(clippy::too_many_arguments)]
fn layout_divider(
    out: &mut Out,
    shaper: &mut dyn TextShaper,
    t: &Theme,
    number: Option<usize>,
    name: Option<&str>,
    style: &crate::view::SectionStyle,
    x: f32,
    width: f32,
    mid: f32,
    line: bool,
) {
    let strong = section_color(style, t);
    let size = (t.font_size * 0.8).round();
    let mut at = x;
    if let Some(n) = number {
        let st = Style::base(size, size * 1.3, color(t.page_bg));
        let g = one_row(shaper, &n.to_string(), &st, width * 0.2);
        let (w, h) = (g.size().x, g.size().y);
        let side = (h + 4.0).max(w + size);
        let rect = Rect::from_min_max(pos2(at, mid - (h + 4.0) * 0.5), pos2(at + side, mid + (h + 4.0) * 0.5));
        out.prims.push(Prim::Rect {
            rect,
            fill: strong,
            stroke: Stroke::NONE,
            radius: (h + 4.0) * 0.5,
        });
        out.text(
            pos2(at + (side - w) * 0.5, mid - h * 0.5),
            g,
            Vec::new(),
            FragmentId::label(),
        );
        at += side + size * 0.6;
    }
    if let Some(name) = name {
        let st = Style::base(size, size * 1.4, strong);
        let g = one_row(shaper, &card_label(name, ""), &st, (width - (at - x)) * 0.7);
        let (w, h) = (g.size().x, g.size().y);
        out.text(pos2(at, mid - h * 0.5), g, Vec::new(), FragmentId::label());
        at += w + size * 0.6;
    }
    if line && !style.frame {
        out.prims.push(Prim::Line {
            a: pos2(at, mid),
            b: pos2(x + width, mid),
            stroke: Stroke::new(2.0, strong),
        });
    }
}

/// The room the first section's number takes above its first item, where a boundary would stand: from
/// where the frame above would end to the end of the row (ADR 0026). No byte stands for it.
pub(crate) fn section_lead_height(t: &Theme, frame: bool) -> f32 {
    let m = divider_metrics(t, frame);
    m.end - m.tail
}

/// Where the first section's frame starts in its lead, from the lead's top.
pub(crate) fn section_lead_frame_top(t: &Theme) -> f32 {
    let m = divider_metrics(t, true);
    m.opens - m.tail
}

/// The first section's number and name, as a boundary's row shows them but with no line, as nothing is
/// divided from anything there: in the room above the item's top, which starts at `top` (negative).
pub(crate) fn section_lead_prims(
    shaper: &mut dyn TextShaper,
    t: &Theme,
    number: Option<usize>,
    name: Option<&str>,
    style: &crate::view::SectionStyle,
    width: f32,
    top: f32,
) -> Vec<Prim> {
    let m = divider_metrics(t, style.frame);
    let mid = top + (m.row - m.tail) + t.line_px() * 0.5;
    let mut out = Out {
        prims: Vec::new(),
        links: Vec::new(),
        comments: Vec::new(),
        underline: None,
        col: (0.0, width),
    };
    layout_divider(&mut out, shaper, t, number, name, style, 0.0, width, mid, false);
    out.prims
}

/// A native view's own edges around one item of its block (`r`: the item's part of the block).
/// Its ground and bar are bands, below everything in any item.
fn native_chrome(
    deco: &mut Vec<Prim>,
    bands: &mut Vec<Band>,
    v: &crate::native::NativeView,
    t: &Theme,
    r: Rect,
    opens: bool,
    closes: bool,
) {
    use crate::native::{NativeKind, edge_color, ground};
    let accent = edge_color(v, t);
    if v.kind == NativeKind::Media {
        return;
    }
    let mut band = |rect, fill| {
        bands.push(Band {
            rect,
            fill,
            opens,
            closes: false,
            stroke: Stroke::NONE,
            radius: 0.0,
        })
    };
    if v.fill && v.kind == NativeKind::Callout {
        band(r, ground(v, t));
    }
    if !v.fill || v.kind == NativeKind::Callout {
        let thin = !v.fill || v.neutral();
        let side = if thin { 2.0 } else { 3.0 };
        band(Rect::from_min_max(r.min, pos2(r.min.x + side, r.max.y)), accent);
    }
    if !v.fill {
        return;
    }
    let edge = match v.kind {
        NativeKind::Card => Some(color(t.rule)),
        NativeKind::Choices => Some(accent),
        NativeKind::Callout | NativeKind::Media => None,
    };
    let Some(edge) = edge else { return };
    let stroke = Stroke::new(1.0, edge);
    for x in [r.min.x, r.max.x] {
        deco.push(Prim::Line {
            a: pos2(x, r.min.y),
            b: pos2(x, r.max.y),
            stroke,
        });
    }
    if opens {
        // a card's accent is its top edge
        let heavy = v.kind == NativeKind::Card && !v.neutral();
        let top = Stroke::new(if heavy { 2.0 } else { 1.0 }, accent);
        deco.push(Prim::Line {
            a: r.left_top(),
            b: r.right_top(),
            stroke: top,
        });
    }
    if closes {
        deco.push(Prim::Line {
            a: r.left_bottom(),
            b: r.right_bottom(),
            stroke,
        });
    }
}

/// What a checked answer says, right after its text: a tick on a right answer and a cross on a wrong one
/// chosen, so that colour is not all there is. A wrong answer not chosen says nothing.
fn verdict_mark(deco: &mut Vec<Prim>, text: &[Prim], t: &Theme, correct: bool, chosen: bool, cy: f32, right: f32) {
    use crate::native::accent_color;
    if !correct && !chosen {
        return;
    }
    let s = t.font_size * 0.26;
    // the end of the text's last row, or of the line where it has none
    let end = text.iter().rev().find_map(|p| match p {
        Prim::Text { pos, text, .. } => {
            let line = text.lines().pop()?;
            Some(pos2(
                pos.x + line.origin.x + line.size.x,
                pos.y + line.origin.y + line.size.y * 0.5,
            ))
        }
        _ => None,
    });
    let (x, y) = end.map_or((right, cy), |e| (e.x, e.y));
    let c = pos2((x + t.font_size * 0.7).min(right - s), y);
    let stroke = Stroke::new(1.5, accent_color(Some(if correct { "green" } else { "red" }), t));
    let line = |a: Pos2, b: Pos2| Prim::Line { a, b, stroke };
    if correct {
        deco.push(line(c + vec2(-s, 0.0), c + vec2(-s * 0.25, s * 0.8)));
        deco.push(line(c + vec2(-s * 0.25, s * 0.8), c + vec2(s, -s * 0.8)));
    } else {
        deco.push(line(c + vec2(-s * 0.8, -s * 0.8), c + vec2(s * 0.8, s * 0.8)));
        deco.push(line(c + vec2(-s * 0.8, s * 0.8), c + vec2(s * 0.8, -s * 0.8)));
    }
}

/// An answer's mark, a radio button or a check box in the view's accent, and if `tinted` a tint on the
/// row of one that is marked. `row`: the row's left edge, its bottom and its top; `right`: its right edge.
#[allow(clippy::too_many_arguments)]
fn answer_mark(
    deco: &mut Vec<Prim>,
    v: &crate::native::NativeView,
    t: &Theme,
    rect: Rect,
    checked: bool,
    tinted: bool,
    row: (f32, f32, f32),
    right: f32,
) {
    use crate::native::{accent_color, ground};
    let accent = accent_color(v.accent.as_deref(), t);
    if checked && tinted && v.fill {
        let (left, bottom, top) = row;
        deco.insert(
            0,
            Prim::Rect {
                rect: Rect::from_min_max(pos2(left.max(0.0), top), pos2(right, bottom)),
                fill: ground(v, t),
                stroke: Stroke::NONE,
                radius: 3.0,
            },
        );
    }
    if v.single_answer {
        deco.push(Prim::Circle {
            center: rect.center(),
            radius: rect.width() * 0.5,
            fill: Color32::TRANSPARENT,
            stroke: Stroke::new(1.5, accent),
        });
        if checked {
            deco.push(Prim::Circle {
                center: rect.center(),
                radius: rect.width() * 0.25,
                fill: accent,
                stroke: Stroke::NONE,
            });
        }
    } else {
        deco.push(Prim::Checkbox {
            rect,
            checked,
            border: accent,
            fill: accent,
        });
    }
}

enum MarkerKind {
    /// A list item's marker and the item's ordinal among the leaf's list items.
    List(Marker, u16),
    Footnote(String),
}

/// Label metrics of the body font (the faces registered for [`FontRole::Body`] / `Bold`)
/// through `shaper`, for diagram layout on the worker (ADR 0009 §4): per-character advances of
/// printable ASCII, regular and bold, in em.
pub fn label_metrics(shaper: &mut dyn TextShaper) -> markise_blocks::diagram::TableMeasure {
    const S: f32 = 100.0;
    let style = |bold: bool| {
        let mut st = Style::base(S, S * 1.2, Color32::BLACK);
        if bold {
            st.fam = FontRole::Bold;
        }
        st.text_style()
    };
    let (reg, bold) = (style(false), style(true));
    let line = shaper.shape(&StyledText::single("Xg", reg.clone()), None).size().y / S;
    let mut width = |s: &str, b: bool| {
        shaper
            .shape(&StyledText::single(s, if b { bold.clone() } else { reg.clone() }), None)
            .size()
            .x
    };
    let mut space = [0.0f32; 2];
    for (k, b) in [false, true].into_iter().enumerate() {
        // a lone space may be trimmed by the shaper: measure it between two glyphs
        space[k] = ((width("x x", b) - width("xx", b)) / S).max(0.1);
    }
    let mut cache: std::collections::HashMap<(char, bool), f32> = std::collections::HashMap::new();
    for b in [false, true] {
        for c in (33u8..127).map(char::from) {
            let w = width(c.encode_utf8(&mut [0; 4]), b) / S;
            cache.insert((c, b), w);
        }
    }
    markise_blocks::diagram::TableMeasure::from_fn(
        |c, b| {
            if c == ' ' {
                space[b as usize]
            } else {
                cache.get(&(c, b)).copied().unwrap_or(0.6)
            }
        },
        line,
    )
}

/// Flattens a cubic Bézier into `out` (excluding the start point).
fn flatten_cubic(out: &mut Vec<Pos2>, p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2) {
    let len = p0.distance(p1) + p1.distance(p2) + p2.distance(p3);
    let n = ((len / 6.0).ceil() as usize).clamp(2, 128);
    for k in 1..=n {
        let t = k as f32 / n as f32;
        let u = 1.0 - t;
        let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        out.push(pos2(
            a * p0.x + b * p1.x + c * p2.x + d * p3.x,
            a * p0.y + b * p1.y + c * p2.y + d * p3.y,
        ));
    }
}

/// Paints a diagram [`Scene`](markise_blocks::diagram::Scene) at `(x, y)`, scaled down to
/// `width` if wider and centered; colors from the theme's color scheme, labels shaped with the
/// layout's text stack (and shrunk if the font is wider than the metrics the scene was laid out
/// with, so they stay inside their shapes). Returns the bottom.
fn diagram_scene(
    out: &mut Out,
    shaper: &mut dyn TextShaper,
    t: &Theme,
    scene: &markise_blocks::diagram::Scene,
    x: f32,
    y: f32,
    width: f32,
) -> f32 {
    let s = if scene.width > width && scene.width > 0.0 {
        width / scene.width
    } else {
        1.0
    };
    let x0 = x + ((width - scene.width * s) / 2.0).max(0.0);
    scene_prims(out, shaper, t, scene, x0, y, s);
    y + scene.height * s
}

/// Height of the row reserved under a rendered diagram for its hover controls.
pub fn diagram_controls_height(t: &Theme) -> f32 {
    (t.font_size * 1.35).round().max(18.0) + 8.0
}

/// A diagram's primitives at `scale` with the scene's origin at (0, 0): labels are shaped at the
/// scaled size and shapes are flattened for it, so the picture is sharp at any scale (the
/// full-window view, issue #174).
pub fn diagram_scene_layout(
    shaper: &mut dyn TextShaper,
    t: &Theme,
    scene: &markise_blocks::diagram::Scene,
    scale: f32,
) -> BlockLayout {
    let mut out = Out {
        prims: Vec::new(),
        links: Vec::new(),
        comments: Vec::new(),
        underline: None,
        col: (0.0, scene.width * scale),
    };
    scene_prims(&mut out, shaper, t, scene, 0.0, 0.0, scale);
    BlockLayout {
        height: scene.height * scale,
        prims: out.prims,
        ..Default::default()
    }
}

/// Appends the scene's primitives with its origin at `(x0, y)`, scaled by `s`.
fn scene_prims(
    out: &mut Out,
    shaper: &mut dyn TextShaper,
    t: &Theme,
    scene: &markise_blocks::diagram::Scene,
    x0: f32,
    y: f32,
    s: f32,
) {
    use markise_blocks::diagram::{Anchor, DiagramPalette, Item as DItem, Paint, Seg};
    let pal = DiagramPalette::from_theme(t);
    let col = |p: Paint| color(pal.resolve(p));
    let pt = |p: [f32; 2]| pos2(x0 + p[0] * s, y + p[1] * s);
    let stroke_of = |st: Option<markise_blocks::diagram::Stroke>| match st {
        Some(st) => (
            Stroke::new((st.width * s).max(0.6), col(st.paint)),
            st.dash.map(|[d, g]| [d * s, g * s]),
        ),
        None => (Stroke::NONE, None),
    };
    for it in &scene.items {
        match it {
            DItem::Rect {
                rect,
                radius,
                fill,
                stroke,
            } => {
                let (st, dash) = stroke_of(*stroke);
                let r = Rect::from_min_size(pt([rect[0], rect[1]]), vec2(rect[2] * s, rect[3] * s));
                if dash.is_some() {
                    let pts = vec![r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()];
                    out.prims.push(Prim::Path {
                        points: pts,
                        closed: true,
                        fill: fill.map_or(Color32::TRANSPARENT, col),
                        stroke: st,
                        dash,
                    });
                } else {
                    out.prims.push(Prim::Rect {
                        rect: r,
                        fill: fill.map_or(Color32::TRANSPARENT, col),
                        stroke: st,
                        radius: radius * s,
                    });
                }
            }
            DItem::Ellipse {
                center,
                radii,
                fill,
                stroke,
            } => {
                let (st, dash) = stroke_of(*stroke);
                let c = pt(*center);
                let (rx, ry) = (radii[0] * s, radii[1] * s);
                let n = ((rx.max(ry) * 0.8) as usize).clamp(16, 256);
                let pts = (0..n)
                    .map(|k| {
                        let a = k as f32 / n as f32 * std::f32::consts::TAU;
                        pos2(c.x + rx * a.cos(), c.y + ry * a.sin())
                    })
                    .collect();
                out.prims.push(Prim::Path {
                    points: pts,
                    closed: true,
                    fill: fill.map_or(Color32::TRANSPARENT, col),
                    stroke: st,
                    dash,
                });
            }
            DItem::Path { segs, fill, stroke } => {
                let (st, dash) = stroke_of(*stroke);
                let fill = fill.map_or(Color32::TRANSPARENT, col);
                let mut pts: Vec<Pos2> = Vec::new();
                let mut closed = false;
                let flush = |pts: &mut Vec<Pos2>, closed: bool, out: &mut Out| {
                    if pts.len() >= 2 {
                        out.prims.push(Prim::Path {
                            points: std::mem::take(pts),
                            closed,
                            fill,
                            stroke: st,
                            dash,
                        });
                    } else {
                        pts.clear();
                    }
                };
                for sg in segs {
                    match *sg {
                        Seg::MoveTo(p) => {
                            flush(&mut pts, closed, out);
                            closed = false;
                            pts.push(pt(p));
                        }
                        Seg::LineTo(p) => pts.push(pt(p)),
                        Seg::CubicTo(a, b, c) => {
                            let p0 = pts.last().copied().unwrap_or(pt(a));
                            flatten_cubic(&mut pts, p0, pt(a), pt(b), pt(c));
                        }
                        Seg::Close => closed = true,
                    }
                }
                flush(&mut pts, closed, out);
            }
            DItem::Text {
                pos,
                text,
                size,
                width,
                anchor,
                bold,
                paint,
            } => {
                let size_s = size * s;
                let mut st = Style::base(size_s, (size_s * 1.2).round().max(1.0), col(*paint));
                if *bold {
                    st.fam = FontRole::Bold;
                }
                let mut g = shaper.shape(&StyledText::single(text.as_str(), st.text_style()), None);
                let planned = width * s;
                let w = g.size().x;
                if w > planned * 1.03 && planned > 0.0 {
                    let k = (planned / w).max(0.7);
                    st.size = size_s * k;
                    st.line_height = (st.size * 1.2).round().max(1.0);
                    g = shaper.shape(&StyledText::single(text.as_str(), st.text_style()), None);
                }
                let gs = g.size();
                let p = pt(*pos);
                let gx = match anchor {
                    Anchor::Start => p.x,
                    Anchor::Middle => p.x - gs.x / 2.0,
                    Anchor::End => p.x - gs.x,
                };
                out.text(pos2(gx, p.y - gs.y / 2.0), g, Vec::new(), FragmentId::label());
            }
        }
    }
}

fn push_box(out: &mut Out, rect: Rect, bx: &BoxStyle) {
    out.prims.push(Prim::Rect {
        rect,
        fill: color(bx.background),
        stroke: bx.border.map_or(Stroke::NONE, |b| Stroke::new(1.0, color(b))),
        radius: bx.radius,
    });
}

/// Highlight input of one code item: runs with content offsets and the content offset of the
/// item's first line piece.
#[derive(Clone, Copy)]
struct CodeHl<'a> {
    runs: &'a [TokenRun],
    offset: usize,
}

#[allow(clippy::too_many_arguments)]
fn code_box(
    out: &mut Out,
    shaper: &mut dyn TextShaper,
    t: &Theme,
    bx: &BoxStyle,
    lines: &[Span],
    origin: usize,
    seg: Option<&BlockSegment>,
    text: &str,
    label: &str,
    x: f32,
    y: f32,
    width: f32,
    compose: Option<&crate::compose::ItemCompose>,
) -> f32 {
    code_box_hl(
        out, shaper, t, bx, lines, origin, seg, text, label, x, y, width, None, compose,
    )
}

/// `lines` (absolute) joined with `\n`.
fn lines_text(text: &str, lines: &[Span]) -> String {
    lines.iter().map(|l| l.slice(text)).collect::<Vec<_>>().join("\n")
}

/// The source map of a code box chunk: its lines, and for a block whose one line is empty the
/// space shown in its place as a caret stop at that line (a new empty code block, issue #308).
fn code_chunk_map(chunk: &[Span], origin: usize) -> SourceMap {
    let mut map = lines_map(chunk, origin);
    if map.pieces.is_empty()
        && let Some(l) = chunk.first()
    {
        let at = (l.start - origin) as u32;
        map.push(0..1, at..at, PieceKind::Atom);
    }
    map
}

/// Source map of `lines` joined with `\n`: each line `Visible`, each `\n` an `Atom` over the
/// line break and container prefix between two lines (item-relative to `origin`).
fn lines_map(lines: &[Span], origin: usize) -> SourceMap {
    let mut map = SourceMap::default();
    let mut pos = 0u32;
    for (k, l) in lines.iter().enumerate() {
        let (a, b) = ((l.start - origin) as u32, (l.end - origin) as u32);
        if k > 0 {
            let prev = (lines[k - 1].end - origin) as u32;
            map.push(pos..pos + 1, prev..a.max(prev), PieceKind::Atom);
            pos += 1;
        }
        map.push(pos..pos + (b - a), a..b, PieceKind::Visible);
        pos += b - a;
    }
    map
}

/// Appends `s` (content offsets `at..at + s.len()`) to `job`, split into sections by the runs
/// that intersect it. `next` is the index of the first run that may intersect (runs sorted).
fn append_highlighted(
    job: &mut StyledText,
    s: &str,
    at: usize,
    runs: &[TokenRun],
    next: &mut usize,
    plain: &TextStyle,
    looks: &[TextStyle],
) {
    let end = at + s.len();
    while *next < runs.len() && (runs[*next].end as usize) <= at {
        *next += 1;
    }
    let mut pos = at;
    let mut k = *next;
    while k < runs.len() && (runs[k].start as usize) < end {
        let r = runs[k];
        let (rs, re) = ((r.start as usize).max(pos), (r.end as usize).min(end));
        // runs come from another component: validate before slicing (malformed runs, or runs
        // splitting a character, are drawn plain)
        if re > rs && s.is_char_boundary(rs - at) && s.is_char_boundary(re - at) {
            if rs > pos {
                job.append(&s[pos - at..rs - at], 0.0, plain.clone());
            }
            let look = looks.get(r.kind as usize).unwrap_or(plain);
            job.append(&s[rs - at..re - at], 0.0, look.clone());
            pos = re;
        }
        if (r.end as usize) > end {
            break; // continues into the next piece
        }
        k += 1;
    }
    *next = k;
    if pos < end {
        job.append(&s[pos - at..], 0.0, plain.clone());
    }
}

/// How an item of a folded code block's first line is boxed: open at the bottom unless it is the
/// last of them, open at the top unless it is the block's first (`None`: a whole box).
fn folded_segment(seg: Option<&BlockSegment>, cf: CodeFold) -> Option<BlockSegment> {
    match seg {
        Some(BlockSegment::Lines { first, rtl, .. }) if !(*first && cf.last) => Some(BlockSegment::Lines {
            spans: Box::new([]),
            first: *first,
            last: cf.last,
            text_hash: 0,
            rtl: *rtl,
        }),
        _ => None,
    }
}

/// The first line of a code block: its first piece and the pieces continuing it.
fn first_line(lines: &[Span]) -> &[Span] {
    let n = lines.windows(2).take_while(|w| w[1].start == w[0].end).count();
    &lines[..(n + 1).min(lines.len())]
}

/// Size of the note under a folded code block (points).
fn code_fold_note_size(t: &Theme) -> f32 {
    t.font_size * 0.8
}

/// Height of the note under a folded code block, its gap included.
pub fn code_fold_note_height(t: &Theme) -> f32 {
    4.0 + (code_fold_note_size(t) * 1.4).round()
}

/// The note under a folded code block: how many lines it hides. Returns the y below it.
fn code_fold_note(
    out: &mut Out,
    shaper: &mut dyn TextShaper,
    t: &Theme,
    hidden: usize,
    x: f32,
    y: f32,
    width: f32,
) -> f32 {
    let size = code_fold_note_size(t);
    let st = Style::base(size, (size * 1.4).round(), color(t.meta_text));
    let msg = match hidden {
        1 => "\u{22ef} 1 more line".to_string(),
        n => format!("\u{22ef} {n} more lines"),
    };
    let g = shaper.shape(&StyledText::single(msg, st.text_style()), wrapped(width));
    out.text(pos2(x, y + 4.0), g, Vec::new(), FragmentId::label());
    y + code_fold_note_height(t)
}

#[allow(clippy::too_many_arguments)]
fn code_box_hl(
    out: &mut Out,
    shaper: &mut dyn TextShaper,
    t: &Theme,
    bx: &BoxStyle,
    block_lines: &[Span],
    origin: usize,
    seg: Option<&BlockSegment>,
    text: &str,
    label: &str,
    x: f32,
    y: f32,
    width: f32,
    hl: Option<CodeHl>,
    compose: Option<&crate::compose::ItemCompose>,
) -> f32 {
    let size = t.code_block_size();
    let mut st = Style::base(size, (size * 1.5).round(), color(bx.text));
    st.fam = FontRole::Mono;
    // chunks of CHUNK_LINES source lines: long code blocks are culled per chunk when painting
    let inner_w = width - 2.0 * bx.padding;
    let mut blocks = Vec::new();
    let mut h = 0.0;
    // a segment of a large block draws only its lines; padding/label at the block's ends
    let (lines, first, last): (&[Span], bool, bool) = match seg {
        Some(BlockSegment::Lines { first, last, .. }) => (block_lines, *first, *last),
        _ => (block_lines, true, true),
    };
    let pad_top = if first { bx.padding } else { 0.0 };
    let pad_bottom = if last { bx.padding } else { 0.0 };
    // token formats, indexed by `TokenKind as usize`
    let plain = st.text_style();
    let looks: Vec<TextStyle> = match hl {
        Some(_) => TokenKind::ALL
            .iter()
            .map(|&k| {
                let look = t.token_look(k);
                let mut ts = st.clone();
                if let Some(c) = look.color {
                    ts.color = color(c);
                }
                if look.bold {
                    ts.fam = FontRole::MonoBold;
                }
                ts.italic = look.italic;
                ts.text_style()
            })
            .collect(),
        None => Vec::new(),
    };
    // content offset of each line piece (a piece continued by the next one has no newline)
    let mut at = hl.map_or(0, |h| h.offset);
    let mut next_run = 0;
    let chunks: Vec<&[Span]> = lines.chunks(CHUNK_LINES).collect();
    if chunks.is_empty() {
        let g = shaper.shape(&StyledText::single(" ", plain.clone()), wrapped(inner_w));
        h += g.size().y;
        blocks.push((0.0, g));
    }
    for (ci, chunk) in chunks.iter().enumerate() {
        let mut job = match hl {
            None => {
                let mut s = chunk.iter().map(|l| l.slice(text)).collect::<Vec<_>>().join("\n");
                if s.is_empty() {
                    s.push(' ');
                }
                StyledText::single(s, plain.clone())
            }
            Some(hl) => {
                let mut job = StyledText::default();
                for (k, l) in chunk.iter().enumerate() {
                    if k > 0 {
                        job.append("\n", 0.0, plain.clone());
                    }
                    append_highlighted(&mut job, l.slice(text), at, hl.runs, &mut next_run, &plain, &looks);
                    at += l.len();
                    let following = chunk.get(k + 1).or_else(|| chunks.get(ci + 1).and_then(|c| c.first()));
                    if following.is_none_or(|n| n.start != l.end) {
                        at += 1;
                    }
                }
                if job.text.is_empty() {
                    job.append(" ", 0.0, plain.clone());
                }
                job
            }
        };
        job.source_map = Some(Arc::new(code_chunk_map(chunk, origin)));
        if let Some(c) = compose {
            crate::compose::apply(&mut job, c);
        }
        let g = shaper.shape(&job, wrapped(inner_w));
        let gh = g.size().y;
        blocks.push((h, g));
        h += gh;
    }
    let mut label_g = None;
    if !label.is_empty() && first {
        let ls = Style::base(size * 0.8, size, color(t.meta_text));
        label_g = Some(shaper.shape(&StyledText::single(label, ls.text_style()), None));
    }
    let rect = Rect::from_min_size(pos2(x, y), vec2(width, h + pad_top + pad_bottom));
    if seg.is_some() {
        // square corners so consecutive segments join into one box
        out.prims.push(Prim::Rect {
            rect,
            fill: color(bx.background),
            stroke: Stroke::NONE,
            radius: 0.0,
        });
    } else {
        push_box(out, rect, bx);
    }
    for (ci, (dy, g)) in blocks.into_iter().enumerate() {
        let mut frag = FragmentId::new(FragmentKind::CodeChunk(ci as u32));
        if let Some(first) = chunks.get(ci).and_then(|c| c.first()) {
            frag.block = (first.start - origin) as u32;
        }
        out.text(pos2(x + bx.padding, y + pad_top + dy), g, Vec::new(), frag);
    }
    if let Some(lg) = label_g {
        let w = lg.size().x;
        out.text(
            pos2(rect.max.x - w - 6.0, rect.min.y + 3.0),
            lg,
            Vec::new(),
            FragmentId::label(),
        );
    }
    rect.max.y
}

/// The tallest an image shows in the rendered view, in points, so that the window's zoom scales it.
/// A fixed value, not a share of the window: a layout's height does not depend on the viewport, so
/// neither do the cache, the pages' measured heights or the scroll position. What stays as it is: the
/// file, the full-window view and exports.
pub const IMAGE_MAX_HEIGHT: f32 = 400.0;

/// The size an image of this many pixels shows at: its own at most, within the column and
/// [`IMAGE_MAX_HEIGHT`], its proportions kept.
pub fn image_show_size(w: f32, h: f32, width: f32) -> (f32, f32) {
    let scale = (width / w).min(IMAGE_MAX_HEIGHT / h).min(1.0);
    (w * scale, h * scale)
}

/// [`image_show_size`] for an image whose source asks for a size (CSS pixels, shown as points):
/// within that width, and that height when given, its proportions kept, larger than its own
/// size if asked; then within the column and [`IMAGE_MAX_HEIGHT`] like any image.
pub fn image_show_size_asked(w: f32, h: f32, width: f32, asked: Option<(u32, Option<u32>)>) -> (f32, f32) {
    let Some((aw, ah)) = asked else {
        return image_show_size(w, h, width);
    };
    let mut scale = aw as f32 / w;
    if let Some(ah) = ah {
        scale = scale.min(ah as f32 / h);
    }
    let scale = scale.min(width / w).min(IMAGE_MAX_HEIGHT / h);
    (w * scale, h * scale)
}

#[allow(clippy::too_many_arguments)]
fn layout_image(
    out: &mut Out,
    shaper: &mut dyn TextShaper,
    images: &dyn Images,
    t: &Theme,
    src: &str,
    written: &str,
    alt: &str,
    x: f32,
    y: f32,
    width: f32,
    center: bool,
    source: Range<u32>,
    asked: Option<(u32, Option<u32>)>,
) -> f32 {
    let ph = color(t.image_placeholder);
    match images.state(src) {
        ImageState::Ready { size: [w, h] } => {
            let (w, h) = (w.max(1) as f32, h.max(1) as f32);
            let (sw, sh) = image_show_size_asked(w, h, width, asked);
            let size = vec2(sw, sh);
            let left = if center { x + (width - size.x) * 0.5 } else { x };
            out.prims.push(Prim::Image {
                rect: Rect::from_min_size(pos2(left, y + 4.0), size),
                src: src.to_string(),
                placeholder: ph,
                source: source.clone(),
            });
            size.y + 8.0
        }
        state => {
            let failed = matches!(state, ImageState::Failed(_));
            let label = match &state {
                ImageState::Failed(why) => format!("⚠ {why}: {written}"),
                _ => format!("Loading image… {}", if alt.is_empty() { "" } else { alt }),
            };
            let h = if failed { t.line_px() * 1.8 } else { 120.0 };
            let w = if failed { width } else { width.min(320.0) };
            let left = if center { x + (width - w) * 0.5 } else { x };
            let rect = Rect::from_min_size(pos2(left, y + 4.0), vec2(w, h));
            out.prims.push(Prim::Image {
                rect,
                src: src.to_string(),
                placeholder: ph,
                source,
            });
            let st = Style::base(t.font_size * 0.85, t.font_size * 1.2, color(t.meta_text));
            let g = shaper.shape(&StyledText::single(label, st.text_style()), wrapped(w - 16.0));
            let gs = g.size();
            out.text(rect.center() - gs * 0.5, g, Vec::new(), FragmentId::label());
            h + 8.0
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn layout_table(
    out: &mut Out,
    shaper: &mut dyn TextShaper,
    t: &Theme,
    doc: &dyn FormatDoc,
    model: &DocModel,
    origin: usize,
    seg: Option<&BlockSegment>,
    text_color: Color32,
    x: f32,
    y: f32,
    width: f32,
    images: &dyn Images,
    ppp: f32,
    focus: Option<&ItemFocus>,
    links: &dyn crate::links::LinkTargets,
    review: ReviewView,
) -> f32 {
    let src = doc.text().get(origin..).unwrap_or("");
    let Some(table) = doc.table(origin) else {
        return y;
    };
    let aligns = &table.aligns;
    let ncols = aligns.len().max(1);
    let pad = t.table_cell_padding;
    let line_px = t.line_px();
    let nlines = table.rows.len();
    // rows drawn by this item (line indices; 0 = header, 1 = delimiter row, 2.. = body)
    let (body, first, last) = match seg {
        Some(BlockSegment::Rows {
            start,
            end,
            first,
            last,
            ..
        }) => ((*start as usize).max(2)..(*end as usize).min(nlines), *first, *last),
        _ => (2.min(nlines)..nlines, true, true),
    };
    let sample_end = nlines;
    // `math_w`: per column, the widest a formula of that cell may be rendered (points)
    // `measure`: natural-width pass (formulas measured, not rendered; such rows are not drawn)
    let cell_job = |line: usize, math_w: &[f32], measure: bool| -> Vec<(StyledText, Links)> {
        let mut st = Style::base(t.font_size, line_px, text_color);
        if line == 0 {
            st.fam = FontRole::Bold;
        }
        let spans = doc.table_row_cells(table.rows[line]);
        (0..ncols)
            .map(|ci| {
                let rich = match spans.get(ci) {
                    Some(&span) => doc.inline(
                        InlineSource::Cell {
                            span,
                            cap: crate::model::MAX_CELL_BYTES,
                        },
                        origin,
                    ),
                    None => RichInline::default(),
                };
                let mw = math_w.get(ci).copied().unwrap_or(width);
                let mut b = InlineBuilder::new(t, model, false)
                    .with_math(images, ppp, mw)
                    .with_links(links)
                    .review_view(review)
                    .measuring(measure)
                    .reveal(src, focus);
                b.nodes(&rich, &rich.nodes, &st, true);
                if let Some(&span) = spans.get(ci) {
                    b.trailing_ws(span.end.saturating_sub(origin) as u32, &st);
                    // issue #163: an empty cell is one caret stop at its (empty) span, so it
                    // can be clicked, tabbed into and typed in
                    if b.job.text.is_empty() {
                        let at = span.start.saturating_sub(origin) as u32;
                        b.push_src(" ", &st, &(at..at), false);
                    }
                }
                let (mut job, links) = b.take();
                if job.text.is_empty() {
                    job.append(" ", 0.0, st.text_style());
                }
                (job, links)
            })
            .collect()
    };
    let estimated: Option<&[u32]> = match seg {
        Some(BlockSegment::Rows { data, .. }) => Some(&data.col_chars),
        _ => None,
    };
    // small tables: shape every row for natural widths; segmented: the model's estimate
    let sample: Vec<usize> = if estimated.is_some() {
        Vec::new()
    } else {
        std::iter::once(0)
            .chain(2..sample_end)
            .filter(|&l| l < nlines)
            .collect()
    };
    // natural (unwrapped) text blocks; reused below when a cell needs no wrapping
    let mut natural = vec![0.0f32; ncols];
    type Shaped = (StyledText, Arc<dyn TextBlock>, Links);
    let mut unwrapped: std::collections::HashMap<usize, Vec<Shaped>> = Default::default();
    let drawn: Vec<usize> = (if first { vec![0] } else { vec![] })
        .into_iter()
        .chain(body.clone())
        .filter(|&l| l < nlines)
        .collect();
    let full_w = vec![width; ncols];
    for &l in &sample {
        let mut row = Vec::with_capacity(ncols);
        for (ci, (job, links)) in cell_job(l, &full_w, true).into_iter().enumerate() {
            let g = shaper.shape(&job, None);
            natural[ci] = natural[ci].max(g.size().x + box_reserve(&links) + 2.0 * pad);
            row.push((job, g, links));
        }
        // a row with (measured, bitmap-less) formulas is rebuilt for drawing
        let has_math = row
            .iter()
            .any(|c: &Shaped| c.2.iter().any(|(_, m)| matches!(m, Mark::Math { .. })));
        if drawn.contains(&l) && !has_math {
            unwrapped.insert(l, row);
        }
    }
    if let Some(cc) = estimated {
        let char_w = t.font_size * 0.55;
        for (ci, n) in natural.iter_mut().enumerate() {
            *n = cc.get(ci).copied().unwrap_or(1) as f32 * char_w + 2.0 * pad;
        }
    }
    let avail = width.max(ncols as f32 * 30.0);
    let total: f32 = natural.iter().sum();
    let widths: Vec<f32> = if total <= avail {
        natural.clone()
    } else {
        // water-filling: narrow columns keep their width, wide ones share the rest
        let mut w = vec![0.0f32; ncols];
        let mut fixed = vec![false; ncols];
        let mut remaining = avail;
        loop {
            let open: Vec<usize> = (0..ncols).filter(|&i| !fixed[i]).collect();
            if open.is_empty() {
                break;
            }
            let share = remaining / open.len() as f32;
            let mut changed = false;
            for &i in &open {
                if natural[i] <= share {
                    w[i] = natural[i];
                    fixed[i] = true;
                    remaining -= natural[i];
                    changed = true;
                }
            }
            if !changed {
                for &i in &open {
                    w[i] = share.max(30.0);
                }
                break;
            }
        }
        w
    };
    let table_w: f32 = widths.iter().sum();
    let border = Stroke::new(1.0, color(t.table_border));
    let mut cy = y;
    let mut row_rects = Vec::new();
    // (text position, text, marks, fragment, cell rect)
    type Placed = (Pos2, Arc<dyn TextBlock>, Links, FragmentId, Rect);
    let mut placed: Vec<Placed> = Vec::new();
    // content width of each column: formulas are rendered no wider (review of PR #15)
    let inners: Vec<f32> = widths.iter().map(|w| (w - 2.0 * pad).max(1.0)).collect();
    for &l in &drawn {
        let mut pre = unwrapped.remove(&l);
        // a pre-shaped row whose cells do not fit is rebuilt with formulas sized to the cells
        if pre
            .as_ref()
            .is_some_and(|p| p.iter().enumerate().any(|(ci, c)| c.1.size().x > inners[ci] + 0.5))
        {
            pre = None;
        }
        let jobs = if pre.is_none() {
            Some(cell_job(l, &inners, false))
        } else {
            None
        };
        let mut gs = Vec::with_capacity(ncols);
        let mut rh: f32 = 0.0;
        for ci in 0..ncols {
            let reserve = match (&pre, &jobs) {
                (Some(p), _) => box_reserve(&p[ci].2),
                (None, Some(js)) => box_reserve(&js[ci].1),
                _ => 0.0,
            };
            let inner = (widths[ci] - 2.0 * pad - reserve).max(1.0);
            let (g, links) = match (&pre, &jobs) {
                (Some(p), _) if p[ci].1.size().x <= inner + 0.5 => (p[ci].1.clone(), p[ci].2.clone()),
                (Some(p), _) => (shaper.shape(&p[ci].0, wrapped(inner)), p[ci].2.clone()),
                (None, Some(js)) => (shaper.shape(&js[ci].0, wrapped(inner)), js[ci].1.clone()),
                _ => unreachable!("either pre-shaped or jobs"),
            };
            rh = rh.max(g.size().y);
            gs.push((g, links));
        }
        let rh = rh + 2.0 * pad;
        let mut cx = x;
        for (ci, (g, links)) in gs.into_iter().enumerate() {
            let gw = g.size().x;
            let inner = widths[ci] - 2.0 * pad;
            let dx = match aligns.get(ci).copied().unwrap_or_default() {
                ColumnAlign::Center => (inner - gw) * 0.5,
                ColumnAlign::Right => inner - gw,
                _ => 0.0,
            }
            .max(0.0);
            let mut frag = FragmentId::new(FragmentKind::Cell {
                row: l as u32,
                col: ci as u32,
            });
            frag.block = (table.rows[l].start - origin) as u32;
            let cell = Rect::from_min_size(pos2(cx, cy), vec2(widths[ci], rh));
            placed.push((pos2(cx + pad + dx, cy + pad), g, links, frag, cell));
            cx += widths[ci];
        }
        row_rects.push((l, Rect::from_min_size(pos2(x, cy), vec2(table_w, rh))));
        cy += rh;
    }
    for (l, rect) in &row_rects {
        // body row number (1-based) decides the stripe, so segments continue the pattern
        let fill = if *l == 0 {
            color(t.table_header_bg)
        } else if (l - 1) % 2 == 0 {
            color(t.table_stripe_bg)
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            out.prims.push(Prim::Rect {
                rect: *rect,
                fill,
                stroke: Stroke::NONE,
                radius: 0.0,
            });
        }
        if *l > 0 {
            out.prims.push(Prim::Line {
                a: rect.left_top(),
                b: rect.right_top(),
                stroke: border,
            });
        }
    }
    let mut cx = x;
    for w in &widths[..ncols - 1] {
        cx += w;
        out.prims.push(Prim::Line {
            a: pos2(cx, y),
            b: pos2(cx, cy),
            stroke: border,
        });
    }
    // outer border: sides always, top on the first segment, bottom on the last
    for (a, b) in [(pos2(x, y), pos2(x, cy)), (pos2(x + table_w, y), pos2(x + table_w, cy))] {
        out.prims.push(Prim::Line { a, b, stroke: border });
    }
    if first {
        out.prims.push(Prim::Line {
            a: pos2(x, y),
            b: pos2(x + table_w, y),
            stroke: border,
        });
    }
    if last {
        out.prims.push(Prim::Line {
            a: pos2(x, cy),
            b: pos2(x + table_w, cy),
            stroke: border,
        });
    }
    for (pos, g, links, frag, cell) in placed {
        let n = out.prims.len();
        out.text(pos, g, links, frag);
        // formulas never paint outside their cell
        for p in &mut out.prims[n..] {
            if let Prim::Math { clip, .. } = p {
                *clip = Some(cell);
            }
        }
    }
    cy
}

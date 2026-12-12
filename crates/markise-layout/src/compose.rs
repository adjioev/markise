//! IME composition display (ADR 0005 §4.4, ADR 0006 §6.3): the replaced selection is hidden in
//! place and the preedit is shown at the composition anchor, as an underlined run.
//!
//! The display is applied to the backend-neutral shaping input ([`StyledText`] and its
//! [`SourceMap`]) before it is shaped, so it is the same on every [`crate::TextShaper`]
//! (epaint and parley). The document is not changed: positions outside the preedit keep their
//! source mapping, and the preedit is a `Synthetic` piece that snaps to the anchor.

use std::ops::Range;

use markise_doc::{MapPiece, PieceKind, SourceMap};

use crate::text::{StyledText, TextRun, TextStyle};

/// The composition of the whole document, in absolute source offsets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CompositionLook {
    /// Where the preedit is shown (and the commit goes).
    pub anchor: usize,
    /// The anchor is an editor-only virtual slot at that offset (ADR 0006 §2.2, e.g. the
    /// virtual empty paragraph): no fragment shows it, so the preedit is not spliced into the
    /// text there (the view draws it at the virtual caret).
    pub virtual_anchor: bool,
    /// The selection the commit replaces: shown hidden until then.
    pub replaced: Option<Range<usize>>,
    /// The preedit text; empty while the IME has cleared it (`Ending`).
    pub preedit: String,
}

impl CompositionLook {
    /// Its part in an item starting at `start` (item-relative offsets).
    pub fn for_item(&self, start: usize) -> ItemCompose {
        let rel = |x: usize| x.saturating_sub(start) as u32;
        let suppressed = self.replaced.as_ref().map(|r| rel(r.start)..rel(r.end.max(start)));
        let spliced = !self.preedit.is_empty() && !self.virtual_anchor && self.anchor >= start;
        let preedit = spliced.then(|| (rel(self.anchor), self.preedit.clone()));
        ItemCompose {
            suppressed: suppressed.filter(|r| !r.is_empty()),
            preedit,
        }
    }
}

/// The composition as one item shows it (item-relative source offsets).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ItemCompose {
    /// Source range of the replaced selection, hidden in place.
    pub suppressed: Option<Range<u32>>,
    /// The anchor and the preedit shown there.
    pub preedit: Option<(u32, String)>,
}

impl ItemCompose {
    pub fn is_empty(&self) -> bool {
        self.suppressed.is_none() && self.preedit.is_none()
    }
}

/// What [`apply`] did to a text: the rendered ranges it removed and where it inserted.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Splice {
    /// Removed rendered byte ranges (sorted, disjoint), in the old text.
    cuts: Vec<Range<usize>>,
    /// Insertion point in the old text and the inserted length.
    insert: Option<(usize, usize)>,
}

impl Splice {
    fn is_noop(&self) -> bool {
        self.cuts.is_empty() && self.insert.is_none()
    }

    /// Old rendered byte `t` → new byte. `after`: a position at the insertion point goes
    /// after the inserted text.
    pub fn map(&self, t: usize, after: bool) -> usize {
        let removed: usize = self.cuts.iter().map(|c| t.min(c.end).saturating_sub(c.start)).sum();
        let shift = match self.insert {
            Some((at, len)) if t > at || (t == at && after) => len,
            _ => 0,
        };
        t - removed + shift
    }

    /// An old range → new range (a range starting at the insertion point stays after it).
    pub fn map_range(&self, r: &Range<usize>) -> Range<usize> {
        let start = self.map(r.start, !r.is_empty());
        start..self.map(r.end, false).max(start)
    }

    /// Range `r` cut in two where the text is inserted strictly inside it.
    fn split_at_insert(&self, r: Range<usize>) -> Vec<Range<usize>> {
        match self.insert {
            Some((at, _)) if r.start < at && at < r.end => vec![r.start..at, at..r.end],
            _ => vec![r],
        }
    }

    /// The parts of old range `r` that survive the cuts.
    fn kept(&self, r: &Range<usize>) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut from = r.start;
        for c in &self.cuts {
            if c.end <= from || c.start >= r.end {
                continue;
            }
            if c.start > from {
                out.push(from..c.start);
            }
            from = c.end;
        }
        if from < r.end || (r.is_empty() && out.is_empty()) {
            out.push(from.min(r.end)..r.end);
        }
        out
    }
}

/// Shows `c` in `job` (whose source map must be set): hides the suppressed source and inserts
/// the preedit. Returns what changed (to move other ranges into the new text), `None` when
/// nothing did.
pub fn apply(job: &mut StyledText, c: &ItemCompose) -> Option<Splice> {
    let map = job.source_map.clone()?;
    let splice = plan(&map, &job.text, c);
    if splice.is_noop() {
        return None;
    }
    let preedit = c.preedit.as_ref().map_or("", |(_, p)| p.as_str());
    let style = preedit_style(job, &splice);
    job.text = new_text(&job.text, &splice, preedit);
    job.runs = new_runs(&job.runs, &splice, style);
    let anchor = c.preedit.as_ref().map_or(0, |(a, _)| *a);
    job.source_map = Some(std::sync::Arc::new(new_map(&map, &splice, anchor)));
    Some(splice)
}

/// Where the composition cuts and inserts in a text with source map `map`.
fn plan(map: &SourceMap, text: &str, c: &ItemCompose) -> Splice {
    let cuts = c.suppressed.as_ref().map_or_else(Vec::new, |s| cuts(map, text, s));
    let insert = c
        .preedit
        .as_ref()
        .and_then(|(a, p)| insert_at(map, text, *a).map(|t| (t, p.len())));
    Splice { cuts, insert }
}

/// Rendered ranges of the source range `sup` (whole atoms only), merged and sorted.
fn cuts(map: &SourceMap, text: &str, sup: &Range<u32>) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for p in &map.pieces {
        let Some(r) = cut_of(p, sup) else { continue };
        if !text.is_char_boundary(r.start) || !text.is_char_boundary(r.end) {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.end >= r.start => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// The rendered part of piece `p` that shows source inside `sup`.
fn cut_of(p: &MapPiece, sup: &Range<u32>) -> Option<Range<usize>> {
    match p.kind {
        PieceKind::Visible | PieceKind::Marker => {
            let a = p.source.start.max(sup.start);
            let b = p.source.end.min(sup.end);
            (a < b).then(|| {
                let from = p.text.start + (a - p.source.start);
                from as usize..(from + (b - a)) as usize
            })
        }
        PieceKind::Atom => {
            let inside = !p.source.is_empty() && p.source.start >= sup.start && p.source.end <= sup.end;
            inside.then_some(p.text.start as usize..p.text.end as usize)
        }
        PieceKind::Synthetic => None,
    }
}

/// The rendered byte showing source offset `a`, if a piece of real text reaches it.
fn insert_at(map: &SourceMap, text: &str, a: u32) -> Option<usize> {
    let t = map.pieces.iter().find_map(|p| match p.kind {
        PieceKind::Visible | PieceKind::Marker if p.source.start <= a && a <= p.source.end => {
            Some(p.text.start + (a - p.source.start))
        }
        PieceKind::Atom if a == p.source.start => Some(p.text.start),
        PieceKind::Atom if a == p.source.end => Some(p.text.end),
        _ => None,
    })? as usize;
    text.is_char_boundary(t).then_some(t)
}

/// The preedit's style: the text's before the insertion point (else after it), underlined.
fn preedit_style(job: &StyledText, s: &Splice) -> Option<TextStyle> {
    let (at, _) = s.insert?;
    let before = job.runs.iter().find(|r| r.range.start < at && at <= r.range.end);
    let mut st = before
        .or_else(|| job.runs.iter().find(|r| r.range.start >= at))
        .or(job.runs.last())?
        .style
        .clone();
    st.underline = true;
    st.strike = false;
    Some(st)
}

fn new_text(old: &str, s: &Splice, preedit: &str) -> String {
    let mut out = String::with_capacity(old.len() + preedit.len());
    let mut at = s.insert.map(|(at, _)| at);
    for k in s.kept(&(0..old.len())) {
        match at {
            Some(a) if a <= k.start => {
                out.push_str(preedit);
                at = None;
            }
            Some(a) if a < k.end => {
                out.push_str(&old[k.start..a]);
                out.push_str(preedit);
                out.push_str(&old[a..k.end]);
                at = None;
                continue;
            }
            _ => {}
        }
        out.push_str(&old[k]);
    }
    if at.is_some() {
        out.push_str(preedit);
    }
    out
}

/// The runs of the new text: the old runs minus the cuts, moved, plus the preedit run.
fn new_runs(old: &[TextRun], s: &Splice, preedit: Option<TextStyle>) -> Vec<TextRun> {
    let mut out: Vec<TextRun> = Vec::new();
    for run in old {
        for (k, part) in s.kept(&run.range).into_iter().enumerate() {
            let range = s.map_range(&part);
            if range.is_empty() && !out.is_empty() {
                continue;
            }
            let lead = if k == 0 { run.lead } else { 0.0 };
            out.push(TextRun {
                range,
                lead,
                style: run.style.clone(),
            });
        }
    }
    if let (Some((at, len)), Some(style)) = (s.insert, preedit) {
        insert_run(&mut out, s.map(at, false), len, style);
    }
    if out.is_empty()
        && let Some(first) = old.first()
    {
        // everything hidden: an empty run keeps the row height
        out.push(TextRun {
            range: 0..0,
            lead: 0.0,
            style: first.style.clone(),
        });
    }
    out
}

/// Puts a run of `len` bytes at new byte `at` into the sorted runs, splitting the one there.
fn insert_run(runs: &mut Vec<TextRun>, at: usize, len: usize, style: TextStyle) {
    runs.retain(|r| !r.range.is_empty() || r.range.start != at);
    let i = runs.partition_point(|r| r.range.start < at);
    if let Some(prev) = i.checked_sub(1).and_then(|p| runs.get_mut(p))
        && prev.range.end > at
    {
        let tail = TextRun {
            range: at + len..prev.range.end,
            lead: 0.0,
            style: prev.style.clone(),
        };
        prev.range.end = at;
        runs.insert(i, tail);
    }
    runs.insert(
        i,
        TextRun {
            range: at..at + len,
            lead: 0.0,
            style,
        },
    );
}

/// The source map of the new text: surviving pieces moved, the preedit as a `Synthetic` piece
/// at `anchor`.
fn new_map(old: &SourceMap, s: &Splice, anchor: u32) -> SourceMap {
    let mut pieces: Vec<MapPiece> = Vec::new();
    for p in &old.pieces {
        pieces.extend(moved_pieces(p, s));
    }
    if let Some((at, len)) = s.insert {
        let t = s.map(at, false) as u32;
        let i = pieces.partition_point(|p| p.text.end <= t && !(p.text.is_empty() && p.text.start == t));
        pieces.insert(
            i,
            MapPiece {
                text: t..t + len as u32,
                source: anchor..anchor,
                kind: PieceKind::Synthetic,
            },
        );
    }
    SourceMap { pieces }
}

/// Piece `p` after the cuts: byte-for-byte pieces keep their surviving parts, other pieces
/// survive whole or not at all.
fn moved_pieces(p: &MapPiece, s: &Splice) -> Vec<MapPiece> {
    let text = p.text.start as usize..p.text.end as usize;
    let byte_for_byte = matches!(p.kind, PieceKind::Visible | PieceKind::Marker);
    if !byte_for_byte {
        let gone = !text.is_empty() && s.kept(&text).iter().all(|k| k.is_empty());
        let moved = s.map_range(&text);
        return if gone {
            Vec::new()
        } else {
            vec![piece(moved, p.source.clone(), p.kind)]
        };
    }
    s.kept(&text)
        .into_iter()
        .filter(|k| !k.is_empty())
        .flat_map(|k| s.split_at_insert(k))
        .map(|k| {
            let src = p.source.start + (k.start - text.start) as u32;
            let source = src..src + k.len() as u32;
            piece(s.map_range(&k), source, p.kind)
        })
        .collect()
}

fn piece(text: Range<usize>, source: Range<u32>, kind: PieceKind) -> MapPiece {
    MapPiece {
        text: text.start as u32..text.end as u32,
        source,
        kind,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::FontRole;
    use epaint::Color32;
    use std::sync::Arc;

    fn style() -> TextStyle {
        TextStyle::new(16.0, 24.0, FontRole::Body, Color32::BLACK)
    }

    /// "abc" + hidden "**" + "def" (source 0..3, 5..8).
    fn job() -> StyledText {
        let mut j = StyledText::single("abcdef", style());
        let mut m = SourceMap::default();
        m.push(0..3, 0..3, PieceKind::Visible);
        m.push(3..6, 5..8, PieceKind::Visible);
        j.source_map = Some(Arc::new(m));
        j
    }

    fn compose(sup: Option<Range<u32>>, at: u32, p: &str) -> ItemCompose {
        ItemCompose {
            suppressed: sup,
            preedit: (!p.is_empty()).then(|| (at, p.to_string())),
        }
    }

    #[test]
    fn preedit_is_inserted_as_an_underlined_synthetic_run() {
        let mut j = job();
        apply(&mut j, &compose(None, 2, "か")).unwrap();
        assert_eq!(j.text, "abかcdef");
        let pre = j.runs.iter().find(|r| r.range == (2..5)).unwrap();
        assert!(pre.style.underline);
        let map = j.source_map.unwrap();
        assert_eq!(map.to_source(1), Some(1));
        assert_eq!(map.to_source(7), Some(6), "after the preedit: unchanged source");
        assert!(
            map.pieces
                .iter()
                .any(|p| p.kind == PieceKind::Synthetic && p.source == (2..2))
        );
        let covered: usize = j.runs.iter().map(|r| r.range.len()).sum();
        assert_eq!(covered, j.text.len(), "runs stay contiguous");
    }

    #[test]
    fn suppressed_text_is_hidden_and_the_preedit_takes_its_place() {
        let mut j = job();
        // replace "c" + hidden marker + "de" (source 2..7), preedit at the start
        apply(&mut j, &compose(Some(2..7), 2, "家")).unwrap();
        assert_eq!(j.text, "ab家f");
        let map = j.source_map.unwrap();
        assert_eq!(map.to_source(0), Some(0));
        assert_eq!(map.to_text(7), Some(5), "the surviving 'f' keeps its source");
    }

    #[test]
    fn suppression_alone_hides_without_inserting() {
        let mut j = job();
        let s = apply(&mut j, &compose(Some(0..8), 0, "")).unwrap();
        assert_eq!(j.text, "");
        assert_eq!(s.map(6, false), 0);
    }

    #[test]
    fn preedit_at_the_end_of_the_text() {
        let mut j = job();
        apply(&mut j, &compose(None, 8, "x")).unwrap();
        assert_eq!(j.text, "abcdefx");
    }

    #[test]
    fn a_source_offset_outside_the_text_inserts_nothing() {
        let mut j = job();
        assert!(apply(&mut j, &compose(None, 40, "x")).is_none());
        assert_eq!(j.text, "abcdef");
    }

    #[test]
    fn look_for_an_item_is_item_relative() {
        let look = CompositionLook {
            virtual_anchor: false,
            anchor: 105,
            replaced: Some(105..120),
            preedit: "あ".into(),
        };
        let c = look.for_item(100);
        assert_eq!(c.suppressed, Some(5..20));
        assert_eq!(c.preedit, Some((5, "あ".into())));
        assert_eq!(look.for_item(110).preedit, None, "anchor before the item");
    }
}

//! Cut positions of over-long lines (ADR 0005 §4.2 "Cut positions", T5).
//!
//! A line longer than [`MAX_UNIT_BYTES`] is laid out in pieces, each analysed alone (the
//! documented degraded mode of §4.2: bidi levels, joining and bracket pairing stop at a cut;
//! the block's base direction is kept, [`first_strong_rtl`]). Cuts avoid what that would
//! break: a cut is a grapheme-cluster boundary right after a space, outside explicit bidi
//! embeddings and isolates and outside matched bracket pairs. The piece ends at the last such
//! cut within [`PREFERRED_PIECE_BYTES`], else at the first one up to [`MAX_PIECE_BYTES`];
//! a line without any is cut there at a grapheme boundary (a **forced cut**, which may split
//! a joining word, an isolate or a bracket pair; a grapheme cluster longer than that is kept
//! whole, so its piece is longer). Unmatched PDF/PDI are ignored (UAX #9 X6a/X7). Inline
//! markup spanning a cut is the existing approximation of ADR 0002.

use unicode_segmentation::GraphemeCursor;

use super::{MAX_UNIT_BYTES, Span};

/// A piece ends at a good cut within this many bytes of its start when it can.
pub const PREFERRED_PIECE_BYTES: usize = 8 * 1024;

/// Longest piece: a line without a good cut is cut here (forced cut).
pub const MAX_PIECE_BYTES: usize = 64 * 1024;

/// How far into a block its first strong character is looked for (base direction).
pub const DIRECTION_SCAN_BYTES: usize = 64 * 1024;

/// UAX #9 BD2: the deepest explicit embedding level; deeper initiators overflow.
const MAX_DEPTH: usize = 125;

/// Explicit bidi nesting along a line (UAX #9 X1–X8, levels left out): a directional status
/// stack of embeddings and isolates with the overflow counters, so an unmatched terminator
/// (PDF, PDI) is ignored instead of closing what was never opened.
#[derive(Default)]
struct BidiNesting {
    /// Open entries, innermost last: `true` for an isolate, `false` for an embedding/override.
    stack: Vec<bool>,
    overflow_isolates: usize,
    overflow_embeddings: usize,
}

impl BidiNesting {
    /// Whether the current position is outside every embedding and isolate.
    fn is_outside(&self) -> bool {
        self.stack.is_empty() && self.overflow_isolates == 0 && self.overflow_embeddings == 0
    }

    fn feed(&mut self, c: char) {
        match c {
            '\u{202A}' | '\u{202B}' | '\u{202D}' | '\u{202E}' => self.open_embedding(),
            '\u{2066}'..='\u{2068}' => self.open_isolate(),
            '\u{202C}' => self.close_embedding(),
            '\u{2069}' => self.close_isolate(),
            _ => {}
        }
    }

    /// X2–X5: LRE, RLE, LRO, RLO.
    fn open_embedding(&mut self) {
        if self.stack.len() < MAX_DEPTH && self.overflow_isolates == 0 && self.overflow_embeddings == 0 {
            self.stack.push(false);
        } else if self.overflow_isolates == 0 {
            self.overflow_embeddings += 1;
        }
    }

    /// X5a–X5c: LRI, RLI, FSI.
    fn open_isolate(&mut self) {
        if self.stack.len() < MAX_DEPTH && self.overflow_isolates == 0 && self.overflow_embeddings == 0 {
            self.stack.push(true);
        } else {
            self.overflow_isolates += 1;
        }
    }

    /// X7: PDF closes the innermost embedding, never an isolate; unmatched, it is ignored.
    fn close_embedding(&mut self) {
        if self.overflow_isolates > 0 {
            return;
        }
        if self.overflow_embeddings > 0 {
            self.overflow_embeddings -= 1;
        } else if self.stack.last() == Some(&false) {
            self.stack.pop();
        }
    }

    /// X6a: PDI closes the innermost isolate and the embeddings inside it; unmatched, it is
    /// ignored.
    fn close_isolate(&mut self) {
        if self.overflow_isolates > 0 {
            self.overflow_isolates -= 1;
        } else if let Some(k) = self.stack.iter().rposition(|&isolate| isolate) {
            self.overflow_embeddings = 0;
            self.stack.truncate(k);
        }
    }
}

/// The closing bracket of an opening one (the ASCII pairs; UAX #9 BD16 pairs them).
fn closer_of(c: char) -> Option<char> {
    match c {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

fn is_closer(c: char) -> bool {
    matches!(c, ')' | ']' | '}')
}

/// Byte ranges of matched bracket pairs in `line` (BD16: a closer matches the nearest open
/// bracket of its kind; the stack holds at most 63 entries, after which pairing stops).
fn bracket_pairs(line: &str) -> Vec<(usize, usize)> {
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut pairs = Vec::new();
    for (i, c) in line.char_indices() {
        if let Some(close) = closer_of(c) {
            if stack.len() == 63 {
                break;
            }
            stack.push((close, i));
        } else if is_closer(c)
            && let Some(k) = stack.iter().rposition(|(close, _)| *close == c)
        {
            pairs.push((stack[k].1, i));
            stack.truncate(k);
        }
    }
    pairs
}

/// Marks the bytes inside matched bracket pairs.
fn inside_brackets(line: &str) -> Vec<bool> {
    let mut inside = vec![false; line.len() + 1];
    for (open, close) in bracket_pairs(line) {
        inside[open + 1..=close].iter_mut().for_each(|b| *b = true);
    }
    inside
}

/// Good cut positions of `line` (byte offsets, ascending; never 0 or `line.len()`).
pub fn good_cuts(line: &str) -> Vec<usize> {
    let inside = inside_brackets(line);
    let mut cursor = GraphemeCursor::new(0, line.len(), true);
    let mut nesting = BidiNesting::default();
    let mut out = Vec::new();
    let mut prev = None;
    for (i, c) in line.char_indices() {
        let at_cut = prev == Some(' ') && nesting.is_outside() && !inside[i];
        if at_cut && is_grapheme_boundary(&mut cursor, line, i) {
            out.push(i);
        }
        nesting.feed(c);
        prev = Some(c);
    }
    out
}

fn is_grapheme_boundary(cursor: &mut GraphemeCursor, s: &str, at: usize) -> bool {
    cursor.set_cursor(at);
    cursor.is_boundary(s, 0).unwrap_or(false)
}

/// The grapheme boundary at or before `at` in `line` (`at` itself when it is one).
fn grapheme_floor(line: &str, at: usize) -> usize {
    let mut at = at.min(line.len());
    while !line.is_char_boundary(at) {
        at -= 1;
    }
    let mut cursor = GraphemeCursor::new(at, line.len(), true);
    if cursor.is_boundary(line, 0).unwrap_or(true) {
        return at;
    }
    cursor.prev_boundary(line, 0).ok().flatten().unwrap_or(0)
}

/// The grapheme boundary after `at` in `line` (`at` must be a char boundary).
fn next_grapheme_boundary(line: &str, at: usize) -> usize {
    let mut cursor = GraphemeCursor::new(at, line.len(), true);
    cursor.next_boundary(line, 0).ok().flatten().unwrap_or(line.len())
}

/// Where a forced cut of the piece starting at `start` goes: the last grapheme boundary up to
/// [`MAX_PIECE_BYTES`] into it, or, when one grapheme cluster is longer than that, the end of
/// that cluster (a cluster is never split, ADR 0005 §4.2).
fn forced_cut(line: &str, start: usize) -> usize {
    let floor = grapheme_floor(line, start + MAX_PIECE_BYTES);
    if floor > start {
        return floor;
    }
    next_grapheme_boundary(line, start)
}

/// The good cut ending the piece that starts at `start`: the last one within
/// [`PREFERRED_PIECE_BYTES`] (past [`MAX_UNIT_BYTES`]), else the first one up to
/// [`MAX_PIECE_BYTES`]. A binary search over the ascending `cuts`: segmenting a line stays
/// linear in its length (each piece no longer rescans the whole cut list).
fn good_piece_end(cuts: &[usize], start: usize) -> Option<usize> {
    let after_preferred = cuts.partition_point(|&c| c <= start + PREFERRED_PIECE_BYTES);
    let preferred = after_preferred
        .checked_sub(1)
        .map(|k| cuts[k])
        .filter(|&c| c > start + MAX_UNIT_BYTES);
    let later = cuts
        .get(after_preferred)
        .copied()
        .filter(|&c| c <= start + MAX_PIECE_BYTES);
    preferred.or(later)
}

/// Where the piece of `line` starting at `start` ends, given the line's good `cuts`.
fn piece_end(line: &str, cuts: &[usize], start: usize) -> usize {
    if let Some(c) = good_piece_end(cuts, start) {
        return c;
    }
    if line.len() - start <= MAX_PIECE_BYTES {
        return line.len();
    }
    forced_cut(line, start)
}

/// The pieces of one line `l` of `text` (the line itself when it is short enough).
pub fn line_pieces(text: &str, l: Span, out: &mut Vec<Span>) {
    if l.len() <= MAX_UNIT_BYTES {
        out.push(l);
        return;
    }
    let line = &text[l.start..l.end];
    let cuts = good_cuts(line);
    let mut start = 0;
    while line.len() - start > MAX_UNIT_BYTES {
        let end = piece_end(line, &cuts, start);
        if end <= start || end >= line.len() {
            break;
        }
        out.push(Span::new(l.start + start, l.start + end));
        start = end;
    }
    out.push(Span::new(l.start + start, l.end));
}

/// Whether the block's base direction is right-to-left (UAX #9 P2–P3): its first strong
/// character, skipping isolates, within [`DIRECTION_SCAN_BYTES`]; none found: left-to-right.
pub fn first_strong_rtl<'a>(lines: impl IntoIterator<Item = &'a str>) -> bool {
    use unicode_bidi::BidiClass::{AL, FSI, L, LRI, PDI, R, RLI};
    let mut seen = 0usize;
    let mut isolate = 0u32;
    for line in lines {
        for c in line.chars() {
            seen += c.len_utf8();
            if seen > DIRECTION_SCAN_BYTES {
                return false;
            }
            match unicode_bidi::bidi_class(c) {
                LRI | RLI | FSI => isolate += 1,
                PDI => isolate = isolate.saturating_sub(1),
                L if isolate == 0 => return false,
                R | AL if isolate == 0 => return true,
                _ => {}
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_follow_spaces_outside_isolates_and_brackets() {
        let line = "ab cd \u{2067}ef gh\u{2069} ij (kl mn) op";
        let cuts: Vec<&str> = good_cuts(line).iter().map(|&c| &line[c..]).collect();
        assert!(
            cuts.iter().all(|s| !s.starts_with("gh") && !s.starts_with("mn")),
            "{cuts:?}"
        );
        assert!(cuts.iter().any(|s| s.starts_with("cd")) && cuts.iter().any(|s| s.starts_with("op")));
    }

    #[test]
    fn a_space_before_a_combining_mark_is_no_cut() {
        assert_eq!(good_cuts("ab \u{301}cd ef"), vec![8]);
    }

    #[test]
    fn base_direction_skips_isolates_and_neutrals() {
        assert!(first_strong_rtl(["123 ", "\u{2066}abc\u{2069} שלום"]));
        assert!(!first_strong_rtl(["123 abc שלום"]));
        assert!(!first_strong_rtl(["123 ..."]));
    }

    /// Cut positions of `line` as the text that follows each.
    fn cut_tails(line: &str) -> Vec<&str> {
        good_cuts(line).iter().map(|&c| &line[c..]).collect()
    }

    /// PR #278 review: an unmatched PDI or PDF drove the depth negative, so a cut landed inside
    /// a later isolate or embedding.
    #[test]
    fn unmatched_terminators_are_ignored() {
        let isolate = "ab \u{2069} cd \u{2067}אב גד\u{2069} ef";
        assert!(
            !cut_tails(isolate).iter().any(|s| s.starts_with('ג')),
            "{:?}",
            cut_tails(isolate)
        );
        assert!(cut_tails(isolate).iter().any(|s| s.starts_with("ef")));
        let embedding = "ab \u{202C} cd \u{202B}אב גד\u{202C} ef";
        assert!(!cut_tails(embedding).iter().any(|s| s.starts_with('ג')));
        assert!(cut_tails(embedding).iter().any(|s| s.starts_with("ef")));
    }

    /// A PDF never closes an isolate, and a PDI closes the embeddings opened inside its isolate.
    #[test]
    fn terminators_close_only_their_own_kind() {
        let pdf_in_isolate = "a \u{2067}x \u{202C} y\u{2069} z";
        assert_eq!(cut_tails(pdf_in_isolate), vec!["\u{2067}x \u{202C} y\u{2069} z", "z"]);
        let open_embedding = "a \u{2067}x \u{202B}y\u{2069} z";
        assert_eq!(cut_tails(open_embedding), vec!["\u{2067}x \u{202B}y\u{2069} z", "z"]);
    }

    /// PR #278 review: a forced cut split a grapheme cluster longer than [`MAX_PIECE_BYTES`];
    /// it is kept whole in one longer piece.
    #[test]
    fn a_grapheme_longer_than_a_piece_is_kept_whole() {
        let cluster = format!("a{}", "\u{301}".repeat(40_000));
        for text in [cluster.clone(), format!("{}{cluster} tail", "b".repeat(100))] {
            let mut pieces = Vec::new();
            line_pieces(&text, Span::new(0, text.len()), &mut pieces);
            let ends: Vec<usize> = pieces.iter().map(|p| p.end).collect();
            assert!(
                ends.iter()
                    .all(|&e| text.is_char_boundary(e) && starts_grapheme(&text, e)),
                "{ends:?}"
            );
            assert!(
                pieces.iter().any(|p| text[p.start..p.end].contains(cluster.as_str())),
                "{ends:?}"
            );
        }
    }

    fn starts_grapheme(text: &str, at: usize) -> bool {
        GraphemeCursor::new(at, text.len(), true).is_boundary(text, 0).unwrap()
    }
}

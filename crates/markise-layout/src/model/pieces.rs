//! Cut positions of over-long lines (ADR 0005 §4.2 "Cut positions", T5).
//!
//! A line longer than [`MAX_UNIT_BYTES`] is laid out in pieces, each analysed alone (the
//! documented degraded mode of §4.2: bidi levels, joining and bracket pairing stop at a cut;
//! the block's base direction is kept, [`first_strong_rtl`]). Cuts avoid what that would
//! break: a cut is a grapheme-cluster boundary right after a space, outside explicit bidi
//! embeddings and isolates and outside matched bracket pairs. The piece ends at the last such
//! cut within [`PREFERRED_PIECE_BYTES`], else at the first one up to [`MAX_PIECE_BYTES`];
//! a line without any is cut there at a grapheme boundary (a **forced cut**, which may split
//! a joining word, an isolate or a bracket pair). Inline markup spanning a cut is the existing
//! approximation of ADR 0002.

use unicode_segmentation::GraphemeCursor;

use super::{MAX_UNIT_BYTES, Span};

/// A piece ends at a good cut within this many bytes of its start when it can.
pub const PREFERRED_PIECE_BYTES: usize = 8 * 1024;

/// Longest piece: a line without a good cut is cut here (forced cut).
pub const MAX_PIECE_BYTES: usize = 64 * 1024;

/// How far into a block its first strong character is looked for (base direction).
pub const DIRECTION_SCAN_BYTES: usize = 64 * 1024;

/// Bidi explicit embedding/override openers (LRE, RLE, LRO, RLO) and their closer (PDF).
fn embedding_delta(c: char) -> i32 {
    match c {
        '\u{202A}'..='\u{202E}' if c != '\u{202C}' => 1,
        '\u{202C}' => -1,
        _ => 0,
    }
}

/// Bidi isolate initiators (LRI, RLI, FSI) and their terminator (PDI).
fn isolate_delta(c: char) -> i32 {
    match c {
        '\u{2066}'..='\u{2068}' => 1,
        '\u{2069}' => -1,
        _ => 0,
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
    let (mut embedding, mut isolate) = (0i32, 0i32);
    let mut out = Vec::new();
    let mut prev = None;
    for (i, c) in line.char_indices() {
        let at_cut = prev == Some(' ') && embedding <= 0 && isolate <= 0 && !inside[i];
        if at_cut && is_grapheme_boundary(&mut cursor, line, i) {
            out.push(i);
        }
        embedding += embedding_delta(c);
        isolate += isolate_delta(c);
        prev = Some(c);
    }
    out
}

fn is_grapheme_boundary(cursor: &mut GraphemeCursor, s: &str, at: usize) -> bool {
    cursor.set_cursor(at);
    cursor.is_boundary(s, 0).unwrap_or(false)
}

/// The grapheme boundary at or before `at` in `line` (above 0 when `at` is).
fn grapheme_floor(line: &str, at: usize) -> usize {
    let mut at = at.min(line.len());
    while !line.is_char_boundary(at) {
        at -= 1;
    }
    let mut cursor = GraphemeCursor::new(at, line.len(), true);
    if cursor.is_boundary(line, 0).unwrap_or(true) {
        return at;
    }
    let floor = cursor.prev_boundary(line, 0).ok().flatten().unwrap_or(0);
    if floor == 0 { at } else { floor }
}

/// Where the piece of `line` starting at `start` ends, given the line's good `cuts`.
fn piece_end(line: &str, cuts: &[usize], start: usize) -> usize {
    let preferred = cuts
        .iter()
        .rev()
        .find(|&&c| c > start + MAX_UNIT_BYTES && c <= start + PREFERRED_PIECE_BYTES);
    let later = || {
        cuts.iter()
            .find(|&&c| c > start + PREFERRED_PIECE_BYTES && c <= start + MAX_PIECE_BYTES)
    };
    if let Some(&c) = preferred.or_else(later) {
        return c;
    }
    if line.len() - start <= MAX_PIECE_BYTES {
        return line.len();
    }
    grapheme_floor(line, start + MAX_PIECE_BYTES)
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
}

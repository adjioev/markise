//! Cut positions of over-long lines (ADR 0005 §4.2 "Cut positions", T5): the cuts live in
//! [`markise_doc::segment::pieces`] (formats scope inline parsing by the same segments, issue
//! #302); the base direction of a segmented block is decided here.

pub use markise_doc::segment::pieces::*;

/// How far into a block its first strong character is looked for (base direction).
pub const DIRECTION_SCAN_BYTES: usize = 64 * 1024;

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
    fn base_direction_skips_isolates_and_neutrals() {
        assert!(first_strong_rtl(["123 ", "\u{2066}abc\u{2069} שלום"]));
        assert!(!first_strong_rtl(["123 abc שלום"]));
        assert!(!first_strong_rtl(["123 ..."]));
    }
}

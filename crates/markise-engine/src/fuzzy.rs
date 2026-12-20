//! Fuzzy matching shared by Quick Open and the command palette (issue #289).
//!
//! A query matches a candidate when its characters appear in order (a subsequence,
//! case-insensitive, spaces in the query ignored); contiguous runs and early matches score
//! better, an exact match best. A query also matches through Cyrillic: it is tried as typed,
//! transliterated to Latin letters, and re-read as if typed on the other keyboard layout
//! (Russian ЙЦУКЕН ↔ US QWERTY), and a candidate is tried as written and transliterated. So
//! `формат`, `format` and `ащкьфе` all find "Format", and `zametki` finds `заметки.md`.

/// Extra cost of a match found only through a transliterated or re-read variant: a match as
/// typed ranks first.
const VARIANT_COST: usize = 1;

/// A prepared query: its spellings to try against each candidate.
#[derive(Clone, Debug)]
pub struct Matcher {
    /// The whole query, lowercase (an exact match scores best).
    exact: String,
    /// The query as typed (lowercase, no spaces), then its distinct variants.
    variants: Vec<String>,
}

impl Matcher {
    pub fn new(query: &str) -> Matcher {
        let typed = normalize(query);
        let mut variants = vec![typed.clone()];
        for v in [transliterate(&typed), ru_keys_as_us(&typed), us_keys_as_ru(&typed)] {
            if !variants.contains(&v) {
                variants.push(v);
            }
        }
        let exact = query.trim().to_lowercase();
        Matcher { exact, variants }
    }

    /// The query is empty (every candidate matches equally).
    pub fn is_empty(&self) -> bool {
        self.variants[0].is_empty()
    }

    /// The candidate's score (lower is better), `None` when it does not match.
    pub fn score(&self, candidate: &str) -> Option<usize> {
        let written = candidate.to_lowercase();
        let length = written.chars().count();
        if written == self.exact {
            return Some(length);
        }
        let latin = has_cyrillic(&written).then(|| transliterate(&written));
        let mut best = None;
        for (i, query) in self.variants.iter().enumerate() {
            let extra = if i == 0 { 0 } else { VARIANT_COST };
            best = min_some(best, subsequence_cost(&written, query).map(|c| c + extra));
            if let Some(latin) = &latin {
                best = min_some(best, subsequence_cost(latin, query).map(|c| c + VARIANT_COST));
            }
        }
        best.map(|cost| cost * 1000 + length)
    }
}

fn min_some(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Lowercase, without whitespace.
fn normalize(query: &str) -> String {
    query.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect()
}

/// Cost of finding `query`'s characters in order in `text` (both lowercase): 1 plus the
/// skipped characters (doubled before the first match).
fn subsequence_cost(text: &str, query: &str) -> Option<usize> {
    let mut chars = text.chars().enumerate();
    let mut cost = 1;
    let mut previous = None;
    for wanted in query.chars() {
        let (at, _) = chars.find(|(_, c)| *c == wanted)?;
        cost += match previous {
            Some(p) => at - p - 1,
            None => at * 2,
        };
        previous = Some(at);
    }
    Some(cost)
}

fn has_cyrillic(text: &str) -> bool {
    text.chars().any(|c| latin_of(c).is_some())
}

/// Cyrillic letters (Russian, Ukrainian, Belarusian) as Latin letters; other characters kept.
pub fn transliterate(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match latin_of(c) {
            Some(latin) => out.push_str(latin),
            None => out.push(c),
        }
    }
    out
}

/// The common everyday spelling of a lowercase Cyrillic letter in Latin letters.
fn latin_of(c: char) -> Option<&'static str> {
    let latin = match c {
        'а' => "a",
        'б' => "b",
        'в' => "v",
        'г' | 'ґ' => "g",
        'д' => "d",
        'е' | 'ё' | 'э' | 'є' => "e",
        'ж' => "zh",
        'з' => "z",
        'и' | 'і' => "i",
        'ї' => "yi",
        'й' | 'ы' => "y",
        'к' => "k",
        'л' => "l",
        'м' => "m",
        'н' => "n",
        'о' => "o",
        'п' => "p",
        'р' => "r",
        'с' => "s",
        'т' => "t",
        'у' | 'ў' => "u",
        'ф' => "f",
        'х' => "h",
        'ц' => "ts",
        'ч' => "ch",
        'ш' => "sh",
        'щ' => "sch",
        'ъ' | 'ь' => "",
        'ю' => "yu",
        'я' => "ya",
        _ => return None,
    };
    Some(latin)
}

/// The US QWERTY keys and the Russian ЙЦУКЕН letters on the same physical keys (lowercase).
const KEY_PAIRS: [(char, char); 33] = [
    ('q', 'й'),
    ('w', 'ц'),
    ('e', 'у'),
    ('r', 'к'),
    ('t', 'е'),
    ('y', 'н'),
    ('u', 'г'),
    ('i', 'ш'),
    ('o', 'щ'),
    ('p', 'з'),
    ('[', 'х'),
    (']', 'ъ'),
    ('a', 'ф'),
    ('s', 'ы'),
    ('d', 'в'),
    ('f', 'а'),
    ('g', 'п'),
    ('h', 'р'),
    ('j', 'о'),
    ('k', 'л'),
    ('l', 'д'),
    (';', 'ж'),
    ('\'', 'э'),
    ('z', 'я'),
    ('x', 'ч'),
    ('c', 'с'),
    ('v', 'м'),
    ('b', 'и'),
    ('n', 'т'),
    ('m', 'ь'),
    (',', 'б'),
    ('.', 'ю'),
    ('`', 'ё'),
];

/// Text typed with the Russian layout on, read as the US keys that were pressed.
pub fn ru_keys_as_us(text: &str) -> String {
    text.chars()
        .map(|c| KEY_PAIRS.iter().find(|(_, ru)| *ru == c).map_or(c, |(us, _)| *us))
        .collect()
}

/// Text typed with the US layout on, read as the Russian letters of those keys.
pub fn us_keys_as_ru(text: &str) -> String {
    text.chars()
        .map(|c| KEY_PAIRS.iter().find(|(us, _)| *us == c).map_or(c, |(_, ru)| *ru))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(candidate: &str, query: &str) -> Option<usize> {
        Matcher::new(query).score(candidate)
    }

    #[test]
    fn subsequence_unicode_and_order() {
        assert!(score("ქართული.md", "ქრთ").is_some());
        assert!(score("note.md", "xyz").is_none());
        assert!(score("notes.md", "note").unwrap() < score("north-east.md", "note").unwrap());
        assert_eq!(score("Note.md", "note.md"), Some(7));
        assert!(score("Toggle Sidebar", "tog side").is_some());
        assert_eq!(score("My Note.md", "my note.md"), Some(10));
    }

    #[test]
    fn transliterated_query_finds_latin_text() {
        assert!(score("Format", "формат").is_some());
        assert!(score("Heading 1", "хединг").is_some());
        assert!(score("Format", "ащкьфе").is_some(), "typed on the Russian layout");
    }

    #[test]
    fn latin_query_finds_cyrillic_text() {
        assert!(score("заметки.md", "zametki").is_some());
        assert!(score("заметки.md", "pfvtnrb").is_some(), "typed on the US layout");
        assert!(score("заметки.md", "qqq").is_none());
    }

    #[test]
    fn a_match_as_typed_ranks_before_a_variant() {
        let direct = score("format", "format").unwrap();
        let via_layout = score("format", "ащкьфе").unwrap();
        assert!(direct < via_layout);
    }

    #[test]
    fn empty_query_matches_everything() {
        let m = Matcher::new("  ");
        assert!(m.is_empty());
        assert!(m.score("anything").is_some());
    }

    #[test]
    fn key_pairs_are_one_to_one() {
        for (i, a) in KEY_PAIRS.iter().enumerate() {
            for b in &KEY_PAIRS[i + 1..] {
                assert!(a.0 != b.0 && a.1 != b.1, "{a:?} {b:?}");
            }
        }
        assert_eq!(us_keys_as_ru(&ru_keys_as_us("привет")), "привет");
    }
}

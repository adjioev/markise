//! Fuzzy matching shared by Quick Open and the command palette (issue #289).
//!
//! A query matches a candidate when its characters appear in order (a subsequence,
//! case-insensitive, spaces in the query ignored); contiguous runs and early matches score
//! better, an exact match best. A query also matches through Cyrillic: it is tried as typed,
//! transliterated to Latin letters, and re-read as if typed on the other keyboard layout
//! (Russian ЙЦУКЕН ↔ US QWERTY), and a candidate is tried as written and transliterated. So
//! `формат`, `format` and `ащкьфе` all find "Format", and `zametki` finds `заметки.md`.

/// How good a match is; lower is better. Every match as typed ranks before every match found
/// only through a transliterated or re-read spelling; then fewer skipped characters, then a
/// shorter candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Score {
    /// Found only through another spelling of the query or the candidate.
    variant: bool,
    cost: usize,
    length: usize,
}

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
            // a letter that spells as nothing (`ь`) must not turn into a match-all query
            if !v.is_empty() && !variants.contains(&v) {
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

    /// The candidate's score, `None` when it does not match.
    pub fn score(&self, candidate: &str) -> Option<Score> {
        let written = candidate.to_lowercase();
        let length = written.chars().count();
        let score = |variant, cost| Score { variant, cost, length };
        if written == self.exact {
            return Some(score(false, 0));
        }
        if let Some(cost) = subsequence_cost(&written, &self.variants[0]) {
            return Some(score(false, cost));
        }
        let latin = has_cyrillic(&written).then(|| transliterate(&written));
        let spellings = std::iter::once(&written).chain(&latin);
        let cost = spellings
            .flat_map(|text| self.variants.iter().filter_map(|q| subsequence_cost(text, q)))
            .min()?;
        Some(score(true, cost))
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

    fn score(candidate: &str, query: &str) -> Option<Score> {
        Matcher::new(query).score(candidate)
    }

    #[test]
    fn subsequence_unicode_and_order() {
        assert!(score("ქართული.md", "ქრთ").is_some());
        assert!(score("note.md", "xyz").is_none());
        assert!(score("notes.md", "note").unwrap() < score("north-east.md", "note").unwrap());
        assert!(score("Note.md", "note.md").unwrap() < score("Notes.md", "note.md").unwrap());
        assert!(score("Toggle Sidebar", "tog side").is_some());
        let exact = score("My Note.md", "my note.md").unwrap();
        assert!(exact < score("My Notes.md", "my note.md").unwrap());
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
    fn a_letter_that_transliterates_to_nothing_matches_nothing() {
        // Codex review of PR #293: `ь` / `ъ` (and `m`, `]` typed on the Russian layout) became
        // an empty variant that matched every candidate
        assert_eq!(score("notes", "ь"), None);
        assert_eq!(score("notes", "ъ"), None);
        assert_eq!(score("notes", "m"), None);
        assert!(score("mark.md", "ь").is_some(), "the key's US letter still matches");
    }

    #[test]
    fn every_match_as_typed_ranks_before_every_variant_match() {
        // Codex review of PR #293: `note` ranked `ноте.md` above `my-note.md`
        let direct = score("my-note.md", "note").unwrap();
        let transliterated = score("ноте.md", "note").unwrap();
        assert!(direct < transliterated);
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

//! Language tags (BCP 47 `en-US` or POSIX `en_US`), the script a language is written in, and
//! the system language.

use icu_properties::CodePointMapData;
use icu_properties::props::Script;

/// `tag` in a comparable form: lower case, `-` between subtags, no encoding or modifier
/// (`en_US.UTF-8@euro` → `en-us`).
pub fn normalize(tag: &str) -> String {
    let base = tag.split(['.', '@']).next().unwrap_or("");
    base.trim().replace('_', "-").to_ascii_lowercase()
}

/// The primary language subtag of `tag` (`en` for `en-US`), lower case.
pub fn primary(tag: &str) -> String {
    normalize(tag).split('-').next().unwrap_or("").to_string()
}

/// The dictionary of `available` that suits `tag` best: the same tag, else the same language
/// with its "home" region (`de-DE`, `fr-FR`, `en-US`), else the same language's first by name.
pub fn best_match(tag: &str, available: &[String]) -> Option<String> {
    let want = normalize(tag);
    let lang = primary(tag);
    if lang.is_empty() {
        return None;
    }
    if let Some(a) = available.iter().find(|a| normalize(a) == want) {
        return Some(a.clone());
    }
    let mut same: Vec<&String> = available.iter().filter(|a| primary(a) == lang).collect();
    same.sort();
    let home = format!("{lang}-{}", home_region(&lang));
    same.iter()
        .find(|a| normalize(a) == home)
        .or_else(|| same.iter().find(|a| normalize(a) == lang))
        .or(same.first())
        .map(|a| (*a).clone())
}

/// The region a language's main dictionary is usually named after.
fn home_region(lang: &str) -> &str {
    match lang {
        "en" => "us",
        "da" => "dk",
        "sv" => "se",
        "nb" | "nn" => "no",
        "uk" => "ua",
        "el" => "gr",
        "cs" => "cz",
        "ca" => "es",
        "he" => "il",
        "ja" => "jp",
        "ko" => "kr",
        "vi" => "vn",
        "et" => "ee",
        "sl" => "si",
        "ga" => "ie",
        "hy" => "am",
        "ka" => "ge",
        "fa" => "ir",
        "hi" => "in",
        _ => lang,
    }
}

/// The script `tag`'s dictionary is written in: an explicit script subtag (`sr-Latn`), else the
/// language's usual script. `None` for languages written without spaces between words (Chinese,
/// Japanese, Thai, Lao, Khmer, Burmese): those are not checked.
pub fn script_of(tag: &str) -> Option<Script> {
    let norm = normalize(tag);
    for sub in norm.split('-').skip(1) {
        match sub {
            "latn" => return Some(Script::Latin),
            "cyrl" => return Some(Script::Cyrillic),
            "arab" => return Some(Script::Arabic),
            _ => {}
        }
    }
    let s = match primary(tag).as_str() {
        "zh" | "ja" | "th" | "lo" | "km" | "my" | "bo" => return None,
        "ru" | "uk" | "be" | "bg" | "sr" | "mk" | "kk" | "ky" | "mn" | "tg" | "tt" | "ba" | "cv" | "os" | "ab" => {
            Script::Cyrillic
        }
        "el" => Script::Greek,
        "hy" => Script::Armenian,
        "ka" => Script::Georgian,
        "he" | "iw" | "yi" => Script::Hebrew,
        "ar" | "fa" | "ur" | "ps" | "ug" | "sd" => Script::Arabic,
        "hi" | "mr" | "ne" | "sa" => Script::Devanagari,
        "bn" | "as" => Script::Bengali,
        "ta" => Script::Tamil,
        "te" => Script::Telugu,
        "kn" => Script::Kannada,
        "ml" => Script::Malayalam,
        "gu" => Script::Gujarati,
        "pa" => Script::Gurmukhi,
        "si" => Script::Sinhala,
        "am" | "ti" => Script::Ethiopic,
        "ko" => Script::Hangul,
        _ => Script::Latin,
    };
    Some(s)
}

/// The script of a character (`Common`/`Inherited` for punctuation and combining marks).
pub fn script_of_char(c: char) -> Script {
    CodePointMapData::<Script>::new().get(c)
}

/// The script of a word: that of its first character with a script of its own.
pub fn word_script(word: &str) -> Option<Script> {
    word.chars()
        .map(script_of_char)
        .find(|s| !matches!(*s, Script::Common | Script::Inherited | Script::Unknown))
}

/// The system's language (`en-US`), if the platform says.
pub fn system_language() -> Option<String> {
    sys_locale::get_locale()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn tags_are_compared_loosely() {
        assert_eq!(normalize("en_US.UTF-8@euro"), "en-us");
        assert_eq!(primary("pt-BR"), "pt");
        let have = list(&["de_AT", "de_DE", "en_GB", "en_US", "ru"]);
        assert_eq!(best_match("en-GB", &have).as_deref(), Some("en_GB"));
        assert_eq!(best_match("en", &have).as_deref(), Some("en_US"));
        assert_eq!(best_match("de-CH", &have).as_deref(), Some("de_DE"));
        assert_eq!(best_match("ru-RU", &have).as_deref(), Some("ru"));
        assert_eq!(best_match("fr", &have), None);
        assert_eq!(best_match("", &have), None);
    }

    #[test]
    fn languages_have_scripts() {
        assert_eq!(script_of("en-US"), Some(Script::Latin));
        assert_eq!(script_of("ru"), Some(Script::Cyrillic));
        assert_eq!(script_of("sr-Latn"), Some(Script::Latin));
        assert_eq!(script_of("el_GR"), Some(Script::Greek));
        assert_eq!(script_of("ja"), None);
        assert_eq!(word_script("слово"), Some(Script::Cyrillic));
        assert_eq!(word_script("'tis"), Some(Script::Latin));
        assert_eq!(word_script("123"), None);
    }
}

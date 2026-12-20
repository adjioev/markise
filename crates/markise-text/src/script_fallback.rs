//! Per-script fallback families (ADR 0005 §4.6, T6): which installed family draws a script that
//! the document's and the default fonts do not cover, per platform.
//!
//! Used twice: on Linux/FreeBSD the font-folder discovery ([`crate::FontStore`]) registers these
//! families as fontique's script fallbacks (there is no platform fallback API without
//! fontconfig); on every platform the app's parley path loads the first installed family of each
//! row on the theme worker, behind the platform's CJK, symbol and emoji faces. The CJK scripts
//! stay with the app's CJK face there; the rows for them serve Linux discovery.
//!
//! Families are tried in order; the first installed one wins. Han unification by locale is not
//! applied yet (documents carry no language): Han text gets the Simplified Chinese face first.
//! The tables are preferences, not the limit: the app also picks an installed family by cmap
//! coverage of [`SCRIPT_SAMPLES`] for any script the default faces and these rows leave
//! uncovered (PR #282: Korean and Georgian were missing from the macOS table).

/// Fallback families of one script.
#[derive(Clone, Copy, Debug)]
pub struct ScriptFallback {
    /// ISO 15924 script code (`Thai`, `Deva`, …).
    pub script: [u8; 4],
    /// Family names in order of preference.
    pub families: &'static [&'static str],
}

const fn row(script: &[u8; 4], families: &'static [&'static str]) -> ScriptFallback {
    ScriptFallback {
        script: *script,
        families,
    }
}

/// Scripts the app's CJK face may provide: the app skips these rows when that face covers the
/// script's sample (Hiragino Sans GB and Microsoft YaHei have no Hangul, Noto Sans CJK has).
pub const CJK_SCRIPTS: [[u8; 4]; 4] = [*b"Hani", *b"Hira", *b"Kana", *b"Hang"];

/// A few letters of each script (core block), for picking a fallback family by coverage. At
/// most 64 rows (a coverage bit mask per face).
pub const SCRIPT_SAMPLES: &[([u8; 4], &str)] = &[
    (*b"Cyrl", "Рус"),
    (*b"Grek", "Ελλη"),
    (*b"Armn", "Հայե"),
    (*b"Geor", "ქართ"),
    (*b"Hebr", "עבר"),
    (*b"Arab", "عرب"),
    (*b"Syrc", "ܣܘܪ"),
    (*b"Thaa", "ދިވެ"),
    (*b"Nkoo", "ߒߞߏ"),
    (*b"Deva", "कखग"),
    (*b"Beng", "কখগ"),
    (*b"Guru", "ਕਖਗ"),
    (*b"Gujr", "કખગ"),
    (*b"Orya", "କଖଗ"),
    (*b"Taml", "கஙச"),
    (*b"Telu", "కఖగ"),
    (*b"Knda", "ಕಖಗ"),
    (*b"Mlym", "കഖഗ"),
    (*b"Sinh", "කඛග"),
    (*b"Thai", "ไทย"),
    (*b"Laoo", "ກຂຄ"),
    (*b"Tibt", "ཀཁག"),
    (*b"Mymr", "ကခဂ"),
    (*b"Khmr", "កខគ"),
    (*b"Ethi", "ሀለሐ"),
    (*b"Cher", "ᎣᏏᏲ"),
    (*b"Cans", "ᐊᐃᐅ"),
    (*b"Mong", "ᠮᠣᠩ"),
    (*b"Tfng", "ⵜⴰⵎ"),
    (*b"Vaii", "ꕙꔤꕮ"),
    (*b"Yiii", "ꆈꌠꁱ"),
    (*b"Java", "ꦗꦮꦲ"),
    (*b"Bali", "ᬩᬮᬳ"),
    (*b"Copt", "ⲁⲃⲅ"),
    (*b"Hang", "한국어"),
    (*b"Hani", "汉字"),
    (*b"Hira", "ひらが"),
    (*b"Kana", "カタカ"),
    (*b"Bopo", "ㄅㄆㄇ"),
];

/// Linux and FreeBSD: Noto first (most distributions), then common distribution fonts.
const LINUX: &[ScriptFallback] = &[
    row(b"Arab", &["Noto Sans Arabic", "Noto Naskh Arabic", "DejaVu Sans"]),
    row(b"Hebr", &["Noto Sans Hebrew", "DejaVu Sans"]),
    row(
        b"Thai",
        &["Noto Sans Thai", "Noto Sans Thai Looped", "Loma", "Garuda", "Norasi"],
    ),
    row(b"Laoo", &["Noto Sans Lao", "Phetsarath OT"]),
    row(b"Khmr", &["Noto Sans Khmer", "Khmer OS"]),
    row(b"Mymr", &["Noto Sans Myanmar", "Padauk"]),
    row(b"Deva", &["Noto Sans Devanagari", "Lohit Devanagari", "FreeSans"]),
    row(b"Beng", &["Noto Sans Bengali", "Lohit Bengali"]),
    row(b"Guru", &["Noto Sans Gurmukhi", "Lohit Gurmukhi"]),
    row(b"Gujr", &["Noto Sans Gujarati", "Lohit Gujarati"]),
    row(b"Orya", &["Noto Sans Oriya", "Lohit Odia"]),
    row(b"Taml", &["Noto Sans Tamil", "Lohit Tamil"]),
    row(b"Telu", &["Noto Sans Telugu", "Lohit Telugu"]),
    row(b"Knda", &["Noto Sans Kannada", "Lohit Kannada"]),
    row(b"Mlym", &["Noto Sans Malayalam", "Lohit Malayalam"]),
    row(b"Sinh", &["Noto Sans Sinhala", "LKLUG"]),
    row(b"Tibt", &["Noto Serif Tibetan", "Jomolhari"]),
    row(b"Geor", &["Noto Sans Georgian", "DejaVu Sans"]),
    row(b"Armn", &["Noto Sans Armenian", "DejaVu Sans"]),
    row(b"Ethi", &["Noto Sans Ethiopic", "Abyssinica SIL"]),
    row(
        b"Hani",
        &[
            "Noto Sans CJK SC",
            "Noto Sans CJK JP",
            "WenQuanYi Micro Hei",
            "WenQuanYi Zen Hei",
            "Droid Sans Fallback",
        ],
    ),
    row(
        b"Hira",
        &["Noto Sans CJK JP", "IPAGothic", "VL Gothic", "Droid Sans Fallback"],
    ),
    row(
        b"Kana",
        &["Noto Sans CJK JP", "IPAGothic", "VL Gothic", "Droid Sans Fallback"],
    ),
    row(
        b"Hang",
        &["Noto Sans CJK KR", "NanumGothic", "UnDotum", "Droid Sans Fallback"],
    ),
];

/// macOS: the system's own faces.
const MACOS: &[ScriptFallback] = &[
    row(b"Arab", &["Geeza Pro", "SF Arabic", "Arial"]),
    row(b"Hebr", &["Arial Hebrew", "SF Hebrew", "Lucida Grande"]),
    row(b"Thai", &["Thonburi", "Ayuthaya", "Sathu"]),
    row(b"Laoo", &["Lao Sangam MN", "Lao MN"]),
    row(b"Khmr", &["Khmer Sangam MN", "Khmer MN"]),
    row(b"Mymr", &["Myanmar Sangam MN", "Myanmar MN"]),
    row(
        b"Deva",
        &["Kohinoor Devanagari", "Devanagari Sangam MN", "ITF Devanagari"],
    ),
    row(b"Beng", &["Kohinoor Bangla", "Bangla Sangam MN"]),
    row(b"Guru", &["Gurmukhi Sangam MN", "Gurmukhi MN"]),
    row(b"Gujr", &["Kohinoor Gujarati", "Gujarati Sangam MN"]),
    row(b"Orya", &["Oriya Sangam MN"]),
    row(b"Taml", &["Tamil Sangam MN", "Tamil MN"]),
    row(b"Telu", &["Kohinoor Telugu", "Telugu Sangam MN"]),
    row(b"Knda", &["Kannada Sangam MN"]),
    row(b"Mlym", &["Malayalam Sangam MN"]),
    row(b"Sinh", &["Sinhala Sangam MN"]),
    row(b"Tibt", &["Kailasa"]),
    row(b"Geor", &["Helvetica Neue", "Helvetica"]),
    row(b"Armn", &["Noto Sans Armenian", "Mshtakan"]),
    row(b"Ethi", &["Kefa"]),
    row(b"Hang", &["Apple SD Gothic Neo", "AppleGothic", "AppleMyungjo"]),
];

/// Windows 10 and 11.
const WINDOWS: &[ScriptFallback] = &[
    row(b"Arab", &["Segoe UI", "Arial", "Tahoma"]),
    row(b"Hebr", &["Segoe UI", "Arial"]),
    row(b"Thai", &["Leelawadee UI", "Tahoma"]),
    row(b"Laoo", &["Leelawadee UI", "Lao UI"]),
    row(b"Khmr", &["Leelawadee UI", "Khmer UI"]),
    row(b"Mymr", &["Myanmar Text"]),
    row(b"Deva", &["Nirmala UI", "Mangal"]),
    row(b"Beng", &["Nirmala UI", "Vrinda"]),
    row(b"Guru", &["Nirmala UI", "Raavi"]),
    row(b"Gujr", &["Nirmala UI", "Shruti"]),
    row(b"Orya", &["Nirmala UI", "Kalinga"]),
    row(b"Taml", &["Nirmala UI", "Latha"]),
    row(b"Telu", &["Nirmala UI", "Gautami"]),
    row(b"Knda", &["Nirmala UI", "Tunga"]),
    row(b"Mlym", &["Nirmala UI", "Kartika"]),
    row(b"Sinh", &["Nirmala UI", "Iskoola Pota"]),
    row(b"Tibt", &["Microsoft Himalaya"]),
    row(b"Geor", &["Segoe UI", "Sylfaen"]),
    row(b"Armn", &["Segoe UI", "Sylfaen"]),
    row(b"Ethi", &["Ebrima", "Nyala"]),
    row(b"Hang", &["Malgun Gothic", "Gulim", "Batang"]),
];

/// The table of the platform this build runs on (macOS, Windows, otherwise the Linux table).
pub fn platform_table() -> &'static [ScriptFallback] {
    if cfg!(target_os = "macos") {
        MACOS
    } else if cfg!(windows) {
        WINDOWS
    } else {
        LINUX
    }
}

/// The Linux/FreeBSD table (also for tests on other platforms).
pub fn linux_table() -> &'static [ScriptFallback] {
    LINUX
}

/// Every platform's table, for tests: (name, table).
pub fn all_tables() -> [(&'static str, &'static [ScriptFallback]); 3] {
    [("linux", LINUX), ("macos", MACOS), ("windows", WINDOWS)]
}

/// Linux/FreeBSD generic families (CSS `serif`, `monospace`, …), in order of preference; the
/// sans-serif list also serves `system-ui`.
pub const LINUX_SANS: &[&str] = &["DejaVu Sans", "Noto Sans", "Liberation Sans", "Cantarell", "Ubuntu"];
pub const LINUX_SERIF: &[&str] = &["DejaVu Serif", "Noto Serif", "Liberation Serif"];
pub const LINUX_MONO: &[&str] = &["DejaVu Sans Mono", "Noto Sans Mono", "Liberation Mono", "Ubuntu Mono"];
pub const LINUX_EMOJI: &[&str] = &["Noto Color Emoji", "Twemoji", "Noto Emoji"];
pub const LINUX_MATH: &[&str] = &["Noto Sans Math", "STIX Two Math", "DejaVu Math TeX Gyre"];

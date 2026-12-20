//! Subscript and superscript yield to every other inline construct (issue #283): switching them
//! on only ever wraps plain text, it never changes how the rest of the text reads.

use markise_md::inline::{Inline, InlineContext, InlineKind, parse_inlines, plain_text};
use markise_md::{ParseOptions, Span};
use proptest::prelude::*;

fn options(scripts: bool) -> ParseOptions {
    ParseOptions {
        subscript: scripts,
        superscript: scripts,
        ..ParseOptions::default()
    }
}

fn parse(text: &str, scripts: bool) -> Vec<Inline> {
    parse_inlines(text, &options(scripts), &InlineContext::default())
}

/// Appends text, merging it with the text before it.
fn push_text(out: &mut Vec<Inline>, span: Span) {
    if let Some(last) = out.last_mut()
        && last.kind == InlineKind::Text
        && last.span.end == span.start
    {
        last.span.end = span.end;
        return;
    }
    out.push(Inline {
        kind: InlineKind::Text,
        span,
        children: Vec::new(),
    });
}

/// `\^` and escaped whitespace: escapes only with the scripts on.
fn is_script_escape(source: &str) -> bool {
    let escaped = source.strip_prefix('\\').and_then(|s| s.chars().next());
    escaped.is_some_and(|c| c == '^' || (c != '\n' && c.is_whitespace()))
}

/// `nodes` with every script (and the escapes only scripts know) turned back into plain text.
fn without_scripts(text: &str, nodes: &[Inline], out: &mut Vec<Inline>) {
    for n in nodes {
        let script_escape = n.kind == InlineKind::Escape && is_script_escape(n.span.slice(text));
        match n.kind {
            InlineKind::Sub | InlineKind::Sup => {
                push_text(out, Span::new(n.span.start, n.span.start + 1));
                without_scripts(text, &n.children, out);
                push_text(out, Span::new(n.span.end - 1, n.span.end));
            }
            InlineKind::Text => push_text(out, n.span),
            _ if script_escape => push_text(out, n.span),
            _ => {
                let mut children = Vec::new();
                without_scripts(text, &n.children, &mut children);
                out.push(Inline {
                    kind: n.kind.clone(),
                    span: n.span,
                    children,
                });
            }
        }
    }
}

/// Everything but the scripts reads as it does with the scripts switched off.
fn assert_yields(text: &str) {
    let mut on = Vec::new();
    without_scripts(text, &parse(text, true), &mut on);
    let mut off = Vec::new();
    without_scripts(text, &parse(text, false), &mut off);
    assert_eq!(on, off, "scripts changed another construct in {text:?}");
}

fn scripts_in<'a>(text: &'a str, nodes: &[Inline], out: &mut Vec<&'a str>) {
    for n in nodes {
        if matches!(n.kind, InlineKind::Sub | InlineKind::Sup) {
            out.push(n.span.slice(text));
        }
        scripts_in(text, &n.children, out);
    }
}

/// The sources of the scripts in `text`.
fn scripts(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    scripts_in(text, &parse(text, true), &mut out);
    out
}

#[test]
fn scripts_never_pair_into_a_review_mark() {
    for text in [
        "~5{>>~10 internal only<<}",
        "~5{++~10++}",
        "~5{--~10--}",
        "~5{==~10==}",
        "~5{~~~10~>x~~}",
        "x^5{>>^10 internal only<<}",
    ] {
        assert_yields(text);
        assert!(scripts(text).is_empty(), "{text}");
    }
    assert_eq!(scripts("{++H~2~O++}"), ["~2~"]);
}

#[test]
fn scripts_never_split_a_bare_url() {
    for text in [
        "https://example.org/~alice/~draft",
        "www.example.org/~alice/~draft",
        "see https://example.org/a^b^c now",
        "~(https://example.org/~alice",
    ] {
        assert_yields(text);
        assert!(scripts(text).is_empty(), "{text}");
    }
    assert_eq!(scripts("H~2~O https://example.org/~a/~b x^2^"), ["~2~", "^2^"]);
}

#[test]
fn scripts_never_pair_into_a_link_or_autolink() {
    for text in [
        "~[user](https://example.org/~alice)",
        "~<https://example.org/~x>",
        "~![a](b~c.png)",
        "~[[note~x]]",
        "~<b title=\"a~b\">",
    ] {
        assert_yields(text);
        assert!(scripts(text).is_empty(), "{text}");
    }
    assert_eq!(scripts("[H~2~O](https://example.org/~a~)"), ["~2~"]);
}

#[test]
fn scripts_never_pair_into_latex_math() {
    for text in [
        r"~5\(x~y\)",
        r"~5\[x~y\]",
        r"a^5\(x^y\)",
        "~5$x~y$",
        "~5$$x~y$$",
        "~5`x~y`",
    ] {
        assert_yields(text);
    }
    for text in [r"~5\(x~y\)", r"a^5\(x^y\)", "~5$x~y$", "~5`x~y`"] {
        assert!(scripts(text).is_empty(), "{text}");
    }
}

#[test]
fn scripts_never_cross_strike_or_emphasis() {
    for text in [
        "~~x^2~~+y^2",
        "**x^2**+y^2",
        "*x^2*+y^2",
        "==x^2==+y^2",
        "x^2**a^b**",
        "~~old~>new~~",
    ] {
        assert_yields(text);
        assert!(scripts(text).is_empty(), "{text}");
    }
    assert_eq!(scripts("~~H~2~O~~ **x^2^**"), ["~2~", "^2^"]);
}

/// Codex round 2 on #284: an inline HTML element is a unit.
#[test]
fn scripts_never_cross_an_html_element() {
    for text in [
        "Press <kbd>^</kbd>+<kbd>^</kbd>",
        "<kbd>~</kbd>a~",
        "~a<kbd>~</kbd>",
        "~a<b>c~d</b>",
        "~a*<b>c*~d</b>",
        "~a</b>c~",
        "^a<i><b>c</i></b>^",
    ] {
        assert_yields(text);
        assert!(scripts(text).is_empty(), "{text}");
    }
    for text in [
        "x^a<kbd>b</kbd>^",
        "x^<span class=\"a b\">c</span>^",
        "x^<I>a</i>^",
        "x^a<br>b<img src=\"c d\"/>^",
    ] {
        assert_eq!(scripts(text), [&text[1..]]);
    }
    assert_eq!(scripts("<kbd>x^2^</kbd> H~2~<b>O</b>"), ["^2^", "~2~"]);
}

/// Codex round 2 on #284 (R4.3.1): any whitespace blocks a script unless it is escaped, at
/// every level of the content.
#[test]
fn only_escaped_whitespace_fits_in_a_script() {
    for c in [' ', '\t', '\u{a0}', '\u{2009}', '\u{202f}', '\u{3000}'] {
        for text in [
            format!("x~a{c}b~"),
            format!("x~**a{c}b**~"),
            format!("x~[a{c}b](c)~"),
            format!("x~`a\\{c}b`~"),
        ] {
            assert!(scripts(&text).is_empty(), "{text:?}");
            assert_yields(&text);
        }
        for text in [
            format!("x~a\\{c}b~"),
            format!("x~**a\\{c}b**~"),
            format!("x~***a\\{c}b***~"),
            format!("x~[a\\{c}b](c)~"),
        ] {
            assert_eq!(scripts(&text), [&text[1..]]);
            assert_yields(&text);
            let shown = plain_text(&text, &parse(&text, true));
            assert_eq!(shown, format!("xa{c}b"), "no backslash left: {text:?}");
        }
    }
}

#[test]
fn script_only_escapes_do_not_change_links() {
    assert_yields(r"https://example.org/\^a [b](c\^d) \^e");
}

/// The pairs that still read as scripts although they may not be meant as such.
#[test]
fn plain_text_pairs_are_scripts() {
    assert_eq!(scripts("^_^"), ["^_^"]);
    assert_eq!(scripts("~/notes/file~"), ["~/notes/file~"]);
    assert_eq!(scripts("x^2+y^2"), ["^2+y^"]);
    assert!(scripts("2^10 and ~/notes and para ^block-id").is_empty());
}

fn tags_in<'a>(text: &'a str, nodes: &[Inline], out: &mut Vec<&'a str>) {
    for n in nodes {
        if n.kind == InlineKind::Tag {
            out.push(n.span.slice(text));
        }
        tags_in(text, &n.children, out);
    }
}

/// The sources of the `#tags` in `text`, with the scripts on or off.
fn tags(text: &str, scripts: bool) -> Vec<&str> {
    let mut out = Vec::new();
    tags_in(text, &parse(text, scripts), &mut out);
    out
}

/// ADR 0027: a tag is a construct of its own. Scripts may enclose a whole tag, never cut one,
/// and the tags read the same with the scripts on or off.
#[test]
fn scripts_never_cut_a_tag() {
    for text in [
        "#tag~x~",
        "#tag^2^",
        "~#tag~",
        "^(#tag)^",
        "x~y #tag~z",
        "#a^b #c^d",
        "H~2~O #chem/water x^2^",
    ] {
        assert_yields(text);
        assert_eq!(tags(text, true), tags(text, false), "{text}");
    }
    assert_eq!(scripts("^(#tag)^"), ["^(#tag)^"]);
    assert_eq!(tags("^(#tag)^", true), ["#tag"]);
    assert_eq!(scripts("#tag~x~ and #tag^2^"), ["~x~", "^2^"]);
    assert_eq!(tags("#tag~x~ and #tag^2^", true), ["#tag", "#tag"]);
    assert!(scripts("x~y #tag~z").is_empty(), "whitespace ends a script");
}

fn fragment() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "~",
        "^",
        "#",
        "#t",
        "~~",
        "a",
        "2",
        " ",
        "\\",
        "`",
        "$",
        "\\(",
        "\\)",
        "\\[",
        "\\]",
        "*",
        "**",
        "_",
        "==",
        "[",
        "]",
        "(",
        ")",
        "[[",
        "]]",
        "<",
        ">",
        "{>>",
        "<<}",
        "{~~",
        "~>",
        "~~}",
        "{++",
        "++}",
        "https://e.org/",
        "www.e.org/",
        "![",
        "[^1]",
        "</b>",
        "<br>",
        "\u{a0}",
        "&amp;",
        ":smile:",
        "<b>",
        "\n",
    ])
}

proptest! {
    #[test]
    fn scripts_yield_to_everything(parts in prop::collection::vec(fragment(), 0..24)) {
        assert_yields(&parts.concat());
    }
}

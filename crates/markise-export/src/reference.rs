//! HTML fragments in the conventions of the CommonMark reference renderer (`cmark`), and of its
//! GFM fork for [`Flavor::Gfm`]: no page, no stylesheet, no classes or heading ids, code as
//! `<pre><code class="language-x">` without highlighting, `<br />`, `<hr />`, attributes in
//! the reference order. `markise-cli html --commonmark` / `--gfm` write this.
//!
//! Parse the document with [`markise_md::ParseOptions::commonmark`] or
//! [`markise_md::ParseOptions::gfm`]: this module writes what the parser found. A construct of
//! another dialect (math, wikilinks, …) that a document parsed with other options contains is
//! written as its source text.
//!
//! Raw HTML and URLs follow the reference's safe mode unless [`ReferenceOptions::trusted`]:
//! raw HTML becomes `<!-- raw HTML omitted -->` and a `javascript:`, `vbscript:`, `file:` or
//! non-image `data:` URL becomes an empty attribute. Trusted output keeps both, as
//! `cmark --unsafe` does.

use std::cell::Cell;
use std::fmt::Write as _;

use markise_md::inline::{
    Inline, InlineContext, InlineKind, decode_entity, decode_refs, parse_inlines_shared_budget, unescape,
};
use markise_md::{Align, Block, BlockKind, Document};

/// Which reference renderer's conventions to follow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Flavor {
    /// CommonMark 0.31.2 (`cmark`).
    #[default]
    CommonMark,
    /// GitHub Flavored Markdown (`cmark-gfm` with the table, strikethrough, autolink and
    /// tasklist extensions): tables and task list items as that renderer writes them.
    Gfm,
}

/// Settings of [`render_reference`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReferenceOptions {
    pub flavor: Flavor,
    /// Keep raw HTML and every URL scheme (`cmark --unsafe`).
    pub trusted: bool,
}

/// What raw HTML becomes in safe mode.
const RAW_HTML_OMITTED: &str = "<!-- raw HTML omitted -->";

/// Media types of the `data:` URLs safe mode keeps (images only). The type must end there
/// (`;` or `,` follows); the reference renderer only compares the prefix, so it also keeps
/// `data:image/pngfoo,…`, which this does not.
const SAFE_DATA_TYPES: [&str; 4] = ["image/png", "image/gif", "image/jpeg", "image/webp"];

/// Bytes of reference definitions a whole document may copy into its links (each reference
/// link copies its definition's destination and title), at least; a document larger than this
/// may copy its own size. References past the budget are written as text, so a long
/// definition used thousands of times cannot exhaust memory.
pub const REF_COPY_BUDGET: usize = 64 << 20;

/// Why [`render_reference_limited`] wrote nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReferenceTooLarge {
    /// Bytes written when the limit was passed: the whole output is at least this large.
    pub at_least: u64,
}

/// URL schemes safe mode removes.
const DANGEROUS_SCHEMES: [&str; 3] = ["javascript:", "vbscript:", "file:"];

/// `doc` as an HTML fragment in the reference renderer's conventions.
pub fn render_reference(doc: &Document, opts: &ReferenceOptions) -> String {
    render_reference_up_to(doc, opts, None).unwrap_or_default()
}

/// [`render_reference`], unless the output passes `limit` bytes: rendering stops as soon as
/// it does (checked after every block and inline node, at any depth), so memory stays near
/// `limit` plus one node's output.
pub fn render_reference_limited(
    doc: &Document,
    opts: &ReferenceOptions,
    limit: u64,
) -> Result<String, ReferenceTooLarge> {
    render_reference_up_to(doc, opts, Some(limit))
}

fn render_reference_up_to(
    doc: &Document,
    opts: &ReferenceOptions,
    limit: Option<u64>,
) -> Result<String, ReferenceTooLarge> {
    let mut r = Renderer {
        text: doc.text(),
        doc,
        inline_ctx: InlineContext {
            link_defs: doc.link_defs(),
            footnotes: Default::default(),
        },
        opts: *opts,
        out: String::with_capacity(doc.text().len() * 5 / 4),
        ref_budget: Cell::new(REF_COPY_BUDGET.max(doc.text().len())),
        limit: limit.unwrap_or(u64::MAX),
        over: Cell::new(false),
    };
    let tree = doc.export_tree();
    let blocks = tree.as_deref().unwrap_or_else(|| doc.blocks());
    for b in blocks {
        r.block(b, false);
        if r.over.get() {
            break;
        }
    }
    if r.over.get() {
        return Err(ReferenceTooLarge {
            at_least: r.out.len() as u64,
        });
    }
    Ok(r.out)
}

struct Renderer<'a> {
    doc: &'a Document,
    text: &'a str,
    inline_ctx: InlineContext,
    opts: ReferenceOptions,
    out: String,
    /// Reference-definition bytes the rest of the document may still copy.
    ref_budget: Cell<usize>,
    /// Output size limit (`u64::MAX`: none).
    limit: u64,
    /// The output passed `limit`: nothing more is written.
    over: Cell<bool>,
}

impl Renderer<'_> {
    /// `true` once `out` (the whole output so far) is past the limit; from then on every
    /// writer stops.
    fn past_limit(&self, out: &str) -> bool {
        if out.len() as u64 > self.limit {
            self.over.set(true);
        }
        self.over.get()
    }

    /// A line break unless the output is empty or already ends with one (the reference's `cr`).
    fn cr(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
    }

    fn gfm(&self) -> bool {
        self.opts.flavor == Flavor::Gfm
    }

    /// `tight`: the block is a direct child of an item of a tight list.
    fn block(&mut self, b: &Block, tight: bool) {
        if self.past_limit(&self.out) {
            return;
        }
        match &b.kind {
            BlockKind::Paragraph => self.paragraph(b, tight),
            BlockKind::Heading { level, .. } => {
                self.cr();
                let _ = write!(self.out, "<h{level}>");
                self.inline_content(&b.content(self.text));
                let _ = writeln!(self.out, "</h{level}>");
            }
            BlockKind::ThematicBreak => {
                self.cr();
                self.out.push_str("<hr />\n");
            }
            BlockKind::FencedCode { info, .. } => {
                let info = info_text(info.slice(self.text));
                let lang = info.split(is_info_space).next().unwrap_or("");
                self.code(lang, b);
            }
            BlockKind::IndentedCode => self.code("", b),
            BlockKind::MathBlock { .. } => self.code("math", b),
            BlockKind::HtmlBlock => self.html_block(b),
            BlockKind::BlockQuote { .. } => {
                self.cr();
                self.out.push_str("<blockquote>\n");
                self.children(b, false);
                self.cr();
                self.out.push_str("</blockquote>\n");
            }
            BlockKind::List {
                ordered, start, tight, ..
            } => self.list(b, *ordered, *start, *tight),
            BlockKind::ListItem { .. } => self.list_item(b, tight),
            BlockKind::Table { aligns } => self.table(b, aligns),
            // a fenced directive's content is written as if the markers were not there
            BlockKind::Directive { .. } => self.children(b, false),
            BlockKind::FrontMatter { .. }
            | BlockKind::LinkRefDef { .. }
            | BlockKind::Toc
            | BlockKind::FootnoteDef { .. }
            | BlockKind::DirectiveOpen { .. }
            | BlockKind::DirectiveClose { .. } => {}
        }
    }

    fn children(&mut self, b: &Block, tight: bool) {
        for c in &b.children {
            self.block(c, tight);
        }
    }

    fn paragraph(&mut self, b: &Block, tight: bool) {
        let content = b.content(self.text);
        if tight {
            self.inline_content(&content);
            return;
        }
        self.cr();
        self.out.push_str("<p>");
        self.inline_content(&content);
        self.out.push_str("</p>\n");
    }

    fn code(&mut self, lang: &str, b: &Block) {
        self.cr();
        if lang.is_empty() {
            self.out.push_str("<pre><code>");
        } else {
            self.out.push_str("<pre><code class=\"language-");
            escape_html(lang, &mut self.out);
            self.out.push_str("\">");
        }
        for l in &b.lines {
            escape_html(l.slice(self.text), &mut self.out);
            self.out.push('\n');
        }
        self.out.push_str("</code></pre>\n");
    }

    fn html_block(&mut self, b: &Block) {
        self.cr();
        if self.opts.trusted {
            let raw = b.content(self.text);
            self.out.push_str(&raw);
        } else {
            self.out.push_str(RAW_HTML_OMITTED);
        }
        self.cr();
    }

    fn list(&mut self, b: &Block, ordered: bool, start: u64, tight: bool) {
        self.cr();
        match (ordered, start) {
            (false, _) => self.out.push_str("<ul>\n"),
            (true, 1) => self.out.push_str("<ol>\n"),
            (true, n) => {
                let _ = writeln!(self.out, "<ol start=\"{n}\">");
            }
        }
        for item in &b.children {
            self.list_item(item, tight);
        }
        self.out.push_str(if ordered { "</ol>\n" } else { "</ul>\n" });
    }

    fn list_item(&mut self, item: &Block, tight: bool) {
        self.cr();
        self.out.push_str("<li>");
        if let BlockKind::ListItem {
            task: Some((checked, _)),
            ..
        } = item.kind
            && self.gfm()
        {
            let state = if checked { "checked=\"\" " } else { "" };
            let _ = write!(self.out, "<input type=\"checkbox\" {state}disabled=\"\" /> ");
        }
        self.children(item, tight);
        self.out.push_str("</li>\n");
    }

    fn table(&mut self, b: &Block, aligns: &[Align]) {
        let rules = markise_md::table::CellRules::of(self.doc.options());
        let rows = markise_md::table::cell_spans(self.text, b, rules);
        self.cr();
        self.out.push_str("<table>\n<thead>\n");
        for (ri, row) in rows.iter().enumerate() {
            if ri == 1 {
                self.out.push_str("<tbody>\n");
            }
            let tag = if ri == 0 { "th" } else { "td" };
            self.out.push_str("<tr>\n");
            for (ci, align) in aligns.iter().enumerate() {
                let attr = match align {
                    Align::None => "",
                    Align::Left => " align=\"left\"",
                    Align::Center => " align=\"center\"",
                    Align::Right => " align=\"right\"",
                };
                // GFM: `\|` is unescaped before inline parsing (also inside code spans)
                let cell = row
                    .get(ci)
                    .map(|s| s.slice(self.text))
                    .unwrap_or("")
                    .replace("\\|", "|");
                let _ = write!(self.out, "<{tag}{attr}>");
                self.inline_content(&cell);
                let _ = writeln!(self.out, "</{tag}>");
            }
            self.out.push_str("</tr>\n");
            if ri == 0 {
                self.out.push_str("</thead>\n");
            }
        }
        if rows.len() > 1 {
            self.out.push_str("</tbody>\n");
        }
        self.out.push_str("</table>\n");
    }

    fn inline_content(&mut self, content: &str) {
        let opts = self.doc.options();
        let nodes = parse_inlines_shared_budget(content, opts, &self.inline_ctx, &self.ref_budget);
        let mut out = std::mem::take(&mut self.out);
        self.inlines(content, &nodes, &mut out);
        self.out = out;
    }

    fn inlines(&self, s: &str, nodes: &[Inline], out: &mut String) {
        for n in nodes {
            if self.past_limit(out) {
                return;
            }
            self.inline(s, n, out);
        }
    }

    fn wrap(&self, tag: &str, s: &str, n: &Inline, out: &mut String) {
        let _ = write!(out, "<{tag}>");
        self.inlines(s, &n.children, out);
        let _ = write!(out, "</{tag}>");
    }

    fn inline(&self, s: &str, n: &Inline, out: &mut String) {
        match &n.kind {
            InlineKind::Text => escape_html(n.span.slice(s), out),
            InlineKind::Escape => escape_html(&s[n.span.start + 1..n.span.end], out),
            InlineKind::Entity => escape_html(&decode_entity(n.span.slice(s)), out),
            InlineKind::Code { content } => {
                out.push_str("<code>");
                escape_html(&code_span_text(content.slice(s)), out);
                out.push_str("</code>");
            }
            InlineKind::SoftBreak => out.push('\n'),
            InlineKind::HardBreak => out.push_str("<br />\n"),
            InlineKind::Emph => self.wrap("em", s, n, out),
            InlineKind::Strong => self.wrap("strong", s, n, out),
            InlineKind::Strike => self.wrap("del", s, n, out),
            InlineKind::Link { dest, title, .. } => {
                out.push_str("<a href=\"");
                self.href(&decode_refs(dest), out);
                out.push('"');
                title_attr(title.as_deref(), out);
                out.push('>');
                self.inlines(s, &n.children, out);
                out.push_str("</a>");
            }
            InlineKind::Image { dest, title, .. } => {
                out.push_str("<img src=\"");
                self.href(&decode_refs(dest), out);
                out.push_str("\" alt=\"");
                alt_text(s, &n.children, out);
                out.push('"');
                title_attr(title.as_deref(), out);
                out.push_str(" />");
            }
            InlineKind::Autolink { url, email } => {
                let href = if *email { format!("mailto:{url}") } else { url.clone() };
                self.link_to(&href, url, out);
            }
            InlineKind::BareUrl { url } => self.link_to(url, n.span.slice(s), out),
            InlineKind::Html if self.opts.trusted => out.push_str(n.span.slice(s)),
            InlineKind::Html => out.push_str(RAW_HTML_OMITTED),
            // other dialects' constructs (not produced by the CommonMark / GFM options)
            InlineKind::Highlight
            | InlineKind::Sub
            | InlineKind::Sup
            | InlineKind::Tag
            | InlineKind::Math { .. }
            | InlineKind::FootnoteRef { .. }
            | InlineKind::Emoji { .. }
            | InlineKind::WikiLink { .. }
            | InlineKind::Critic { .. } => escape_html(n.span.slice(s), out),
        }
    }

    fn link_to(&self, href: &str, label: &str, out: &mut String) {
        out.push_str("<a href=\"");
        self.href(href, out);
        out.push_str("\">");
        escape_html(label, out);
        out.push_str("</a>");
    }

    /// An `href` / `src` value: empty for a dangerous URL in safe mode.
    fn href(&self, url: &str, out: &mut String) {
        if self.opts.trusted || !dangerous_url(url) {
            escape_href(url, out);
        }
    }
}

/// A code span's text: line endings as spaces, one space stripped from both ends when both
/// ends have one and it is not all spaces (CommonMark 6.1).
fn code_span_text(raw: &str) -> String {
    let c = raw.replace("\r\n", " ").replace(['\n', '\r'], " ");
    let strip = c.len() >= 2 && c.starts_with(' ') && c.ends_with(' ') && !c.trim_matches(' ').is_empty();
    if strip { c[1..c.len() - 1].to_string() } else { c }
}

fn title_attr(title: Option<&str>, out: &mut String) {
    if let Some(t) = title {
        out.push_str(" title=\"");
        escape_html(&decode_refs(t), out);
        out.push('"');
    }
}

/// An image description as the reference writes `alt`: the text of every node, raw HTML
/// included, without tags; line breaks as spaces.
fn alt_text(s: &str, nodes: &[Inline], out: &mut String) {
    for n in nodes {
        match &n.kind {
            InlineKind::Text | InlineKind::Html | InlineKind::BareUrl { .. } => escape_html(n.span.slice(s), out),
            InlineKind::Escape => escape_html(&s[n.span.start + 1..n.span.end], out),
            InlineKind::Entity => escape_html(&decode_entity(n.span.slice(s)), out),
            InlineKind::Code { content } => escape_html(&code_span_text(content.slice(s)), out),
            InlineKind::SoftBreak | InlineKind::HardBreak => out.push(' '),
            InlineKind::Autolink { url, .. } => escape_html(url, out),
            _ if n.children.is_empty() => escape_html(n.span.slice(s), out),
            _ => alt_text(s, &n.children, out),
        }
    }
}

/// Text and attribute escaping of the reference renderer: `&`, `<`, `>` and `"` only.
pub fn escape_html(s: &str, out: &mut String) {
    let mut last = 0;
    for (i, b) in s.bytes().enumerate() {
        let rep = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            _ => continue,
        };
        out.push_str(&s[last..i]);
        out.push_str(rep);
        last = i + 1;
    }
    out.push_str(&s[last..]);
}

/// Bytes an `href` keeps as they are (the reference's URL-safe set); `&` and `'` become
/// entities, every other byte `%XX`. An existing `%XX` is kept.
fn href_safe(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-_.+!*(),%#@?=;:/$~".contains(&b)
}

/// A URL as the reference writes it in an attribute.
pub fn escape_href(url: &str, out: &mut String) {
    for b in url.bytes() {
        match b {
            b'&' => out.push_str("&amp;"),
            b'\'' => out.push_str("&#x27;"),
            b if href_safe(b) => out.push(b as char),
            b => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
}

/// A URL safe mode removes: `javascript:`, `vbscript:`, `file:`, or `data:` that is not a
/// PNG, GIF, JPEG or WebP image (ASCII case-insensitive).
fn dangerous_url(url: &str) -> bool {
    let starts = |p: &str| url.len() >= p.len() && url.as_bytes()[..p.len()].eq_ignore_ascii_case(p.as_bytes());
    if DANGEROUS_SCHEMES.iter().any(|p| starts(p)) {
        return true;
    }
    if !starts("data:") {
        return false;
    }
    let rest = &url["data:".len()..];
    let media_type = rest.split([';', ',']).next().unwrap_or("");
    let is_media_type = rest.len() > media_type.len();
    !(is_media_type && SAFE_DATA_TYPES.iter().any(|t| media_type.eq_ignore_ascii_case(t)))
}

/// An info string as the reference reads it: entities decoded first, then backslash escapes
/// (so a decoded `&#32;` separates words and `\&amp;` reads `&`), before the first word is taken.
fn info_text(raw: &str) -> String {
    unescape(&decode_refs(raw))
}

/// The characters that end the first word of an info string (the reference's `isspace`).
fn is_info_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r')
}

#[cfg(test)]
mod tests {
    use super::*;
    use markise_md::ParseOptions;

    fn cm(md: &str, trusted: bool) -> String {
        let doc = Document::parse(md, ParseOptions::commonmark());
        let opts = ReferenceOptions {
            flavor: Flavor::CommonMark,
            trusted,
        };
        render_reference(&doc, &opts)
    }

    fn gfm(md: &str) -> String {
        let doc = Document::parse(md, ParseOptions::gfm());
        let opts = ReferenceOptions {
            flavor: Flavor::Gfm,
            trusted: true,
        };
        render_reference(&doc, &opts)
    }

    #[test]
    fn href_and_text_escaping() {
        let got = cm("a ' \" b\n\n[x](<a'b c[]^`{|}~%41é>)\n", true);
        assert_eq!(
            got,
            "<p>a ' &quot; b</p>\n<p><a href=\"a&#x27;b%20c%5B%5D%5E%60%7B%7C%7D~%41%C3%A9\">x</a></p>\n"
        );
    }

    #[test]
    fn safe_mode_omits_raw_html_and_dangerous_urls() {
        let got = cm(
            "<div>\nx\n</div>\n\na <b>c</b> [l](javascript:alert(1)) ![i](data:image/png;base64,AA)\n",
            false,
        );
        assert_eq!(
            got,
            "<!-- raw HTML omitted -->\n<p>a <!-- raw HTML omitted -->c<!-- raw HTML omitted --> \
             <a href=\"\">l</a> <img src=\"data:image/png;base64,AA\" alt=\"i\" /></p>\n"
        );
    }

    #[test]
    fn extensions_are_text_in_commonmark() {
        let md = "---\ntitle: x\n---\n\n| a |\n|---|\n\n~~s~~ $m$ ==h== :smile: [[w]] #tag\n\n- [ ] t\n";
        let got = cm(md, true);
        assert!(got.starts_with("<hr />\n<h2>title: x</h2>\n"), "{got}");
        assert!(got.contains("<p>| a |\n|---|</p>"), "{got}");
        assert!(got.contains("<p>~~s~~ $m$ ==h== :smile: [[w]] #tag</p>"), "{got}");
        assert!(got.contains("<li>[ ] t</li>"), "{got}");
    }

    /// Without footnotes, `[^x]: url` is a link reference definition (CommonMark 4.7).
    #[test]
    fn caret_labels_are_link_definitions() {
        let got = cm("see [^n]\n\n[^n]: https://example.com\n", true);
        assert_eq!(got, "<p>see <a href=\"https://example.com\">^n</a></p>\n");
    }

    /// A safe `data:` image needs the whole media type: `image/pngfoo` is not PNG (the
    /// reference keeps it, comparing only the prefix).
    #[test]
    fn data_urls_need_a_whole_image_type() {
        assert!(!dangerous_url("data:image/png;base64,AA"));
        assert!(!dangerous_url("DATA:Image/WebP,AA"));
        assert!(dangerous_url("data:image/pngfoo,AA"));
        assert!(dangerous_url("data:image/png"));
        assert!(dangerous_url("data:text/html,<b>"));
        assert!(dangerous_url("JavaScript:alert(1)"));
    }

    /// Entities and escapes of an info string are decoded before its first word is taken.
    #[test]
    fn info_string_is_decoded_before_the_first_word() {
        let got = cm("``` a&#32;b\nx\n```\n\n``` \\&amp;c\ny\n```\n", true);
        let want = "<pre><code class=\"language-a\">x\n</code></pre>\n\
                    <pre><code class=\"language-&amp;c\">y\n</code></pre>\n";
        assert_eq!(got, want);
    }

    /// A long definition used by many references copies at most [`REF_COPY_BUDGET`] bytes;
    /// the references past it are text.
    #[test]
    fn reference_copies_are_bounded() {
        let url = "u".repeat(1 << 20);
        let refs = "[a] ".repeat(100);
        let md = format!("{refs}\n\n[a]: {url}\n");
        let got = cm(&md, true);
        assert!(got.len() < 2 * REF_COPY_BUDGET, "{} bytes", got.len());
        assert!(got.contains("<a href=\"uuu") && got.contains("[a]"));
    }

    /// The limited render stops as soon as the output passes the limit.
    #[test]
    fn limited_render_stops_past_the_limit() {
        let doc = Document::parse("one\n\ntwo\n\nthree\n", ParseOptions::commonmark());
        let opts = ReferenceOptions::default();
        let full = render_reference(&doc, &opts);
        assert_eq!(render_reference_limited(&doc, &opts, full.len() as u64), Ok(full));
        let err = render_reference_limited(&doc, &opts, 5).unwrap_err();
        assert_eq!(err.at_least, "<p>one</p>\n".len() as u64);
    }

    /// The limit holds inside one top-level block: a list whose items expand a long
    /// definition stops being written as soon as the output passes it.
    #[test]
    fn limit_is_checked_inside_nested_blocks() {
        let url = "u".repeat(1 << 16);
        let items = "- [a] [a] [a] [a]\n".repeat(200);
        let md = format!("{items}\n[a]: {url}\n");
        let doc = Document::parse(md.as_str(), ParseOptions::commonmark());
        let limit = 1 << 20;
        let err = render_reference_limited(&doc, &ReferenceOptions::default(), limit).unwrap_err();
        // stopped within one inline node of the limit, not after the whole list (~50 MB)
        assert!(
            err.at_least > limit && err.at_least < limit + (1 << 18),
            "{}",
            err.at_least
        );
    }

    /// The reference-copy budget is shared by the whole document, not reset per paragraph.
    #[test]
    fn reference_budget_is_per_document() {
        let url = "u".repeat(1 << 20);
        let paragraphs = "[a] [a] [a] [a]\n\n".repeat(40);
        let md = format!("{paragraphs}[a]: {url}\n");
        let got = cm(&md, true);
        // 160 references of 1 MiB would be about 320 MB; the budget keeps it near 2 x 64 MiB
        assert!(got.len() < 3 * REF_COPY_BUDGET, "{} bytes", got.len());
        assert!(got.ends_with("[a] [a] [a] [a]</p>\n"), "the last references are text");
    }

    #[test]
    fn code_blocks_have_no_highlighting() {
        let got = cm("```rust extra\nfn main() {}\n```\n", true);
        assert_eq!(got, "<pre><code class=\"language-rust\">fn main() {}\n</code></pre>\n");
    }

    /// As `cmark-gfm`: ordered task items, single-tilde strikethrough, pipes in code split cells.
    #[test]
    fn gfm_ordered_tasks_single_tildes_and_cell_pipes() {
        let got = gfm("1. [x] done\n\n~one~ ~~two~~ ~~~three~~~\n\n| a | b |\n|---|---|\n| `x|y` |\n");
        let want = "<ol>\n<li><input type=\"checkbox\" checked=\"\" disabled=\"\" /> done</li>\n</ol>\n\
            <p><del>one</del> <del>two</del> ~~~three~~~</p>\n\
            <table>\n<thead>\n<tr>\n<th>a</th>\n<th>b</th>\n</tr>\n</thead>\n\
            <tbody>\n<tr>\n<td>`x</td>\n<td>y`</td>\n</tr>\n</tbody>\n</table>\n";
        assert_eq!(got, want);
    }

    #[test]
    fn gfm_tables_tasks_and_strikethrough() {
        let got = gfm("- [ ] a\n- [x] b\n\n| a | b |\n|---|--:|\n| c |\n\n~~s~~ www.x.com\n");
        let want = "<ul>\n<li><input type=\"checkbox\" disabled=\"\" /> a</li>\n\
            <li><input type=\"checkbox\" checked=\"\" disabled=\"\" /> b</li>\n</ul>\n\
            <table>\n<thead>\n<tr>\n<th>a</th>\n<th align=\"right\">b</th>\n</tr>\n</thead>\n\
            <tbody>\n<tr>\n<td>c</td>\n<td align=\"right\"></td>\n</tr>\n</tbody>\n</table>\n\
            <p><del>s</del> <a href=\"http://www.x.com\">www.x.com</a></p>\n";
        assert_eq!(got, want);
    }
}

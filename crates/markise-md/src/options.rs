//! Parse and write options (spec 01 §5).

use crate::text::LineEnding;

/// Options that influence parsing (spec 01 §5). Defaults follow the spec defaults.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseOptions {
    /// Strict mode: ATX heading needs a space after the hashes (R3.2.1, R6.1).
    pub strict: bool,
    /// `$…$`, `$$…$$` inline math (§4.2). Default on.
    pub inline_math: bool,
    /// Looser "legacy/compatible" inline math rule (R4.2.2). Default off.
    pub legacy_inline_math: bool,
    /// LaTeX delimiters `\(…\)` and `\[…\]` (R3.7.2). Default on.
    pub latex_delimiters: bool,
    /// ```` ```math ```` fences render as display math (R3.7.4). Default on.
    pub code_math: bool,
    /// `~x~` subscript. Default on (issue #283; Preferences → Markdown turns it off).
    pub subscript: bool,
    /// `^x^` superscript. Default on (issue #283; Preferences → Markdown turns it off).
    pub superscript: bool,
    /// `==x==` highlight. Default on (issue #246; Preferences → Markdown turns it off).
    pub highlight: bool,
    /// GitHub alerts `> [!NOTE]` (R3.3.4). Default on.
    pub alerts: bool,
    /// Extended callouts `> [!name]- Title` (ADR 0025, [`crate::callout`]): every name, fold marks
    /// and titles. The bare `[!NOTE]` forms stay under `alerts`. Default on.
    pub callouts: bool,
    /// Diagram fences `mermaid`/`sequence`/`flow` (§4.6). Default on (owner, 2026-10-27, DG-2).
    pub diagrams: bool,
    /// Bare URL autolink detection (display only). Default on.
    pub auto_links: bool,
    /// Remap typographic look-alikes to Markdown syntax when parsing (R4.5.2). Default off.
    pub remap_unicode_punctuation: bool,
    /// Ordered list interrupting a paragraph must start at 1 (R3.4.8). Default off.
    pub strict_number_start: bool,
    /// Parse block-level HTML (R3.14.4). Default on.
    pub block_html: bool,
    /// Emoji shortcodes `:smile:`. Default on.
    pub emoji: bool,
    /// Smart punctuation applied at render time (R4.5.1 "convert on rendering"). Default off.
    pub smart_punctuation_render: bool,
    /// Wikilinks `[[Note]]`, `[[Note#Heading|alias]]` (spec 06 V2.1). Default on (owner,
    /// 2026-10-28: vault features on in every folder). Embeds `![[…]]` are recognised with it: an
    /// image embed is shown as the image, any other embed as a link.
    /// With it on, a `[[_TOC_]]` line is a wikilink, not a TOC marker (spec 06 V1.6 f).
    pub wikilinks: bool,
    /// CriticMarkup review marks `{++ins++}`, `{--del--}`, `{~~old~>new~~}`, `{==mark==}`,
    /// `{>>comment<<}` (ADR 0012). Default on (owner, 2026-10-29, issue #69). Inline only:
    /// a mark never spans blocks (an unclosed mark stays text).
    pub critic_markup: bool,
    /// Tags `#tag` in text (spec 06 §10, ADR 0027): shown as pills, indexed per folder. Default
    /// on. With it on, a line starting with `#` followed directly by a tag (`#idea`) is a
    /// paragraph with a tag, not a heading, also outside [`ParseOptions::strict`] mode
    /// (spec 06 V1.6 b).
    pub tags: bool,
    /// GFM tables (R3.8). Default on.
    pub tables: bool,
    /// GFM task list items `- [ ]` / `- [x]` (R3.4.2). Default on.
    pub task_lists: bool,
    /// GFM strikethrough `~~x~~`. Default on.
    pub strikethrough: bool,
    /// Footnote definitions `[^label]: …` and their references (R3.12). Default on.
    pub footnotes: bool,
    /// YAML front matter opened by `---` on the first line (R3.10.1). Default on.
    pub front_matter: bool,
    /// Table of contents markers `[toc]` (R3.11.1). Default on.
    pub toc: bool,
    /// Fenced directives `:::name` … `:::` (ADR 0018). Default on.
    pub directives: bool,
    /// Display math blocks `$$` … `$$` (R3.7.1; `\[` … `\]` also needs
    /// [`ParseOptions::latex_delimiters`]). Default on.
    pub math_blocks: bool,
    /// A `|` inside a code span stays in its table cell (R3.8). Default on; off, it ends the
    /// cell, as in GFM (only `\|` keeps a pipe in a cell there). A `|` inside inline math
    /// stays in the cell while [`ParseOptions::inline_math`] is on.
    pub table_pipes_in_code: bool,
    /// Ordered list items take a task box too (`1. [x] done`), as in GFM. Default on (owner,
    /// 2026-12-23); off, only bullet items do.
    pub ordered_task_lists: bool,
    /// `~x~` is strikethrough as well as `~~x~~`, as in GFM. Default off. Only while
    /// [`ParseOptions::subscript`] is off: with it on, a single `~` stays subscript.
    pub single_tilde_strikethrough: bool,
    /// The rest of a task item's first line, after the box, is paragraph text, as in GFM
    /// (`- [x] # a` is the text `# a`). Default on (owner, 2026-12-23); off, block syntax is
    /// read there (`- [x] # a` holds a heading).
    pub literal_task_text: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        ParseOptions {
            strict: false,
            inline_math: true,
            legacy_inline_math: false,
            latex_delimiters: true,
            code_math: true,
            subscript: true,
            superscript: true,
            highlight: true,
            alerts: true,
            callouts: true,
            diagrams: true,
            auto_links: true,
            remap_unicode_punctuation: false,
            strict_number_start: false,
            block_html: true,
            emoji: true,
            smart_punctuation_render: false,
            wikilinks: true,
            critic_markup: true,
            tags: true,
            tables: true,
            task_lists: true,
            strikethrough: true,
            footnotes: true,
            front_matter: true,
            toc: true,
            directives: true,
            math_blocks: true,
            table_pipes_in_code: true,
            ordered_task_lists: true,
            single_tilde_strikethrough: false,
            literal_task_text: true,
        }
    }
}

impl ParseOptions {
    /// Plain CommonMark 0.31.2: every Markise and GFM extension off (`markise-cli html
    /// --commonmark`). Some dialect decisions of spec 01 still apply; they are listed in
    /// `crates/markise-export/tests/conformance-expected-failures.txt`.
    pub fn commonmark() -> Self {
        ParseOptions {
            strict: true,
            inline_math: false,
            legacy_inline_math: false,
            latex_delimiters: false,
            code_math: false,
            subscript: false,
            superscript: false,
            highlight: false,
            alerts: false,
            callouts: false,
            diagrams: false,
            auto_links: false,
            remap_unicode_punctuation: false,
            strict_number_start: true,
            block_html: true,
            emoji: false,
            smart_punctuation_render: false,
            wikilinks: false,
            critic_markup: false,
            tags: false,
            tables: false,
            task_lists: false,
            strikethrough: false,
            footnotes: false,
            front_matter: false,
            toc: false,
            directives: false,
            math_blocks: false,
            table_pipes_in_code: false,
            ordered_task_lists: false,
            single_tilde_strikethrough: false,
            literal_task_text: false,
        }
    }

    /// GitHub Flavored Markdown: [`ParseOptions::commonmark`] plus tables, task lists (also in
    /// ordered lists), strikethrough (also with single tildes) and bare-URL autolinks
    /// (`markise-cli html --gfm`). Pipes in code spans end table cells, and the text after a
    /// task box is paragraph text, as in GFM.
    pub fn gfm() -> Self {
        ParseOptions {
            tables: true,
            task_lists: true,
            ordered_task_lists: true,
            strikethrough: true,
            single_tilde_strikethrough: true,
            literal_task_text: true,
            auto_links: true,
            ..ParseOptions::commonmark()
        }
    }
}

/// Heading style for newly created headings (R3.2.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HeadingStyle {
    #[default]
    Atx,
    AtxClosed,
    Setext,
    VariableSetext,
}

/// Numbering style for new ordered lists (R3.4.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OrderedStyle {
    #[default]
    Incrementing,
    Repeated,
}

/// Continuation indent for new lists/quotes (§5 "Indent Size on Save").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndentSize {
    Spaces(u8),
    Tab,
}

impl Default for IndentSize {
    fn default() -> Self {
        IndentSize::Spaces(2)
    }
}

/// Preferences that apply only to blocks created fresh in the editor (R1.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteOptions {
    pub heading_style: HeadingStyle,
    /// `-`, `+` or `*`.
    pub unordered_bullet: char,
    pub ordered_style: OrderedStyle,
    pub indent_size: IndentSize,
    pub pretty_indentation: bool,
    /// Used when the opened text has no line ending to detect (R2.2).
    pub default_eol: LineEnding,
    /// Final newline for new/empty documents (R2.3). Default off.
    pub prefer_final_newline: bool,
}

impl Default for WriteOptions {
    fn default() -> Self {
        WriteOptions {
            heading_style: HeadingStyle::Atx,
            unordered_bullet: '-',
            ordered_style: OrderedStyle::Incrementing,
            indent_size: IndentSize::Spaces(2),
            pretty_indentation: false,
            default_eol: LineEnding::Lf,
            prefer_final_newline: false,
        }
    }
}

impl WriteOptions {
    /// Number of columns for the configured indent size (Tab counts as 4 here).
    pub fn indent_cols(&self) -> usize {
        match self.indent_size {
            IndentSize::Spaces(n) => n as usize,
            IndentSize::Tab => 4,
        }
    }
}

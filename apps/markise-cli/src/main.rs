//! `markise-cli` — command line front end.
//!
//! ```text
//! markise-cli roundtrip <file>          parse + serialize; exit 1 and print a diff on change
//! markise-cli html <file> [-o <out>] [--max-size <size>]   export HTML (spec 03 DOM contract) to stdout or <out>
//! markise-cli html --commonmark <file>   an HTML fragment as the CommonMark reference renderer writes it
//! markise-cli theme-import <theme.css> [--json]   import a CSS theme (spec 03 §2), print summary + report
//! markise-cli blocks check [--json] <file.md>...   a document's blocks against its package; exit 0, 1 or 2
//! markise-cli blocks docs [...]                    a package's reference as Markdown
//! ```

mod blocks;
mod theme;

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use markise_export::{
    CodeHighlight, Flavor, HtmlOptions, LARGE_HTML_BYTES, LimitedError, ReferenceOptions, human_bytes, render_body,
    render_body_limited, render_document, render_document_limited, render_reference, render_reference_limited,
    toc_count,
};
use markise_md::{Document, ParseOptions};

const USAGE: &str = "usage:
  markise-cli roundtrip <file>
  markise-cli html <file> [-o <out.html>] [--trusted] [--no-highlight | --inline-colors] [--no-diagrams]
                    [--fragment] [--max-size <size>]
  markise-cli html (--commonmark | --gfm) <file> [-o <out.html>] [--trusted] [--max-size <size>]
  markise-cli theme-import <theme.css> [--json]
  markise-cli blocks check [--json] <file.md>...
  markise-cli blocks docs [--package <archive or folder> | --binding <blocks.config.json>] [--lang <tag>]
  markise-cli --version

  --trusted         keep raw HTML and all URL schemes (default: sanitized, safe schemes only)
  --no-highlight    plain code blocks (default: token spans with cm-* classes)
  --inline-colors   token spans also carry inline colors (default Markise light scheme)
  --no-diagrams     keep mermaid/sequence/flow fences as code (default: rendered as inline SVG)
  --max-size <size> refuse (exit 1, nothing written) when the HTML would be larger than
                    <size>: bytes, or with a K/M/G suffix (decimal), e.g. 500M. Without it,
                    HTML above 200M is written with a warning on stderr (every [TOC] lists
                    all headings, so many [TOC] blocks make very large files)
  --fragment        only the document's content (the inside of `#write`): no page, no stylesheet
  --commonmark      plain CommonMark 0.31.2: every Markise and GFM extension off (tables, task
                    lists, strikethrough, autolinks, math, diagrams, highlight, sub/superscript,
                    emoji, wikilinks, CriticMarkup, tags, callouts, directives, [TOC], footnotes,
                    front matter), written as the CommonMark reference renderer writes it: an
                    HTML fragment without classes, heading ids or code highlighting. Raw HTML
                    becomes <!-- raw HTML omitted --> and javascript:/vbscript:/file:/data: URLs
                    are emptied unless --trusted (then like `cmark --unsafe`)
  --gfm             as --commonmark plus GFM tables, task lists, strikethrough and bare-URL
                    autolinks, written as the GFM reference renderer writes them

  blocks check      check each document's blocks against the package it is bound to, as the app
                    reads them, with no question, no network and nothing written. Prints
                    file:line: block: headline: reason, in the words of the editor's warning.
                    Exit 0 clean, 1 problems, 2 a package or usage error or an unreadable file.
                    A file no blocks.config.json applies to is noted and passes. --json prints
                    the stable shape described in docs/user/block-packages.md
  blocks docs       print a Markdown reference of a package on stdout, generated only from its
                    data, in the language --lang names (default English). Without --package or
                    --binding it reads the binding nearest the current folder";

fn read_markdown(path: &str) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    String::from_utf8(bytes)
        .map_err(|e| format!("{path}: not valid UTF-8 ({e}); other encodings are not supported yet"))
}

fn roundtrip(path: &str) -> Result<ExitCode, String> {
    let original = read_markdown(path)?;
    let start = std::time::Instant::now();
    let doc = Document::parse(original.as_str(), ParseOptions::default());
    let parsed = start.elapsed();
    let out = doc.serialize();
    if out == original {
        println!(
            "OK {path}: {} bytes, {} top-level blocks, line ending {:?}, final newline: {}, parse {:.2?}",
            original.len(),
            doc.blocks().len(),
            doc.line_ending(),
            doc.has_final_newline(),
            parsed
        );
        return Ok(ExitCode::SUCCESS);
    }
    let diff = similar::TextDiff::from_lines(&original, &out);
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "MISMATCH {path}: serialized output differs from input");
    for op in diff.ops() {
        for change in diff.iter_changes(op) {
            let sign = match change.tag() {
                similar::ChangeTag::Delete => "-",
                similar::ChangeTag::Insert => "+",
                similar::ChangeTag::Equal => continue,
            };
            // escape so that line-ending and whitespace differences are visible
            let _ = writeln!(stdout, "{sign}{}", change.value().escape_debug());
        }
    }
    Ok(ExitCode::from(1))
}

/// `--max-size` value: bytes, or a decimal K/M/G suffix ("500M").
fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let (num, mul) = match s.char_indices().last()? {
        (i, 'k' | 'K') => (&s[..i], 1_000),
        (i, 'm' | 'M') => (&s[..i], 1_000_000),
        (i, 'g' | 'G') => (&s[..i], 1_000_000_000),
        _ => (s, 1),
    };
    num.trim().parse::<u64>().ok()?.checked_mul(mul)
}

/// What `markise-cli html` writes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HtmlMode {
    /// The styled page (spec 03 DOM contract).
    Page,
    /// The same content without the page around it.
    Fragment,
    /// A fragment in a reference renderer's conventions, the document parsed in that dialect.
    Reference(Flavor),
}

/// The arguments of `markise-cli html`.
struct HtmlArgs<'a> {
    file: &'a str,
    out: Option<&'a str>,
    mode: HtmlMode,
    trusted: bool,
    highlight: CodeHighlight,
    diagrams: bool,
    max_size: Option<u64>,
}

const MODE_CONFLICT: &str = "markise-cli: --commonmark, --gfm and --fragment exclude each other";
const REFERENCE_FLAGS: &str =
    "markise-cli: --commonmark and --gfm take only -o, --trusted and --max-size (no highlighting or diagrams)";

impl<'a> HtmlArgs<'a> {
    fn parse(rest: &'a [String]) -> Result<Self, String> {
        let mut a = HtmlArgs {
            file: "",
            out: None,
            mode: HtmlMode::Page,
            trusted: false,
            highlight: CodeHighlight::Classes,
            diagrams: true,
            max_size: None,
        };
        let mut file = None;
        let mut page_only_flag = false;
        let mut it = rest.iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "-o" | "--output" => a.out = Some(it.next().ok_or(USAGE)?.as_str()),
                "--trusted" => a.trusted = true,
                "--commonmark" => a.set_mode(HtmlMode::Reference(Flavor::CommonMark))?,
                "--gfm" => a.set_mode(HtmlMode::Reference(Flavor::Gfm))?,
                "--fragment" => a.set_mode(HtmlMode::Fragment)?,
                "--no-diagrams" => {
                    a.diagrams = false;
                    page_only_flag = true;
                }
                "--max-size" => a.max_size = Some(parse_size(it.next().ok_or(USAGE)?).ok_or(USAGE)?),
                "--no-highlight" => {
                    a.highlight = CodeHighlight::Off;
                    page_only_flag = true;
                }
                "--inline-colors" => {
                    a.highlight = CodeHighlight::inline_from(&markise_theme::Theme::light());
                    page_only_flag = true;
                }
                f if file.is_none() && !f.starts_with('-') => file = Some(f),
                _ => return Err(USAGE.to_string()),
            }
        }
        if page_only_flag && matches!(a.mode, HtmlMode::Reference(_)) {
            return Err(REFERENCE_FLAGS.to_string());
        }
        a.file = file.ok_or(USAGE)?;
        Ok(a)
    }

    fn set_mode(&mut self, mode: HtmlMode) -> Result<(), String> {
        if self.mode != HtmlMode::Page {
            return Err(MODE_CONFLICT.to_string());
        }
        self.mode = mode;
        Ok(())
    }
}

fn html(args: &HtmlArgs<'_>) -> Result<ExitCode, String> {
    let text = read_markdown(args.file)?;
    let rendered = match args.mode {
        HtmlMode::Reference(flavor) => reference_html(text, flavor, args),
        HtmlMode::Page | HtmlMode::Fragment => markise_html(text, args)?,
    };
    let Some(html) = rendered else {
        return Ok(ExitCode::from(1)); // refused by --max-size, the reason is on stderr
    };
    write_output(args.out, &html)?;
    Ok(ExitCode::SUCCESS)
}

/// The `--max-size` refusal on stderr; `size` names the output's size.
fn refuse(path: &str, size: &str, max: u64) {
    eprintln!(
        "markise-cli: refusing to export {path}: the HTML would be {size} (--max-size {})",
        human_bytes(max)
    );
}

/// The warning for an output above [`LARGE_HTML_BYTES`] written without `--max-size`.
fn warn_if_large(path: &str, bytes: usize, size: impl FnOnce(u64) -> String) {
    if bytes as u64 > LARGE_HTML_BYTES {
        eprintln!(
            "markise-cli: warning: the HTML export of {path} is {}",
            size(bytes as u64)
        );
    }
}

/// `--commonmark` / `--gfm`: the document parsed in that dialect, written as its reference
/// renderer does; `None` when `--max-size` refused it.
fn reference_html(text: String, flavor: Flavor, args: &HtmlArgs<'_>) -> Option<String> {
    let parse = match flavor {
        Flavor::CommonMark => ParseOptions::commonmark(),
        Flavor::Gfm => ParseOptions::gfm(),
    };
    let doc = Document::parse(text, parse);
    let opts = ReferenceOptions {
        flavor,
        trusted: args.trusted,
    };
    let Some(max) = args.max_size else {
        let html = render_reference(&doc, &opts);
        warn_if_large(args.file, html.len(), human_bytes);
        return Some(html);
    };
    match render_reference_limited(&doc, &opts, max) {
        Ok(html) => Some(html),
        Err(too_large) => {
            let size = format!("more than {}", human_bytes(too_large.at_least));
            refuse(args.file, &size, max);
            None
        }
    }
}

/// The page (or `--fragment`) in Markise's dialect; `None` when `--max-size` refused it.
fn markise_html(text: String, args: &HtmlArgs<'_>) -> Result<Option<String>, String> {
    let path = args.file;
    let mut doc = Document::parse(
        text,
        ParseOptions {
            diagrams: args.diagrams,
            ..ParseOptions::default()
        },
    );
    // ADR 0026; a package's dialect is not known here
    let sections = doc.authoring() == Some(markise_md::SECTIONS_DIALECT);
    doc.set_export_leaves_out_section_metadata(sections);
    let opts = HtmlOptions {
        fallback_title: Path::new(path).file_stem().and_then(|s| s.to_str()).map(str::to_string),
        trusted: args.trusted,
        highlight: args.highlight.clone(),
        ..Default::default()
    };
    let fragment = args.mode == HtmlMode::Fragment;
    // issue #29: every [TOC] lists all headings, so the page can be gigabytes: refuse above
    // --max-size (the size is exact, counted without keeping the page), else warn
    let why = |bytes: u64| {
        let size = human_bytes(bytes);
        match toc_count(&doc) {
            0 => size,
            1 => format!("{size} (the document has 1 table of contents)"),
            n => format!("{size} because the document has {n} tables of contents"),
        }
    };
    let Some(max) = args.max_size else {
        let html = if fragment {
            render_body(&doc, &opts)
        } else {
            render_document(&doc, &opts)
        };
        warn_if_large(path, html.len(), why);
        return Ok(Some(html));
    };
    let limited = if fragment {
        render_body_limited(&doc, &opts, max)
    } else {
        render_document_limited(&doc, &opts, max).map(|(html, _)| html)
    };
    match limited {
        Ok(html) => Ok(Some(html)),
        Err(LimitedError::Cancelled) => Err("cancelled".into()),
        Err(LimitedError::TooLarge(size)) => {
            refuse(path, &why(size.bytes), max);
            Ok(None)
        }
    }
}

fn write_output(out: Option<&str>, html: &str) -> Result<(), String> {
    match out {
        Some(o) => std::fs::write(o, html).map_err(|e| format!("{o}: {e}")),
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(html.as_bytes()).map_err(|e| e.to_string())
        }
    }
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    match args {
        [cmd, file] if cmd == "roundtrip" => roundtrip(file),
        [cmd, rest @ ..] if cmd == "html" => html(&HtmlArgs::parse(rest)?),
        [cmd, rest @ ..] if cmd == "theme-import" => {
            let mut file = None;
            let mut json = false;
            for a in rest {
                match a.as_str() {
                    "--json" => json = true,
                    f if file.is_none() && !f.starts_with('-') => file = Some(f),
                    _ => return Err(USAGE.to_string()),
                }
            }
            theme::import(file.ok_or(USAGE)?, json)
        }
        [cmd, rest @ ..] if cmd == "blocks" => blocks::run(rest),
        [flag] if flag == "-V" || flag == "--version" => {
            println!("markise-cli {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        [flag] if flag == "-h" || flag == "--help" => {
            println!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        _ => Err(USAGE.to_string()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}

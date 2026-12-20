//! Export jobs (spec 04 §8): HTML, HTML without styles, PDF, PNG, Pandoc formats and custom
//! commands, run on a worker thread with progress and cancellation ([`JobControl`]).
//!
//! The UI builds an [`ExportRequest`] from the current document snapshot, calls
//! [`spawn_export`] and polls the returned [`ExportJob`]; nothing here touches the UI thread.
//! "Export with Previous" re-runs the last request ([`ExportRequest::again`]).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use markise_export::job::JobControl;
use markise_export::model::{ExDoc, ModelOptions};
use markise_export::pandoc::{self, PandocFormat, PandocOptions};
use markise_export::vars::{self, Vars};
use markise_export::{CodeHighlight, HtmlOptions, css};
pub use markise_export::{CommentExport, HtmlSize, LARGE_HTML_BYTES};
use markise_md::{Document, ParseOptions};
use markise_pdf::{PdfOptions, PngOptions};
use markise_text::TextEngine;
use markise_theme::Theme;

use crate::Wake;

/// What to export to.
#[derive(Clone, Debug, PartialEq)]
pub enum ExportKind {
    /// Self-contained HTML styled with CSS generated from the theme.
    Html,
    /// Bare semantic HTML (no stylesheet).
    HtmlPlain,
    Pdf,
    /// PNG image of the whole document.
    Png,
    Pandoc(PandocFormat),
    /// A user command; `${outputPath}` etc. are substituted (spec 04 §8.3). The command
    /// receives the Markdown file path as `${currentPath}`.
    Custom {
        name: String,
        command: String,
        extension: String,
    },
}

impl ExportKind {
    pub fn label(&self) -> String {
        match self {
            ExportKind::Html => "HTML".into(),
            ExportKind::HtmlPlain => "HTML (without styles)".into(),
            ExportKind::Pdf => "PDF".into(),
            ExportKind::Png => "Image (PNG)".into(),
            ExportKind::Pandoc(f) => f.label().into(),
            ExportKind::Custom { name, .. } => name.clone(),
        }
    }

    pub fn extension(&self) -> String {
        match self {
            ExportKind::Html | ExportKind::HtmlPlain => "html".into(),
            ExportKind::Pdf => "pdf".into(),
            ExportKind::Png => "png".into(),
            ExportKind::Pandoc(f) => f.extension().into(),
            ExportKind::Custom { extension, .. } => extension.clone(),
        }
    }
}

/// One export to run.
#[derive(Clone, Debug)]
pub struct ExportRequest {
    pub kind: ExportKind,
    /// Markdown source snapshot.
    pub text: String,
    /// The document file, when saved (images and relative links resolve against its folder).
    pub doc_path: Option<PathBuf>,
    pub output: PathBuf,
    /// The active theme (HTML CSS, PDF/PNG styling).
    pub theme: Theme,
    pub opened_folder: Option<PathBuf>,
    /// Explicit Pandoc executable (else auto-detected).
    pub pandoc_path: Option<PathBuf>,
    /// Command run after a successful export (variables substituted, shell-quoted).
    pub after_command: Option<String>,
    /// Read export settings from the document's front matter (spec 04 §8.3).
    pub front_matter_overrides: bool,
    /// Timeout for Pandoc and custom commands.
    pub timeout: Duration,
    /// Parse wikilinks (the `markdown.wikilinks` setting, spec 06 V2.1).
    pub wikilinks: bool,
    /// The vault's files: HTML export writes resolved wikilinks as relative links to the
    /// linked files (spec 06 Q-V11); without it they are plain text.
    pub vault: Option<std::sync::Arc<crate::vault::VaultIndex>>,
    /// Parse CriticMarkup comments and suggestions (the `markdown.criticMarkup` setting,
    /// ADR 0012).
    pub critic_markup: bool,
    /// Parse `==highlight==` (the `markdown.highlight` setting).
    pub highlight: bool,
    /// Parse `#tags` (the `markdown.tags` setting).
    pub tags: bool,
    /// Parse `~subscript~` (the `markdown.subscript` setting).
    pub subscript: bool,
    /// Parse `^superscript^` (the `markdown.superscript` setting).
    pub superscript: bool,
    /// Keep or strip review comments in the output (setting `export.comments`, ADR 0012).
    pub comments: CommentExport,
    /// HTML export: stop before writing, reporting [`ExportDone::too_large`], when the
    /// page is larger than this (many `[toc]` blocks, issue #29). `None` once the
    /// user chose to export anyway.
    pub confirm_html_above: Option<u64>,
    /// The document is in a dialect with sections by way of its package; its own front matter is
    /// read here. Metadata blocks are then left out (ADR 0026).
    pub sections: bool,
}

impl ExportRequest {
    pub fn new(kind: ExportKind, text: String, doc_path: Option<PathBuf>, output: PathBuf, theme: Theme) -> Self {
        ExportRequest {
            kind,
            text,
            doc_path,
            output,
            theme,
            opened_folder: None,
            pandoc_path: None,
            after_command: None,
            front_matter_overrides: true,
            timeout: Duration::from_secs(120),
            wikilinks: true,
            vault: None,
            critic_markup: true,
            highlight: true,
            tags: true,
            subscript: true,
            superscript: true,
            comments: CommentExport::Keep,
            confirm_html_above: Some(LARGE_HTML_BYTES),
            sections: false,
        }
    }

    /// The same export for a new document snapshot ("Export with Previous").
    pub fn again(&self, text: String, doc_path: Option<PathBuf>, theme: Theme) -> Self {
        ExportRequest {
            text,
            doc_path,
            theme,
            // a size confirmation was for that snapshot only
            confirm_html_above: Some(LARGE_HTML_BYTES),
            ..self.clone()
        }
    }
}

/// A finished export.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportDone {
    pub outputs: Vec<PathBuf>,
    pub warnings: Vec<String>,
    pub elapsed: Duration,
    /// Output of the custom/after-export command, if any.
    pub command_output: Option<String>,
    /// The HTML would be larger than [`ExportRequest::confirm_html_above`]: nothing was
    /// written (`outputs` is empty); the UI asks and runs the request again without the limit.
    pub too_large: Option<HtmlSize>,
}

/// A running export.
pub struct ExportJob {
    pub control: JobControl,
    pub rx: Receiver<Result<ExportDone, String>>,
    pub label: String,
    pub output: PathBuf,
}

impl ExportJob {
    pub fn cancel(&self) {
        self.control.cancel();
    }
    pub fn progress(&self) -> f32 {
        self.control.progress()
    }
}

/// Starts `req` on a worker thread.
pub fn spawn_export(req: ExportRequest, wake: Wake) -> ExportJob {
    let control = JobControl::new();
    let (tx, rx) = channel();
    let label = req.kind.label();
    let output = req.output.clone();
    let c2 = control.clone();
    let tx2 = tx.clone();
    let r = std::thread::Builder::new()
        .name("markise-export".into())
        .spawn(move || {
            let res = run_export(&req, &c2);
            let published = crate::wake_track::publishing();
            let _ = tx.send(res);
            wake();
            drop(published);
        });
    if let Err(e) = r {
        let _ = tx2.send(Err(format!("cannot start export worker: {e}")));
    }
    ExportJob {
        control,
        rx,
        label,
        output,
    }
}

/// The shared text engine with system fonts (font discovery runs once per process).
fn with_engine<T>(f: impl FnOnce(&mut TextEngine) -> T) -> T {
    static ENGINE: OnceLock<Mutex<TextEngine>> = OnceLock::new();
    let m = ENGINE.get_or_init(|| Mutex::new(markise_pdf::system_engine(Duration::from_secs(20))));
    let mut g = m.lock().unwrap_or_else(|p| p.into_inner());
    f(&mut g)
}

use markise_export::output::{publish, publish_with};

fn stem(p: &Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Runs `req` synchronously (the worker body; also used by tests and the CLI).
pub fn run_export(req: &ExportRequest, control: &JobControl) -> Result<ExportDone, String> {
    let t0 = Instant::now();
    control.check().map_err(|e| e.to_string())?;
    let mut doc = Document::parse(
        req.text.clone(),
        ParseOptions {
            wikilinks: req.wikilinks,
            critic_markup: req.critic_markup,
            highlight: req.highlight,
            tags: req.tags,
            subscript: req.subscript,
            superscript: req.superscript,
            ..ParseOptions::default()
        },
    );
    let leave_out = match doc.authoring() {
        Some(named) => named == crate::sections::SECTIONS_DIALECT,
        None => req.sections,
    };
    doc.set_export_leaves_out_section_metadata(leave_out);
    let base_dir = req.doc_path.as_deref().and_then(Path::parent).map(Path::to_path_buf);
    let fallback = req.doc_path.as_deref().map(stem).unwrap_or_else(|| stem(&req.output));
    let today = vars::today();
    let fm_yaml = |ex: &ExDoc| ex.meta_yaml.clone();
    let mut warnings = Vec::new();
    let mut outputs = vec![req.output.clone()];
    let mut command_output = None;
    match &req.kind {
        ExportKind::Html | ExportKind::HtmlPlain => {
            let plain = req.kind == ExportKind::HtmlPlain;
            let fm = markise_md::frontmatter::front_matter(&doc);
            let get = |k: &str| {
                markise_md::frontmatter::get(&fm, k)
                    .filter(|v| !v.trim().is_empty() && *v != "unset")
                    .map(str::to_string)
            };
            let opts = HtmlOptions {
                fallback_title: Some(fallback),
                css: (!plain).then(|| css::theme_css(&req.theme)),
                highlight: if plain {
                    CodeHighlight::Off
                } else {
                    CodeHighlight::Classes
                },
                no_style: plain,
                head_extra: req.front_matter_overrides.then(|| get("append-head")).flatten(),
                body_extra: req.front_matter_overrides.then(|| get("append-body")).flatten(),
                images: html_images(&doc, base_dir.as_deref(), &req.output, plain),
                control: Some(control.clone()),
                wikilinks: wikilink_hrefs(req),
                embeds: embed_paths(req),
                comments: req.comments,
                ..Default::default()
            };
            control.set_progress(0.3);
            let rendered = match req.confirm_html_above {
                Some(limit) => markise_export::render_document_limited(&doc, &opts, limit),
                None => Ok(markise_export::render_document_report(&doc, &opts)),
            };
            control.check().map_err(|e| e.to_string())?;
            let (html, html_warnings) = match rendered {
                Ok(r) => r,
                Err(markise_export::LimitedError::Cancelled) => {
                    return Err(markise_export::job::Cancelled.to_string());
                }
                Err(markise_export::LimitedError::TooLarge(size)) => {
                    return Ok(ExportDone {
                        outputs: Vec::new(),
                        warnings,
                        elapsed: t0.elapsed(),
                        command_output: None,
                        too_large: Some(size),
                    });
                }
            };
            warnings.extend(html_warnings);
            control.check().map_err(|e| e.to_string())?;
            publish(&req.output, html.as_bytes(), control)?;
        }
        ExportKind::Pdf => {
            let ex = ExDoc::build(
                &doc,
                &ModelOptions {
                    highlight: true,
                    comments: req.comments,
                    embeds: embed_paths(req),
                },
            );
            let mut opts = PdfOptions {
                theme: req.theme.clone(),
                base_dir: base_dir.clone(),
                fallback_title: fallback,
                ..PdfOptions::default()
            };
            if req.front_matter_overrides {
                opts.apply_front_matter(&ex);
            }
            let vars = Vars::for_export(
                req.doc_path.as_deref(),
                &req.output,
                req.opened_folder.as_deref(),
                &today,
            )
            .with_front_matter(&fm_yaml(&ex));
            let out = with_engine(|eng| markise_pdf::export_pdf(eng, &ex, &opts, &vars, control))
                .map_err(|e| e.to_string())?;
            warnings.extend(out.warnings);
            publish(&req.output, &out.files[0], control)?;
        }
        ExportKind::Png => {
            let ex = ExDoc::build(
                &doc,
                &ModelOptions {
                    highlight: true,
                    comments: req.comments,
                    embeds: embed_paths(req),
                },
            );
            let opts = PngOptions {
                theme: req.theme.clone(),
                base_dir: base_dir.clone(),
                ..PngOptions::default()
            };
            let out =
                with_engine(|eng| markise_pdf::export_png(eng, &ex, &opts, control)).map_err(|e| e.to_string())?;
            warnings.extend(out.warnings);
            // every output path is decided before anything is written
            let paths = tile_paths(&req.output, out.files.len())?;
            // extra tiles first, never overwriting (they were not approved in the dialog);
            // on failure the ones already written are removed and the main file is untouched
            let mut written: Vec<&Path> = Vec::new();
            for (path, f) in paths.iter().zip(&out.files).skip(1) {
                if let Err(e) = publish_with(path, f, control, false, &|| {}) {
                    for w in written {
                        let _ = std::fs::remove_file(w);
                    }
                    return Err(e);
                }
                written.push(path);
            }
            if let Err(e) = publish(&paths[0], &out.files[0], control) {
                for w in written {
                    let _ = std::fs::remove_file(w);
                }
                return Err(e);
            }
            outputs = paths;
            if out.files.len() > 1 {
                warnings.push(format!("the image was split into {} tiles", out.files.len()));
            }
        }
        ExportKind::Pandoc(format) => {
            let exe = pandoc::find_pandoc(req.pandoc_path.as_deref())
                .ok_or_else(|| pandoc::PandocError::NotFound.to_string())?;
            let info = pandoc::probe(&exe, control).map_err(|e| e.to_string())?;
            control.set_progress(0.1);
            let ex = ExDoc::build(
                &doc,
                &ModelOptions {
                    comments: req.comments,
                    embeds: embed_paths(req),
                    ..Default::default()
                },
            );
            let mut opts = PandocOptions::new(*format);
            opts.resource_dir = base_dir.clone();
            opts.timeout = req.timeout;
            pandoc::export(&info, &ex, &req.output, &opts, control).map_err(|e| e.to_string())?;
        }
        ExportKind::Custom { command, .. } => {
            let ex = ExDoc::build(
                &doc,
                &ModelOptions {
                    comments: req.comments,
                    embeds: embed_paths(req),
                    ..Default::default()
                },
            );
            let vars = Vars::for_export(
                req.doc_path.as_deref(),
                &req.output,
                req.opened_folder.as_deref(),
                &today,
            )
            .with_front_matter(&fm_yaml(&ex));
            command_output = Some(run_command(command, &vars, base_dir.as_deref(), req.timeout, control)?);
        }
    }
    if let Some(after) = &req.after_command {
        let ex = ExDoc::build(
            &doc,
            &ModelOptions {
                comments: req.comments,
                embeds: embed_paths(req),
                ..Default::default()
            },
        );
        let vars = Vars::for_export(
            req.doc_path.as_deref(),
            &req.output,
            req.opened_folder.as_deref(),
            &today,
        )
        .with_front_matter(&ex.meta_yaml);
        let out = run_command(after, &vars, base_dir.as_deref(), req.timeout, control)?;
        command_output = Some(command_output.map(|c| c + &out).unwrap_or(out));
    }
    control.set_progress(1.0);
    Ok(ExportDone {
        outputs,
        warnings,
        elapsed: t0.elapsed(),
        command_output,
        too_large: None,
    })
}

/// Largest image embedded into a self-contained HTML export (larger ones stay links).
pub const MAX_EMBEDDED_IMAGE: u64 = 10 << 20;
/// Total embedded image output (base64) of one HTML export; further images stay links.
pub const EMBED_BUDGET: usize = 64 << 20;

/// How the HTML export writes local images: embedded (styled, self-contained) or relative to
/// the exported file (without styles); unchanged for an unsaved document.
fn html_images(doc: &Document, doc_dir: Option<&Path>, output: &Path, plain: bool) -> markise_export::ImageLinks {
    use markise_export::{Assets, ImageLinks};
    let Some(doc_dir) = doc_dir else {
        return ImageLinks::Keep;
    };
    let assets = Assets {
        doc_dir: doc_dir.to_path_buf(),
        root_url: markise_md::frontmatter::resource_root(doc),
        out_dir: output
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_path_buf(),
    };
    if plain {
        ImageLinks::Rebase { assets }
    } else {
        ImageLinks::Embed {
            assets,
            max_bytes: MAX_EMBEDDED_IMAGE,
            budget: EMBED_BUDGET,
        }
    }
}

/// Runs a command template without a shell: it is split into arguments first and variables
/// are substituted inside each argument, so document values cannot inject commands (see
/// `markise_export::process`). Returns stdout; a non-zero exit is an error with stderr.
pub fn run_command(
    template: &str,
    vars: &Vars,
    cwd: Option<&Path>,
    timeout: Duration,
    control: &JobControl,
) -> Result<String, String> {
    use markise_export::process::{ProcError, run_template};
    run_template(template, vars, cwd, timeout, control).map_err(|e| match e {
        ProcError::Failed { code, stderr } => format!(
            "command failed (exit code {}): {}",
            code.map(|c| c.to_string()).unwrap_or_else(|| "signal".into()),
            stderr.trim()
        ),
        e => format!("command: {e}"),
    })
}

/// Output paths of a PNG export split into `n` tiles: the chosen file, then `name-2.png`…
/// When any of the extra names already exists, a numbered variant (`name.1-2.png`, …) is
/// chosen for the whole set so no unrelated file is overwritten.
pub fn tile_paths(output: &Path, n: usize) -> Result<Vec<PathBuf>, String> {
    let ext = output
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_else(|| "png".into());
    let base = stem(output);
    let extra = |prefix: &str| -> Vec<PathBuf> {
        (2..=n)
            .map(|i| output.with_file_name(format!("{prefix}-{i}.{ext}")))
            .collect()
    };
    let mut rest = extra(&base);
    let mut k = 1;
    while rest.iter().any(|p| p.exists()) {
        if k > 999 {
            return Err(format!(
                "cannot find free file names for the {} extra image tiles next to {}",
                n - 1,
                output.display()
            ));
        }
        rest = extra(&format!("{base}.{k}"));
        k += 1;
    }
    Ok(std::iter::once(output.to_path_buf()).chain(rest).collect())
}

/// Wikilink `href`s of an HTML export: the linked file relative to the output folder,
/// percent-encoded (V2.6.3), with the heading's slug as fragment.
fn wikilink_hrefs(req: &ExportRequest) -> markise_export::WikiLinkHrefs {
    let Some(ix) = req.vault.clone() else {
        return markise_export::WikiLinkHrefs(None);
    };
    let from = req.doc_path.as_deref().and_then(|p| ix.rel_of(p));
    let out_dir = req.output.parent().map(Path::to_path_buf).unwrap_or_default();
    markise_export::WikiLinkHrefs(Some(std::sync::Arc::new(move |target: &str, sub: Option<&str>| {
        let f = ix.resolve_wikilink(target, from.as_deref())?;
        let rel = crate::vault::relative_path(&out_dir, &ix.abs(&f.rel))?;
        let mut href = crate::vault::percent_encode_path(&rel);
        if let Some(h) = sub
            .filter(|s| !s.starts_with('^'))
            .and_then(|s| s.split('#').map(str::trim).rfind(|x| !x.is_empty()))
        {
            href.push('#');
            href.push_str(&markise_md::slug::slug(h));
        }
        Some(href)
    })))
}

/// Image embed files of an export: the file found in the opened folder like a wikilink target,
/// else the name relative to the document's folder as written (not a URL), like the viewer
/// (`markise_layout`'s `resolve_image`). The path is kept as a path ([`markise_export::EmbedPaths`]).
fn embed_paths(req: &ExportRequest) -> markise_export::EmbedPaths {
    let Some(doc) = req.doc_path.clone() else {
        return markise_export::EmbedPaths(None);
    };
    let vault = req.vault.clone();
    let from = vault.as_ref().and_then(|ix| ix.rel_of(&doc));
    let dir = doc.parent().map(Path::to_path_buf).unwrap_or_default();
    markise_export::EmbedPaths(Some(std::sync::Arc::new(move |target: &str| {
        let found = vault
            .as_ref()
            .and_then(|ix| Some(ix.abs(&ix.resolve_wikilink(target, from.as_deref())?.rel)));
        Some(found.unwrap_or_else(|| dir.join(target.trim_start_matches('/'))))
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(kind: ExportKind, dir: &Path, name: &str) -> ExportRequest {
        ExportRequest::new(
            kind,
            "---\ntitle: T\n---\n# Hello\n\nSome *text* and `code`.\n\n```rust\nfn a() {}\n```\n".into(),
            Some(dir.join("doc.md")),
            dir.join(name),
            Theme::light(),
        )
    }

    /// ADR 0026: with sections on, no export shows a metadata block's lines; a rule stays.
    #[test]
    fn metadata_stays_out_of_an_export_with_sections_on() {
        let d = tempfile::tempdir().unwrap();
        let body = ":::section-metadata\n\nid: secret-line\n\n:::\n\n# One\n\n---\n\n:::note\n\nkept\n\n:::\n";
        let run = |text: String, sections: bool, name: &str| {
            let mut r = ExportRequest::new(ExportKind::HtmlPlain, text, None, d.path().join(name), Theme::light());
            r.sections = sections;
            run_export(&r, &JobControl::new()).unwrap();
            std::fs::read_to_string(d.path().join(name)).unwrap()
        };
        let on = run(format!("---\nauthoring: blocks-v3\n---\n\n{body}"), false, "a.html");
        assert!(!on.contains("secret-line") && !on.contains("section-metadata"), "{on}");
        assert!(on.contains("<hr") && on.contains("kept"), "{on}");
        assert!(
            !run(body.to_string(), true, "b.html").contains("secret-line"),
            "by way of a package"
        );
        assert!(
            run(body.to_string(), false, "c.html").contains("secret-line"),
            "no dialect"
        );
        let other = format!("---\nauthoring: blocks-v2\n---\n\n{body}");
        assert!(run(other, true, "d.html").contains("secret-line"), "front matter wins");
    }

    /// PDF, PNG and Pandoc are built from the same tree.
    #[test]
    fn the_model_of_the_other_exports_leaves_it_out_too() {
        let mut doc = Document::parse(
            ":::section-metadata\n\nid: secret-line\n\n:::\n\nText.\n",
            ParseOptions::default(),
        );
        doc.set_export_leaves_out_section_metadata(true);
        let shown = format!("{:?}", markise_export::model::ExDoc::build(&doc, &Default::default()));
        assert!(
            !shown.contains("secret-line") && !shown.contains("section-metadata"),
            "{shown}"
        );
        doc.set_export_leaves_out_section_metadata(false);
        let shown = format!("{:?}", markise_export::model::ExDoc::build(&doc, &Default::default()));
        assert!(shown.contains("section-metadata"), "{shown}");
    }

    /// Issue #29: an HTML export above the limit writes nothing and reports its exact size; without the limit it writes; "Export with Previous" asks again.
    #[test]
    fn large_html_stops_before_writing() {
        let d = tempfile::tempdir().unwrap();
        let mut text = String::new();
        for i in 0..50 {
            text.push_str(&format!("[TOC]\n\n# Heading {i}\n\n"));
        }
        let mut r = ExportRequest::new(
            ExportKind::Html,
            text,
            Some(d.path().join("doc.md")),
            d.path().join("big.html"),
            Theme::light(),
        );
        r.confirm_html_above = Some(10_000);
        let done = run_export(&r, &JobControl::new()).unwrap();
        let est = done.too_large.expect("asks");
        assert_eq!(est.tocs, 50);
        assert!(est.bytes > 10_000);
        assert!(done.outputs.is_empty() && !r.output.exists());
        // the same request below the limit (or without one) is written
        r.confirm_html_above = None;
        let done = run_export(&r, &JobControl::new()).unwrap();
        assert!(done.too_large.is_none() && r.output.exists());
        assert_eq!(
            r.again(String::new(), None, Theme::light()).confirm_html_above,
            Some(LARGE_HTML_BYTES)
        );
        // PDF never stops on the HTML estimate
        let mut p = r.clone();
        p.kind = ExportKind::Pdf;
        p.confirm_html_above = Some(1);
        p.output = d.path().join("big.pdf");
        let done = run_export(&p, &JobControl::new()).unwrap();
        assert!(done.too_large.is_none() && p.output.exists());
        // Codex round 2 on #93: the size is exact, so an embedded image counts in full
        std::fs::write(d.path().join("big.png"), vec![7u8; 300_000]).unwrap();
        let mut img = ExportRequest::new(
            ExportKind::Html,
            "![x](big.png)\n".into(),
            Some(d.path().join("doc.md")),
            d.path().join("img.html"),
            Theme::light(),
        );
        img.confirm_html_above = Some(20_000);
        let done = run_export(&img, &JobControl::new()).unwrap();
        let size = done.too_large.expect("asks");
        assert!(size.bytes > 400_000 && size.tocs == 0, "{size:?}");
        assert!(!img.output.exists());
        img.confirm_html_above = None;
        run_export(&img, &JobControl::new()).unwrap();
        assert_eq!(std::fs::metadata(&img.output).unwrap().len(), size.bytes);
    }

    /// Codex round 3 on #93: cancelling during the limited HTML render returns a cancelled
    /// result: nothing published, no size question.
    #[test]
    fn cancelled_html_render_publishes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let text = "```rust\nfn f(a: u32) -> u32 { a * 2 + 1 }\n```\n\n[TOC]\n\n# H\n\n".repeat(20_000);
        let mut r = ExportRequest::new(
            ExportKind::Html,
            text,
            Some(d.path().join("doc.md")),
            d.path().join("c.html"),
            Theme::light(),
        );
        r.confirm_html_above = Some(1_000_000);
        let control = JobControl::new();
        let c2 = control.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            c2.cancel();
        });
        let res = run_export(&r, &control);
        canceller.join().unwrap();
        assert!(res.is_err(), "cancelled, not {res:?}");
        assert!(!r.output.exists());
    }

    /// ADR 0027: a tag exports as written, marked for styling in HTML; with tags off, as text.
    #[test]
    fn tags_export_as_written() {
        let d = tempfile::tempdir().unwrap();
        let mut r = ExportRequest::new(
            ExportKind::HtmlPlain,
            "Plans #idea/next and `#code`.\n".into(),
            None,
            d.path().join("t.html"),
            Theme::light(),
        );
        let c = JobControl::new();
        let s = std::fs::read_to_string(&run_export(&r, &c).unwrap().outputs[0]).unwrap();
        assert!(s.contains("<span class=\"md-tag\">#idea/next</span>"), "{s}");
        assert!(s.contains("<code>#code</code>"), "{s}");
        r.tags = false;
        let s = std::fs::read_to_string(&run_export(&r, &c).unwrap().outputs[0]).unwrap();
        assert!(
            s.contains("Plans #idea/next and") && !s.contains("<span class=\"md-tag\">"),
            "{s}"
        );
    }

    #[test]
    fn highlights_export_as_marks_unless_switched_off() {
        let d = tempfile::tempdir().unwrap();
        let mut r = ExportRequest::new(
            ExportKind::HtmlPlain,
            "Some ==marked== text and {==review==}.\n".into(),
            None,
            d.path().join("h.html"),
            Theme::light(),
        );
        let c = JobControl::new();
        let s = std::fs::read_to_string(&run_export(&r, &c).unwrap().outputs[0]).unwrap();
        assert!(s.contains("<mark>marked</mark>"), "{s}");
        r.highlight = false;
        let s = std::fs::read_to_string(&run_export(&r, &c).unwrap().outputs[0]).unwrap();
        assert!(s.contains("Some ==marked== text"), "{s}");
        // the review highlight is CriticMarkup's, not this switch's
        assert!(s.contains("critic"), "{s}");
    }

    /// Issue #283: `~x~` / `^x^` export as `<sub>` / `<sup>` unless switched off.
    #[test]
    fn scripts_export_as_sub_and_sup_unless_switched_off() {
        let d = tempfile::tempdir().unwrap();
        let mut r = ExportRequest::new(
            ExportKind::HtmlPlain,
            "H~2~O and x^2^, ~~gone~~.\n".into(),
            None,
            d.path().join("s.html"),
            Theme::light(),
        );
        let c = JobControl::new();
        let s = std::fs::read_to_string(&run_export(&r, &c).unwrap().outputs[0]).unwrap();
        assert!(s.contains("H<sub>2</sub>O and x<sup>2</sup>"), "{s}");
        assert!(s.contains("<del>gone</del>"), "{s}");
        r.subscript = false;
        r.superscript = false;
        let s = std::fs::read_to_string(&run_export(&r, &c).unwrap().outputs[0]).unwrap();
        assert!(s.contains("H~2~O and x^2^"), "{s}");
        assert!(s.contains("<del>gone</del>"), "{s}");
    }

    /// Codex review on #284: a `~` pair must not swallow the start of a comment and so leak
    /// its text into an export without comments.
    #[test]
    fn scripts_never_leak_a_stripped_comment() {
        let d = tempfile::tempdir().unwrap();
        let mut r = ExportRequest::new(
            ExportKind::HtmlPlain,
            "About ~5{>>~10 internal only<<} people.\n".into(),
            None,
            d.path().join("c.html"),
            Theme::light(),
        );
        r.comments = CommentExport::Strip;
        let done = run_export(&r, &JobControl::new()).unwrap();
        let s = std::fs::read_to_string(&done.outputs[0]).unwrap();
        assert!(!s.contains("internal only"), "{s}");
        assert!(s.contains("About ~5 people."), "{s}");
    }

    #[test]
    fn image_embeds_export_as_images_found_in_the_folder() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().to_path_buf();
        std::fs::create_dir_all(root.join("notes")).unwrap();
        let ix = crate::vault::VaultIndex::from_rels(
            root.clone(),
            ["notes/doc.md".to_string(), "media/pic one.png".to_string()],
            1,
        );
        let text = "![[pic one.png|300]] ![[pic one.png|120x80]] ![[pic one.png|A cat]] ![[gone.png]] ![[doc]]\n";
        let mut r = ExportRequest::new(
            ExportKind::HtmlPlain,
            text.into(),
            Some(root.join("notes/doc.md")),
            root.join("notes/out.html"),
            Theme::light(),
        );
        r.vault = Some(std::sync::Arc::new(ix));
        let c = JobControl::new();
        let out = run_export(&r, &c).unwrap();
        let s = std::fs::read_to_string(&out.outputs[0]).unwrap();
        assert!(
            s.contains("<img src=\"../media/pic%20one.png\" alt=\"\" width=\"300\" />"),
            "{s}"
        );
        assert!(s.contains("width=\"120\" height=\"80\""), "{s}");
        assert!(s.contains("alt=\"A cat\""), "{s}");
        // not in the folder: next to the document, as written
        assert!(s.contains("<img src=\"gone.png\""), "{s}");
        // a note embed is a link
        assert!(s.contains("<a href=\"doc.md\">doc</a>"), "{s}");
        // PDF/PNG/Pandoc: the same image paths
        let doc = Document::parse(text.to_string(), ParseOptions::default());
        let ex = ExDoc::build(
            &doc,
            &ModelOptions {
                embeds: embed_paths(&r),
                ..Default::default()
            },
        );
        let dump = format!("{:?}", ex.blocks);
        // the file found, as a `file:` URL (read back without ambiguity)
        assert!(dump.contains("src: \"file://"), "{dump}");
        assert!(dump.contains("/media/pic%20one.png\""), "{dump}");
        assert!(dump.contains("alt: \"A cat\""), "{dump}");
    }

    /// Codex review on #262: with `pic one.png` and `pic%20one.png` side by side, the embed
    /// `![[pic one.png]]` exports the file the viewer shows, in the folder and without one.
    #[test]
    fn an_image_embed_exports_the_file_it_names_beside_a_percent_named_one() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().to_path_buf();
        std::fs::write(root.join("pic one.png"), png_bytes()).unwrap();
        std::fs::write(root.join("pic%20one.png"), b"not this one").unwrap();
        let text = "![[pic one.png]]\n";
        let mut r = ExportRequest::new(
            ExportKind::HtmlPlain,
            text.into(),
            Some(root.join("doc.md")),
            root.join("out.html"),
            Theme::light(),
        );
        let ix = crate::vault::VaultIndex::from_rels(
            root.clone(),
            [
                "doc.md".to_string(),
                "pic one.png".to_string(),
                "pic%20one.png".to_string(),
            ],
            1,
        );
        for vault in [Some(std::sync::Arc::new(ix)), None] {
            let with = vault.is_some();
            r.vault = vault;
            // HTML: a link to `pic one.png` (`pic%20one.png` would be written `pic%2520one.png`)
            let out = run_export(&r, &JobControl::new()).unwrap();
            let s = std::fs::read_to_string(&out.outputs[0]).unwrap();
            assert!(s.contains("<img src=\"pic%20one.png\""), "vault {with}: {s}");
            // PDF/PNG/Pandoc read the model's `src` with the shared resolver
            let doc = Document::parse(text.to_string(), ParseOptions::default());
            let ex = ExDoc::build(
                &doc,
                &ModelOptions {
                    embeds: embed_paths(&r),
                    ..Default::default()
                },
            );
            let dump = format!("{:?}", ex.blocks);
            let src = dump.split("src: \"").nth(1).and_then(|t| t.split('"').next()).unwrap();
            let got = markise_doc::resource::local_file(&root, None, src).unwrap().path;
            assert_eq!(got, root.join("pic one.png"), "vault {with}: {src}");
        }
    }

    /// Spec 06 Q-V11: resolved wikilinks become relative links to the linked file, unresolved
    /// ones plain text; with wikilinks off the brackets stay text.
    #[test]
    fn html_wikilinks_link_to_resolved_notes() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().to_path_buf();
        let ix = crate::vault::VaultIndex::from_rels(
            root.clone(),
            ["doc.md".to_string(), "Notes/Other note.md".to_string()],
            1,
        );
        let text = "See [[Other note#Part Two|the other]] and [[Missing]].\n";
        let mut r = ExportRequest::new(
            ExportKind::HtmlPlain,
            text.into(),
            Some(root.join("doc.md")),
            root.join("out.html"),
            Theme::light(),
        );
        r.vault = Some(std::sync::Arc::new(ix));
        let c = JobControl::new();
        let out = run_export(&r, &c).unwrap();
        let s = std::fs::read_to_string(&out.outputs[0]).unwrap();
        assert!(
            s.contains("<a href=\"Notes/Other%20note.md#part-two\">the other</a>"),
            "{s}"
        );
        assert!(s.contains(" and Missing."), "{s}");
        r.wikilinks = false;
        let out = run_export(&r, &c).unwrap();
        let s = std::fs::read_to_string(&out.outputs[0]).unwrap();
        assert!(s.contains("[[Missing]]"), "{s}");
    }

    #[test]
    fn html_styled_and_plain() {
        let d = tempfile::tempdir().unwrap();
        let c = JobControl::new();
        let r = run_export(&req(ExportKind::Html, d.path(), "a.html"), &c).unwrap();
        let s = std::fs::read_to_string(&r.outputs[0]).unwrap();
        assert!(s.contains("<style>") && s.contains("#write h1 {") && s.contains("cm-s-inner"));
        let r = run_export(&req(ExportKind::HtmlPlain, d.path(), "b.html"), &c).unwrap();
        let s = std::fs::read_to_string(&r.outputs[0]).unwrap();
        assert!(!s.contains("<style"), "{s}");
        assert!(s.contains("<h1 id='hello'>Hello</h1>"));
        assert!(s.contains("<title>T</title>"));
    }

    fn png_bytes() -> Vec<u8> {
        // 1×1 PNG
        vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0,
            1, 8, 6, 0, 0, 0, 0x1F, 0x15, 0xC4, 0x89, 0, 0, 0, 13, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
            0xCF, 0xC0, 0xF0, 0x1F, 0, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0, 0, 0, 0, 0x49, 0x45, 0x4E,
            0x44, 0xAE, 0x42, 0x60, 0x82,
        ]
    }

    /// Percent-decodes an `src` attribute value for resolving it as a path in tests.
    fn decode(s: &str) -> String {
        let b = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }

    fn src_values(html: &str) -> Vec<String> {
        html.split("<img src=\"")
            .skip(1)
            .map(|r| r.split('"').next().unwrap().to_string())
            .collect()
    }

    // Codex round 6: export to another folder keeps local images working.
    #[test]
    fn html_export_to_another_folder_keeps_images() {
        let d = tempfile::tempdir().unwrap();
        let docs = d.path().join("docs");
        let pics = docs.join("мои картинки");
        std::fs::create_dir_all(&pics).unwrap();
        std::fs::create_dir_all(docs.join("images")).unwrap();
        std::fs::write(docs.join("images/a.png"), png_bytes()).unwrap();
        std::fs::write(pics.join("рис 1.png"), png_bytes()).unwrap();
        let exports = d.path().join("exports");
        std::fs::create_dir_all(&exports).unwrap();
        let text = "# Pics\n\n![a](images/a.png) ![b](<мои картинки/рис 1.png>) ![r](https://example.org/r.png)\n";
        let doc_path = docs.join("note.md");
        // without styles: links relative to the exported file
        let r = ExportRequest::new(
            ExportKind::HtmlPlain,
            text.into(),
            Some(doc_path.clone()),
            exports.join("note.html"),
            Theme::light(),
        );
        run_export(&r, &JobControl::new()).unwrap();
        let html = std::fs::read_to_string(exports.join("note.html")).unwrap();
        let srcs = src_values(&html);
        assert_eq!(srcs.len(), 3, "{html}");
        assert_eq!(srcs[0], "../docs/images/a.png");
        assert_eq!(srcs[2], "https://example.org/r.png", "remote URLs untouched");
        for s in &srcs[..2] {
            assert!(
                exports.join(decode(s)).exists(),
                "{s} does not resolve from the export folder"
            );
        }
        // styled (self-contained): local raster images embedded, remote kept
        let mut r = r.clone();
        r.kind = ExportKind::Html;
        r.output = exports.join("styled.html");
        let done = run_export(&r, &JobControl::new()).unwrap();
        assert!(done.warnings.is_empty(), "{:?}", done.warnings);
        let html = std::fs::read_to_string(exports.join("styled.html")).unwrap();
        let srcs = src_values(&html);
        assert!(srcs[0].starts_with("data:image/png;base64,iVBOR"), "{}", srcs[0]);
        assert!(srcs[1].starts_with("data:image/png;base64,"));
        assert_eq!(srcs[2], "https://example.org/r.png");
    }

    #[test]
    fn cancelled_before_start() {
        let d = tempfile::tempdir().unwrap();
        let c = JobControl::new();
        c.cancel();
        assert!(run_export(&req(ExportKind::Html, d.path(), "a.html"), &c).is_err());
        assert!(!d.path().join("a.html").exists());
    }

    #[cfg(unix)]
    #[test]
    fn custom_command_substitutes_variables() {
        let d = tempfile::tempdir().unwrap();
        let kind = ExportKind::Custom {
            name: "copy".into(),
            command: "cp ${currentPath} ${outputPath}".into(),
            extension: "md".into(),
        };
        let r = req(kind, d.path(), "out copy.md");
        std::fs::write(d.path().join("doc.md"), &r.text).unwrap();
        let done = run_export(&r, &JobControl::new()).unwrap();
        assert_eq!(done.command_output.as_deref(), Some(""));
        assert!(d.path().join("out copy.md").exists());
        // failing command reports its output
        let mut bad = r.clone();
        bad.kind = ExportKind::Custom {
            name: "x".into(),
            command: "/bin/sh -c 'echo oops >&2; exit 3'".into(),
            extension: "x".into(),
        };
        let e = run_export(&bad, &JobControl::new()).unwrap_err();
        assert!(e.contains("exit code 3") && e.contains("oops"), "{e}");
    }

    // Codex review P1: front matter cannot inject commands.
    #[cfg(unix)]
    #[test]
    fn custom_command_values_are_not_interpreted() {
        let d = tempfile::tempdir().unwrap();
        let marker = d.path().join("pwned");
        let title = format!("$(touch {m}) `touch {m}` \"; touch {m}; ' %PATH%", m = marker.display());
        let text = format!("---\ntitle: {}\n---\n# x\n", title.replace('"', "\\\""));
        let mut r = ExportRequest::new(
            ExportKind::Custom {
                name: "echo".into(),
                command: "echo \"${title}\" '${title}' ${title}".into(),
                extension: "txt".into(),
            },
            text,
            Some(d.path().join("doc.md")),
            d.path().join("out.txt"),
            Theme::light(),
        );
        r.after_command = Some("echo ${title}".into());
        let done = run_export(&r, &JobControl::new()).unwrap();
        assert!(!marker.exists(), "a substituted value was executed");
        let out = done.command_output.unwrap();
        assert!(out.contains("$(touch"), "{out}");
    }

    #[test]
    fn tile_paths_avoid_existing_files() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("r.png");
        assert_eq!(tile_paths(&out, 1).unwrap(), vec![out.clone()]);
        let p = tile_paths(&out, 3).unwrap();
        assert_eq!(p[1], d.path().join("r-2.png"));
        std::fs::write(d.path().join("r-3.png"), b"unrelated").unwrap();
        let p = tile_paths(&out, 3).unwrap();
        assert_eq!(p[0], out);
        assert_eq!(p[1], d.path().join("r.1-2.png"));
        assert_eq!(p[2], d.path().join("r.1-3.png"));
    }

    #[test]
    fn tile_names_exhausted_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("r.png");
        std::fs::write(d.path().join("r-2.png"), b"x").unwrap();
        for k in 1..=999 {
            std::fs::write(d.path().join(format!("r.{k}-2.png")), b"x").unwrap();
        }
        assert!(tile_paths(&out, 2).is_err());
    }

    #[test]
    fn nothing_is_published_after_cancel() {
        let d = tempfile::tempdir().unwrap();
        let c = JobControl::new();
        c.cancel();
        assert!(publish(&d.path().join("x"), b"x", &c).is_err());
        assert!(!d.path().join("x").exists());
    }
}

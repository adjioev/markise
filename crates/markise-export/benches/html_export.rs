//! In-process HTML export: parse + `render_document`, the work `markise-cli html` does without
//! process startup and file I/O (`benchmarks/html/README.md`, which also has the per-process
//! comparison with other CommonMark programs).
//!
//! Inputs: the `markise-corpus` Mixed profile (seed 42) at 128 KiB, 1 MiB and 10 MiB, plus every
//! `*.md` in `$MARKISE_BENCH_HTML_CORPUS` when it is set (for example `target/bench-html/corpus`
//! after `cargo xtask bench-html --fetch-only`).
//!
//! Two settings, as in the CLI comparison: `comparable` = `--trusted --no-highlight
//! --no-diagrams`; `defaults` = `markise-cli html` without flags (only up to 1 MiB: the default
//! export renders every math block to SVG, which takes seconds on the 10 MiB file).

use criterion::{Criterion, criterion_group, criterion_main};
use markise_corpus::{Profile, generate_profile};
use markise_export::{CodeHighlight, HtmlOptions, render_document};
use markise_md::{Document, ParseOptions};

/// Above the 1 MiB input (the generator writes slightly more than asked), below the 10 MiB one.
const DEFAULTS_MAX_BYTES: usize = 2 << 20;

struct Setting {
    name: &'static str,
    diagrams: bool,
    options: HtmlOptions,
}

fn settings() -> [Setting; 2] {
    let comparable = HtmlOptions {
        trusted: true,
        highlight: CodeHighlight::Off,
        ..Default::default()
    };
    let defaults = HtmlOptions {
        highlight: CodeHighlight::Classes,
        ..Default::default()
    };
    [
        Setting {
            name: "comparable",
            diagrams: false,
            options: comparable,
        },
        Setting {
            name: "defaults",
            diagrams: true,
            options: defaults,
        },
    ]
}

/// What `markise-cli html` does between reading the file and writing the page.
fn export(text: &str, setting: &Setting) -> String {
    let options = ParseOptions {
        diagrams: setting.diagrams,
        ..ParseOptions::default()
    };
    let mut doc = Document::parse(text, options);
    let sections = doc.authoring() == Some(markise_md::SECTIONS_DIALECT);
    doc.set_export_leaves_out_section_metadata(sections);
    render_document(&doc, &setting.options)
}

fn inputs() -> Vec<(String, String)> {
    let mut inputs: Vec<(String, String)> = [
        ("corpus-128k", 128 << 10),
        ("corpus-1m", 1 << 20),
        ("corpus-10m", 10 << 20),
    ]
    .into_iter()
    .map(|(name, bytes)| (name.to_string(), generate_profile(bytes, 42, Profile::Mixed, false)))
    .collect();
    inputs.extend(fetched_corpus());
    inputs
}

fn fetched_corpus() -> Vec<(String, String)> {
    let Some(dir) = std::env::var_os("MARKISE_BENCH_HTML_CORPUS") else {
        return Vec::new();
    };
    let entries = std::fs::read_dir(&dir).expect("MARKISE_BENCH_HTML_CORPUS: a readable folder");
    let mut docs: Vec<(String, String)> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "md"))
        .filter(|path| {
            !path
                .file_stem()
                .is_some_and(|s| s.to_string_lossy().starts_with("corpus-"))
        })
        .map(|path| {
            let name = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
            (name, std::fs::read_to_string(&path).expect("a UTF-8 Markdown file"))
        })
        .collect();
    docs.sort();
    docs
}

fn bench(c: &mut Criterion) {
    let inputs = inputs();
    for setting in settings() {
        let mut group = c.benchmark_group(format!("html_export_{}", setting.name));
        group.sample_size(10);
        for (name, text) in &inputs {
            if setting.name == "defaults" && text.len() > DEFAULTS_MAX_BYTES {
                continue;
            }
            group.throughput(criterion::Throughput::Bytes(text.len() as u64));
            group.bench_function(name.as_str(), |b| b.iter(|| export(text, &setting)));
        }
        group.finish();
    }
}

criterion_group!(benches, bench);
criterion_main!(benches);

//! M0 benchmarks: parse and serialize of the 1 MB / 10 MB corpus (NFR-2/3/8), keystroke
//! re-parse in a 10 MB document (NFR-4 budget share), edits in a 1 MB task list and inline
//! parsing.
//!
//! Corpus: `scripts/gen-bench-corpus.sh` writes `benches/corpus/*.md`; when absent the same
//! deterministic text is generated in memory.

use std::hint::black_box;
use std::time::Duration;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use markise_corpus::{Profile, generate_profile};
use markise_md::inline::{InlineContext, parse_inlines};
use markise_md::{Document, ParseOptions};

fn corpus(name: &str, size: usize, profile: Profile, crlf: bool) -> String {
    let path = format!("{}/../../benches/corpus/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|_| generate_profile(size, 42, profile, crlf))
}

fn inputs() -> Vec<(&'static str, String)> {
    vec![
        ("1mb", corpus("1mb.md", 1 << 20, Profile::Mixed, false)),
        ("10mb", corpus("10mb.md", 10 << 20, Profile::Mixed, false)),
        ("tables-1mb", corpus("tables.md", 1 << 20, Profile::Tables, false)),
        ("math-1mb", corpus("math.md", 1 << 20, Profile::Math, false)),
        ("cjk-crlf-1mb", corpus("cjk-crlf.md", 1 << 20, Profile::Cjk, true)),
    ]
}

fn bench_parse_serialize(c: &mut Criterion) {
    let inputs = inputs();
    let mut g = c.benchmark_group("md");
    g.sample_size(20).measurement_time(Duration::from_secs(6));
    for (name, text) in &inputs {
        g.throughput(Throughput::Bytes(text.len() as u64));
        g.bench_with_input(BenchmarkId::new("parse", name), text, |b, t| {
            b.iter(|| Document::parse(black_box(t.as_str()), ParseOptions::default()))
        });
        let doc = Document::parse(text.as_str(), ParseOptions::default());
        assert_eq!(doc.serialize(), *text);
        g.bench_with_input(BenchmarkId::new("serialize", name), &doc, |b, d| {
            b.iter(|| black_box(d).serialize())
        });
    }
    g.finish();
}

fn bench_keystroke(c: &mut Criterion) {
    let text = corpus("10mb.md", 10 << 20, Profile::Mixed, false);
    let mut g = c.benchmark_group("md-edit");
    g.sample_size(50);
    // Typing one character in the middle of a 10 MB document, then deleting it again.
    let mid = {
        let mut m = text.len() / 2;
        while !text.is_char_boundary(m) {
            m += 1;
        }
        m
    };
    let mut doc = Document::parse(text.as_str(), ParseOptions::default());
    g.bench_function("keystroke-10mb", |b| {
        b.iter(|| {
            doc.edit(mid..mid, "x");
            doc.edit(mid..mid + 1, "");
        })
    });
    // Opening a fence near the top re-parses until it closes again (worst-ish case).
    let mut doc = Document::parse(text.as_str(), ParseOptions::default());
    let at = doc.blocks()[doc.blocks().len() / 2].span.start;
    g.bench_function("newline-10mb", |b| {
        b.iter(|| {
            doc.edit(at..at, "\n");
            doc.edit(at..at + 1, "");
        })
    });
    g.finish();
}

fn bench_inline(c: &mut Criterion) {
    let text = corpus("1mb.md", 1 << 20, Profile::Mixed, false);
    let doc = Document::parse(text.as_str(), ParseOptions::default());
    let ctx = InlineContext {
        link_defs: doc.link_defs(),
        footnotes: doc.footnote_labels().into_iter().collect(),
    };
    let mut leaves = Vec::new();
    for b in doc.blocks() {
        b.walk(&mut |b, _| {
            if !b.is_container() && !b.lines.is_empty() {
                leaves.push(b.content(doc.text()));
            }
        });
    }
    let mut g = c.benchmark_group("md-inline");
    g.sample_size(20).throughput(Throughput::Bytes(text.len() as u64));
    g.bench_function("inline-all-1mb", |b| {
        b.iter(|| {
            let mut n = 0;
            for l in &leaves {
                n += parse_inlines(black_box(l), doc.options(), &ctx).len();
            }
            n
        })
    });
    g.finish();
}

/// A 1 MB task list: a bullet and an ordered list whose items start with block syntax after
/// the box (literal task text, owner 2026-12-23).
fn task_lists_1mb() -> String {
    let mut s = String::new();
    let mut i = 0;
    while s.len() < 1 << 19 {
        s.push_str(&format!("- [ ] # task {i} words\n"));
        i += 1;
    }
    s.push('\n');
    while s.len() < 1 << 20 {
        s.push_str(&format!("{}. [x] > task {i} words\n", i + 1));
        i += 1;
    }
    s
}

/// Editing in the middle of a 1 MB task list: typing a letter, Enter with a new item, and
/// toggling a box (each undone again). Every edit re-parses one item (nested restart).
fn bench_task_list(c: &mut Criterion) {
    let text = task_lists_1mb();
    let mut g = c.benchmark_group("md-tasks");
    g.sample_size(50);
    g.bench_function("parse-1mb", |b| {
        b.iter(|| Document::parse(black_box(text.as_str()), ParseOptions::default()))
    });
    for needle in ["# task 9000 words", "> task 30000 words"] {
        let line = text.find(needle).unwrap();
        assert_eq!(
            needle.starts_with('>'),
            text[..line].contains("\n\n"),
            "{needle} in its list"
        );
        let end = line + needle.len();
        let item = if needle.starts_with('#') {
            "\n- [ ] new"
        } else {
            "\n30001. [ ] new"
        };
        // the box changes state: `[ ]` → `[x]` in the bullet list, `[x]` → `[ ]` in the ordered
        let toggled = if &text[line - 3..line - 2] == "x" { " " } else { "x" };
        let edits = [
            ("type", line + 7..line + 7, "x"),
            ("enter", end..end, item),
            ("toggle", line - 3..line - 2, toggled),
        ];
        for (what, r, ins) in edits {
            let mut doc = Document::parse(text.as_str(), ParseOptions::default());
            let undo = r.start..r.start + ins.len();
            let old = text[r.clone()].to_string();
            let kind = if needle.starts_with('#') { "bullet" } else { "ordered" };
            g.bench_function(format!("{what}-{kind}-1mb"), |b| {
                b.iter(|| {
                    doc.edit(r.clone(), ins);
                    doc.edit(undo.clone(), &old);
                })
            });
        }
    }
    g.finish();
}

/// Adversarial inputs (review P2 #6): parse + inline parse must stay linear.
fn bench_adversarial(c: &mut Criterion) {
    let mut g = c.benchmark_group("md-adversarial");
    g.sample_size(10).measurement_time(Duration::from_secs(2));
    for (name, f) in markise_corpus::adversarial() {
        let text = f(25_000);
        g.throughput(Throughput::Bytes(text.len() as u64));
        g.bench_with_input(BenchmarkId::from_parameter(name), &text, |b, t| {
            b.iter(|| {
                let doc = Document::parse(black_box(t.as_str()), ParseOptions::default());
                let ctx = InlineContext::default();
                let mut n = 0;
                for blk in doc.blocks() {
                    blk.walk(&mut |blk, _| {
                        if !blk.is_container() && !blk.lines.is_empty() {
                            n += parse_inlines(&blk.content(doc.text()), doc.options(), &ctx).len();
                        }
                    });
                }
                n
            })
        });
    }
    g.finish();
}

/// Wikilink close-search regressions: measure speed here, assert link counts in tests.
fn bench_wikilinks(c: &mut Criterion) {
    let mut g = c.benchmark_group("md-wikilinks-adversarial");
    for (name, text) in [
        ("openers", "[[".repeat(50_000)),
        ("one-close", format!("{}]]", "[[a".repeat(30_000))),
        ("nested", format!("{}{}", "[".repeat(40_000), "]".repeat(40_000))),
        ("many-links", "[[a]] ".repeat(20_000)),
    ] {
        g.throughput(Throughput::Bytes(text.len() as u64));
        g.bench_function(name, |b| {
            b.iter(|| parse_inlines(black_box(&text), &ParseOptions::default(), &InlineContext::default()))
        });
    }
    g.finish();
}

criterion_group!(
    benches,
    bench_parse_serialize,
    bench_keystroke,
    bench_task_list,
    bench_inline,
    bench_adversarial,
    bench_wikilinks
);
criterion_main!(benches);

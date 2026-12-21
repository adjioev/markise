//! `cargo bench -p markise-layout`: view-model build and first-screen layout (NFR-2/3 parts).

use criterion::{Criterion, criterion_group, criterion_main};
use std::time::Instant;

use markise_layout::block::{Images, NoImages};
use markise_layout::{DocModel, MathBox, MathQuery, MathState, ParleyShaper, testing};
use markise_theme::Theme;

/// Sections (ADR 0026): 10 MiB, a section every couple of KiB. What an edit, a frame and the
/// outline cost with them on and with no boundary at all.
fn sections(c: &mut Criterion) {
    let mut g = c.benchmark_group("sections");
    g.sample_size(30);
    let block = "---\n\n:::section-metadata\n\nid: part\nkind: reading\n\n:::\n\n## A part\n\nSome text of a paragraph that goes on for a while, as text does.\n\n";
    let n = (10 << 20) / (block.len() + 2048);
    let filler = "Some text of a paragraph that goes on for a while, as text does.\n\n".repeat(30);
    let with: String = (0..n).map(|_| format!("{block}{filler}")).collect();
    let without = with.replace("---\n\n:::section-metadata", "text\n\n:::section-metadata");
    g.bench_function("parse-10mb", |b| b.iter(|| markise_md::parse(&with).section_count()));
    g.bench_function("parse-10mb-no-boundary", |b| {
        b.iter(|| markise_md::parse(&without).section_count())
    });
    let text_at = with.len() / 2;
    let at = text_at + with[text_at..].find("paragraph").unwrap();
    for (name, src) in [("sections", &with), ("no-boundary", &without)] {
        let at = at + src[at..].find(" goes").unwrap();
        let doc = markise_md::parse(src);
        g.bench_function(format!("keystroke-{name}"), |b| {
            let mut d = doc.clone();
            let mut typed = false;
            b.iter(|| {
                if typed {
                    d.edit(at..at + 1, "");
                } else {
                    d.edit(at..at, "x");
                }
                typed = !typed;
            })
        });
    }
    let doc = std::sync::Arc::new(markise_md::parse(&with));
    g.bench_function("section-at", |b| b.iter(|| doc.section_at(at).index));
    let shown = testing::Shown::new(doc.clone());
    let mut sh = testing::parley_at(2.0);
    for on in [false, true] {
        let mut v = shown.view(Theme::light(), 700.0, 2.0);
        v.set_sections(on);
        v.scroll_to_item(shown.model.items.len() / 2);
        g.bench_function(format!("frame-warm-on-{on}"), |b| {
            b.iter(|| v.frame(800.0, 400.0, &mut sh, &NoImages).len())
        });
    }
    let mut v = shown.view(Theme::light(), 700.0, 2.0);
    v.set_sections(true);
    let rows = v.outline_row_count(None);
    g.bench_function("outline-40-rows-cold", |b| {
        b.iter(|| {
            let doc = shown.model.clone();
            v.set_model(v.doc().clone(), doc);
            (rows / 2..rows / 2 + 40)
                .filter(|&r| v.outline_row(r, None) == markise_layout::OutlineRow::Section(0))
                .count()
        })
    });
    g.finish();
}

/// The reader's folds (issue #291) on the 10 MiB corpus, paged: folding every section, a frame and
/// a keystroke with all of them folded and with none.
fn folds(c: &mut Criterion) {
    use markise_doc::{FormatDoc, PatchSet};
    let mut g = c.benchmark_group("folds");
    g.sample_size(20);
    let text = markise_corpus::generate(10 << 20, 42);
    let doc = markise_md::parse(&text);
    let shown = testing::Shown::new(std::sync::Arc::new(doc.clone()));
    let mut sh = testing::parley_at(2.0);
    let mut v = shown.view(Theme::light(), 700.0, 2.0);
    let t = Instant::now();
    let n = v.fold_all_sections();
    eprintln!(
        "folds: {n} sections folded once in {:.1} ms",
        t.elapsed().as_secs_f64() * 1e3
    );
    g.bench_function("fold-all-unfold-all-10mb", |b| {
        b.iter(|| {
            v.fold_all_sections();
            v.unfold_all()
        })
    });
    let mid = text.len() / 2;
    let at = mid + text[mid..].find(". ").unwrap();
    let placeholder: std::sync::Arc<dyn FormatDoc> = std::sync::Arc::new(markise_md::parse(""));
    for folded in [false, true] {
        // the view holds the only reference: the document is edited in place, as the editor does
        let mut v = testing::Shown::new(std::sync::Arc::new(doc.clone())).view(Theme::light(), 700.0, 2.0);
        if folded {
            v.fold_all_sections();
            v.unfold_at(at);
        }
        v.ensure_offset(at);
        v.frame(800.0, 400.0, &mut sh, &NoImages);
        g.bench_function(format!("frame-warm-folded-{folded}"), |b| {
            b.iter(|| v.frame(800.0, 400.0, &mut sh, &NoImages).len())
        });
        let mut typed = false;
        g.bench_function(format!("keystroke-model-view-folded-{folded}"), |b| {
            b.iter(|| {
                let p = if typed {
                    PatchSet::single_verbatim(at..at + 1, "")
                } else {
                    PatchSet::single_verbatim(at..at, "x")
                };
                typed = !typed;
                let mut d = v.replace_doc(placeholder.clone());
                let e = std::sync::Arc::get_mut(&mut d).expect("the only reference").apply(&p);
                let ch = v.model_mut().apply(&*d, &e);
                v.apply_change(d, &ch);
            })
        });
        eprintln!("folds: folded {folded}: total height {:.0} pt", v.total_height());
    }
    source_fold(&mut g, &mut sh);
    g.finish();
}

/// Source mode folding a 10 MiB section just under the top, then the frame that follows: the
/// folded body is passed as a unit, never laid out item by item.
fn source_fold(g: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>, sh: &mut ParleyShaper) {
    use markise_layout::highlight::NoHighlights;
    use markise_layout::source::{SourceCtx, SourceParams, SourceView};
    let body = "A line of the folded section, long enough to be a line.\n".repeat((10 << 20) / 56);
    let src = format!("## Head\n\n{body}## Next\n\nafter\n");
    let doc: std::sync::Arc<dyn markise_doc::FormatDoc> = std::sync::Arc::new(markise_md::parse(&src));
    let ctx = SourceCtx {
        doc: &doc,
        model: None,
        highlights: &NoHighlights,
    };
    let mut sv = SourceView::new(&src, SourceParams::default(), &Theme::light(), 700.0, 2.0);
    let hidden = "## Head\n".len()..src.find("## Next").unwrap();
    sv.frame(800.0, 400.0, &ctx, sh);
    g.bench_function("source-fold-10mb-section-and-frame", |b| {
        b.iter(|| {
            sv.set_hidden(vec![hidden.clone()]);
            let n = sv.frame(800.0, 400.0, &ctx, sh).len();
            sv.set_hidden(Vec::new());
            n + sv.frame(800.0, 400.0, &ctx, sh).len()
        })
    });
}

fn bench(c: &mut Criterion) {
    let mut g = c.benchmark_group("layout");
    g.sample_size(20);
    for (name, size) in [("1mb", 1usize << 20), ("10mb", 10 << 20)] {
        let text = markise_corpus::generate(size, 42);
        let doc = markise_md::parse(&text);
        g.bench_function(format!("doc-model-build-{name}"), |b| {
            // the clone keeps the measurement comparable with M1 (the document was moved in)
            b.iter(|| {
                let d = doc.clone();
                DocModel::build(&d, None)
            })
        });
        let shown = testing::Shown::new(std::sync::Arc::new(doc));
        let model = shown.model.clone();
        let mut f = testing::parley_at(2.0);
        g.bench_function(format!("first-screen-cold-{name}"), |b| {
            b.iter(|| {
                // a fresh view (empty layout cache) shapes the screen from scratch; the
                // shaper's font data stays loaded
                let mut v = shown.view(Theme::light(), 700.0, 2.0);
                v.scroll_to_item(model.items.len() / 2);
                v.frame(800.0, 400.0, &mut f, &NoImages).len()
            })
        });
    }
    // Issue #103: collapsed contents must cost no shaping work per frame.
    for count in [1_000, 10_000] {
        let src = format!(
            "<details>\n<summary>Hidden</summary>\n\n{}\n</details>\n\nAfter\n",
            "Body <kbd>Enter</kbd>.\n\n".repeat(count)
        );
        let shown = testing::Shown::new(std::sync::Arc::new(markise_md::parse(&src)));
        let mut v = shown.view(Theme::light(), 700.0, 1.0);
        let mut sh = testing::parley();
        v.frame(800.0, 400.0, &mut sh, &NoImages);
        g.bench_function(format!("collapsed-html-frame-{count}"), |b| {
            b.iter(|| v.frame(800.0, 400.0, &mut sh, &NoImages).len())
        });
        g.bench_function(format!("disclosure-toggle-{count}"), |b| {
            b.iter(|| v.toggle_expanded(0))
        });
    }
    // ADR 0025: closed callouts cost no shaping per frame, and a toggle is like a disclosure's.
    for count in [1_000, 10_000] {
        let mut src = String::new();
        for i in 0..count {
            src.push_str(&format!("> [!warning]- Title {i}\n> Body {i}.\n>\n> More.\n\n"));
        }
        let shown = testing::Shown::new(std::sync::Arc::new(markise_md::parse(&src)));
        let mut v = shown.view(Theme::light(), 700.0, 1.0);
        let mut sh = testing::parley();
        v.frame(800.0, 400.0, &mut sh, &NoImages);
        g.bench_function(format!("closed-callouts-frame-{count}"), |b| {
            b.iter(|| v.frame(800.0, 400.0, &mut sh, &NoImages).len())
        });
        g.bench_function(format!("callout-toggle-{count}"), |b| b.iter(|| v.toggle_expanded(0)));
    }
    {
        use epaint::text::{FontData, FontDefinitions};
        use markise_layout::block::{FontSet, RoleFaces, register_families};
        use markise_layout::{FontRole, ParleyShaper, StyledText, TextShaper, TextStyle};
        use markise_text::testing::TestFont;
        let primary = TestFont::new("Latin").with_range(' ', '~', 300);
        let fallback = TestFont::new("Bilingual")
            .with_range(' ', '~', 600)
            .with_range('\u{0400}', '\u{04ff}', 600);
        let mut defs = FontDefinitions::default();
        register_families(
            &mut defs,
            &FontSet {
                body: RoleFaces {
                    regular: vec![
                        (
                            "primary".into(),
                            std::sync::Arc::new(FontData::from_owned(primary.build())),
                        ),
                        (
                            "fallback".into(),
                            std::sync::Arc::new(FontData::from_owned(fallback.build())),
                        ),
                    ],
                    bold: vec![],
                },
                ..Default::default()
            },
        );
        let mut sh = ParleyShaper::from_font_definitions(&defs);
        let sample = "React получает props и обновляет DOM после commit. ".repeat(20);
        let mut sequence = 0u32;
        g.bench_function("mixed-script-edit-shape", |b| {
            b.iter(|| {
                sequence = sequence.wrapping_add(1);
                let job = StyledText::single(
                    format!("{sample}{sequence}"),
                    TextStyle::new(16.0, 24.0, FontRole::Body, epaint::Color32::BLACK),
                );
                sh.shape(&job, Some(700.0)).size()
            })
        });
    }
    math_first_screen(&mut g);
    // diagram label metrics (ADR 0009 §4): measured on the UI thread once per theme/font change
    let mut f = testing::parley_at(2.0);
    g.bench_function("diagram-label-metrics", |b| {
        b.iter(|| markise_layout::block::label_metrics(&mut f))
    });
    g.finish();
}

/// Math through the real renderer (ADR 0008): the math-heavy 1 MB corpus, first screen (formulas
/// pending: what the user sees first), then the time until every visible formula is rendered and
/// the screen laid out again.
struct RealMath(markise_blocks::math::MathService);

impl Images for RealMath {
    fn state(&self, _src: &str) -> markise_layout::block::ImageState {
        markise_layout::block::ImageState::Pending
    }

    fn math(&self, q: &MathQuery) -> MathState {
        use markise_blocks::math::{MathImageLookup, MathMode, MathRequest};
        let req = MathRequest {
            tex: q.tex.to_string(),
            mode: if q.display { MathMode::Display } else { MathMode::Inline },
            px_per_em: q.px_per_em,
            color: q.color.to_srgba_unmultiplied(),
            max_width: q.max_width,
        };
        if q.measure {
            return match self.0.measure(&req) {
                markise_blocks::math::MathMeasure::Ready { width, ascent, descent } => MathState::Ready(MathBox {
                    key: 0,
                    size: [0, 0],
                    baseline: 0.0,
                    pad: 0.0,
                    width,
                    ascent,
                    descent,
                }),
                markise_blocks::math::MathMeasure::Empty => MathState::Empty,
                markise_blocks::math::MathMeasure::Failed(e) => MathState::Failed(e.to_string()),
                markise_blocks::math::MathMeasure::Pending => MathState::Pending,
            };
        }
        match self.0.get(&req) {
            MathImageLookup::Ready(i) => MathState::Ready(MathBox {
                key: i.key,
                size: i.size,
                baseline: i.baseline,
                pad: i.pad as f32,
                width: i.width,
                ascent: i.ascent,
                descent: i.descent,
            }),
            MathImageLookup::Empty => MathState::Empty,
            MathImageLookup::Failed(e) => MathState::Failed(e.to_string()),
            MathImageLookup::Pending => MathState::Pending,
        }
    }
}

fn math_first_screen(g: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>) {
    let text = markise_corpus::generate_profile(1 << 20, 42, markise_corpus::Profile::Math, false);
    let shown = testing::Shown::new(std::sync::Arc::new(markise_md::parse(&text)));
    let mut f = testing::parley_at(2.0);
    // one-off: cold renderer, first screen until all formulas are drawn
    {
        let svc = RealMath(markise_blocks::math::MathService::new(std::sync::Arc::new(|| {})).unwrap());
        let t = Instant::now();
        let mut v = shown.view(Theme::light(), 700.0, 2.0);
        v.frame(800.0, 400.0, &mut f, &svc);
        let first = t.elapsed();
        while svc.0.busy() {
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
        v.math_changed();
        let n = v.frame(800.0, 400.0, &mut f, &svc).len();
        eprintln!(
            "math-1mb: first screen (formulas pending) {first:?}; all visible formulas rendered and laid out after {:?} ({n} items, {} formulas)",
            t.elapsed(),
            svc.0.stats().rendered
        );
    }
    g.bench_function("first-screen-cold-math-1mb", |b| {
        b.iter(|| {
            let mut v = shown.view(Theme::light(), 700.0, 2.0);
            v.frame(800.0, 400.0, &mut f, &NoImages).len()
        })
    });
}

/// ADR 0005 T4: theme fonts on the parley path. A plan of four `@font-face` faces (synthetic,
/// Latin) with the body and mono stacks naming them: what installing it costs on the UI thread
/// (no file I/O: the worker loaded the faces), and a cold first screen of the 1 MB corpus
/// shaped with the theme faces versus egui's bundled faces alone.
fn theme_fonts(c: &mut Criterion) {
    use markise_layout::ParleyShaper;
    use markise_layout::text::ParleyFontPlan;
    let mut g = c.benchmark_group("theme-fonts");
    g.sample_size(20);
    let defs = testing::font_definitions();
    let plan = theme_plan();
    g.bench_function("parley-set-fonts-4-faces", |b| {
        let mut s = ParleyShaper::from_font_definitions(&defs);
        b.iter(|| s.set_fonts(&defs, &plan))
    });
    let text = markise_corpus::generate(1 << 20, 42);
    let shown = testing::Shown::new(std::sync::Arc::new(markise_md::parse(&text)));
    let middle = shown.model.items.len() / 2;
    for (name, plan) in [("bundled", ParleyFontPlan::default()), ("theme-faces", plan)] {
        g.bench_function(format!("parley-first-screen-cold-1mb-{name}"), |b| {
            b.iter(|| {
                // a fresh shaper per iteration: nothing cached from the previous screen
                let mut s = ParleyShaper::with_fonts(&defs, &plan);
                s.set_scale(2.0);
                let mut v = shown.view(Theme::light(), 700.0, 2.0);
                v.scroll_to_item(middle);
                v.frame(800.0, 400.0, &mut s, &NoImages).len()
            })
        });
    }
}

/// Body (regular, bold, italic) and mono faces as a theme worker would load them.
fn theme_plan() -> markise_layout::text::ParleyFontPlan {
    use markise_layout::text::{ParleyFontPlan, PlanEntry};
    use markise_text::testing::TestFont;
    use markise_text::{FaceRule, FaceSlope, FaceSource, LoadPolicy, LoadedFace};
    let face = |family: &str, weight: u16, italic: bool, advance: u16| {
        let bytes = TestFont::new(family)
            .style(weight, italic)
            .with_range(' ', '~', advance)
            .build();
        let slope = if italic { FaceSlope::Italic } else { FaceSlope::Normal };
        let rule = FaceRule::new(family, vec![FaceSource::Bytes(std::sync::Arc::new(bytes))])
            .weight(f32::from(weight), f32::from(weight))
            .slope(slope);
        LoadedFace::load(&rule, &LoadPolicy::default(), None).expect("synthetic face loads")
    };
    ParleyFontPlan {
        faces: vec![
            face("Prose", 400, false, 500),
            face("Prose", 700, false, 560),
            face("Prose", 400, true, 480),
            face("Code", 400, false, 600),
        ],
        body: vec![PlanEntry::Theme("Prose".into())],
        mono: vec![PlanEntry::Theme("Code".into())],
        ..ParleyFontPlan::default()
    }
}

/// ADR 0005 T5: what the remaining-text work costs. Cut positions of a 200 KiB line (with
/// spaces: normal cuts; without: forced cuts), the block's base direction, and shaping a code
/// block with tabs (one space probe per style) against the same block indented with spaces.
fn remaining_text(c: &mut Criterion) {
    use epaint::Color32;
    use markise_doc::Span;
    use markise_layout::TextShaper;
    use markise_layout::model::pieces::{first_strong_rtl, line_pieces};
    use markise_layout::text::{FontRole, StyledText, TextStyle};
    let mut g = c.benchmark_group("remaining-text");
    g.sample_size(20);
    let spaced = "مرحبا world 123 (a b) ".repeat(200 * 1024 / 26);
    let solid = "ب".repeat(100 * 1024);
    for (name, line) in [("spaced", &spaced), ("solid", &solid)] {
        g.bench_function(format!("cut-200kib-line-{name}"), |b| {
            b.iter(|| {
                let mut out = Vec::new();
                line_pieces(line, Span::new(0, line.len()), &mut out);
                out.len()
            })
        });
    }
    let neutral = "123 456 ".repeat(8 * 1024);
    g.bench_function("base-direction-64kib-neutral", |b| {
        b.iter(|| first_strong_rtl([neutral.as_str()]))
    });
    let style = TextStyle::new(14.0, 20.0, FontRole::Mono, Color32::BLACK);
    for (name, indent) in [("tabs", "\t\t"), ("spaces", "        ")] {
        let code: String = (0..64).map(|i| format!("{indent}let x{i} = {i};\n")).collect();
        let text = StyledText::single(code, style.clone());
        g.bench_function(format!("parley-shape-code-64-lines-{name}"), |b| {
            let mut p = testing::parley();
            b.iter(|| p.shape(&text, None).line_count())
        });
    }
}

criterion_group!(benches, sections, folds, bench, theme_fonts, remaining_text);
criterion_main!(benches);

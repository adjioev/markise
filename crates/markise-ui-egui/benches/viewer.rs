//! Headless M1 measurements (`cargo bench -p markise-ui-egui --bench viewer`):
//!
//! - NFR-2 / NFR-3: open the 1 MB / 10 MB corpus to the first rendered frame — background
//!   read + parse + view model, then the first full egui frame of the real app UI (layout of
//!   the viewport, paint, tessellation). GPU upload/present is not included (no window).
//! - NFR-5: per-frame CPU time while wheel-scrolling through the 10 MB document (p50/p99/max);
//!   also a "jump" series (scrollbar drags to random positions).
//! - NFR-4 (ADR 0005 T7): keystroke → frame while typing in the middle of the 10 MB document
//!   (letters, Backspace, Enter, arrows, IME preedits and commits), per kind and overall.
//! - ADR 0005 T8: the same typing and wheel scrolling with an accessibility client (egui
//!   builds the AccessKit tree every frame); the platform adapter's own work is not included.
//! - NFR-6 / NFR-7: resident memory after opening (process RSS, headless: no GPU driver).
//! - NFR-10: repaints requested after the document settled with no input.
//! - ADR 0028: the same typing with spelling off and on (the system's checker), each on a
//!   freshly opened document; `cargo bench -p markise-ui-egui --bench viewer -- spelling` runs
//!   only this pair; `-- paragraph` only the pairs in one 10 MB paragraph and one 10 MiB line (issue #302),
//!   `-- line` only the latter.
//!
//! Runs the same `MarkiseApp::ui` as the desktop app, on a plain `egui::Context`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Context, Event, MouseWheelSource, MouseWheelUnit, Pos2, RawInput, TouchPhase, ViewportId, vec2};
use markise_corpus::{Profile, generate_profile};
use markise_ui_egui::{AppOptions, MarkiseApp, rss_mb};

const W: f32 = 1100.0;
const H: f32 = 780.0;

fn raw(events: Vec<Event>) -> RawInput {
    RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(W, H))),
        events,
        ..Default::default()
    }
}

/// AccessKit nodes in the last frame's tree update (0 without an accessibility client).
static TREE_NODES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn frame(ctx: &Context, app: &mut MarkiseApp, events: Vec<Event>) -> (Duration, Duration) {
    let t = Instant::now();
    let mut out = ctx.run_ui(raw(events), |ui| app.ui(ui));
    let nodes = out
        .platform_output
        .accesskit_update
        .as_ref()
        .map_or(0, |u| u.nodes.len());
    TREE_NODES.store(nodes, std::sync::atomic::Ordering::Relaxed);
    out.textures_delta.clear(); // headless: no renderer to apply them to
    let _prims = ctx.tessellate(out.shapes, out.pixels_per_point);
    (t.elapsed(), out.viewport_output[&ViewportId::ROOT].repaint_delay)
}

fn corpus(name: &str, size: usize, profile: Profile) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../benches/corpus");
    let p = dir.join(name);
    if !p.exists() {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&p, generate_profile(size, 42, profile, false)).unwrap();
    }
    p
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

/// The glyph atlas after the scrolling runs (pages, glyphs, raster and upload work).
fn print_atlas(s: &markise_ui_egui::text_paint::AtlasStats) {
    println!(
        "  glyph atlas: {} mono + {} colour pages, {} glyphs, {} rasterised, {} pages evicted, \
         {} KiB uploaded, {} KiB CPU, {} KiB GPU",
        s.mono_pages,
        s.color_pages,
        s.glyphs,
        s.rasterised,
        s.evicted_pages,
        s.uploaded_bytes >> 10,
        s.cpu_bytes >> 10,
        s.gpu_bytes >> 10
    );
}

/// App options of every run.
fn bench_options() -> AppOptions {
    AppOptions::default()
}

/// Starts an app, waits until the fonts are in, then opens `path` and measures to the first
/// frame that paints the document.
fn open(path: &Path) -> (Context, MarkiseApp, f64) {
    open_with(path, bench_options())
}

/// [`open`] with these options.
fn open_with(path: &Path, opts: AppOptions) -> (Context, MarkiseApp, f64) {
    let ctx = Context::default();
    let mut app = MarkiseApp::new(opts);
    frame(&ctx, &mut app, vec![]); // installs fonts
    frame(&ctx, &mut app, vec![]);
    let t = Instant::now();
    app.open(path.to_path_buf());
    loop {
        frame(&ctx, &mut app, vec![]);
        if app.model().is_some() && !app.is_loading() {
            break;
        }
        std::thread::sleep(Duration::from_micros(200));
        assert!(t.elapsed() < Duration::from_secs(30));
    }
    (ctx, app, t.elapsed().as_secs_f64() * 1e3)
}

/// Memory of one document in a fresh process: open, scroll through, report RSS.
fn child(path: &Path) {
    let (ctx, mut app, _) = open(path);
    let after_open = rss_mb();
    let center = Pos2::new(W * 0.6, H * 0.5);
    frame(&ctx, &mut app, vec![Event::PointerMoved(center)]);
    for _ in 0..300 {
        let ev = Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, -200.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Default::default(),
        };
        frame(&ctx, &mut app, vec![ev]);
    }
    println!("{after_open} {}", rss_mb());
}

fn key(k: egui::Key) -> Event {
    Event::Key {
        key: k,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }
}

fn preedit(s: &str) -> Event {
    Event::Ime(egui::ImeEvent::Preedit {
        text: s.into(),
        active_range_chars: None,
    })
}

/// One step of the NFR-4 keystroke script: its kind and the events of its frame. Letters,
/// Backspace, Enter, arrows and IME compositions (three preedit frames, then the clearing
/// preedit and the commit in one frame, as winit delivers them).
fn keystroke(i: usize) -> (&'static str, Vec<Event>) {
    let ime = ["に", "にほ", "にほん"];
    match i % 50 {
        45..=47 => ("ime preedit", vec![preedit(ime[i % 50 - 45])]),
        48 => (
            "ime commit",
            vec![preedit(""), Event::Ime(egui::ImeEvent::Commit("日本".into()))],
        ),
        29 => ("enter", vec![key(egui::Key::Enter)]),
        n if n % 10 == 9 => ("backspace", vec![key(egui::Key::Backspace)]),
        n if n % 13 == 12 => ("arrow", vec![key(egui::Key::ArrowDown)]),
        n if n % 7 == 6 => ("arrow", vec![key(egui::Key::ArrowLeft)]),
        _ => (
            "letter",
            vec![Event::Text(((b'a' + (i % 26) as u8) as char).to_string())],
        ),
    }
}

/// NFR-4: keystroke → frame (input, edit, layout, paint, tessellation) in the middle of the
/// 10 MB document, p99 < 16 ms; per kind and overall.
fn type_10mb(ctx: &Context, app: &mut MarkiseApp, label: &str) {
    type_n(ctx, app, label, 1000);
}

/// [`type_10mb`] with `n` keystrokes.
fn type_n(ctx: &Context, app: &mut MarkiseApp, label: &str, n: usize) {
    let at = {
        let v = app.viewer().unwrap();
        let text = v.ed.session.text();
        let mut p = text.len() / 2;
        while !text.is_char_boundary(p) || !text[p..].starts_with(|c: char| c.is_ascii_lowercase()) {
            p += 1;
        }
        p
    };
    let v = app.viewer().unwrap();
    let item = v.model().item_at_offset(at);
    v.ed.view.scroll_to_item(item.saturating_sub(1));
    frame(ctx, app, vec![]);
    let p = Pos2::new(W * 0.5, H * 0.3);
    let click = |pressed| Event::PointerButton {
        pos: p,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    frame(ctx, app, vec![Event::PointerMoved(p), click(true), click(false)]);
    for _ in 0..3 {
        frame(ctx, app, vec![]);
    }
    let len0 = app.viewer().unwrap().ed.session.text().len();
    let mut kinds: std::collections::BTreeMap<&str, Vec<f64>> = Default::default();
    let mut all = Vec::new();
    for i in 0..n {
        let (kind, events) = keystroke(i);
        let (t, _) = frame(ctx, app, events);
        let ms = t.as_secs_f64() * 1e3;
        kinds.entry(kind).or_default().push(ms);
        all.push(ms);
    }
    let grew = app.viewer().unwrap().ed.session.text().len() as isize - len0 as isize;
    println!("typing in the middle of the 10 MB document{label}, {n} keystroke frames (document Δ{grew} B):");
    for (kind, mut v) in kinds {
        let n = v.len();
        let (p50, p99, max) = (pct(&mut v, 0.5), pct(&mut v, 0.99), pct(&mut v, 1.0));
        println!("  {kind:<12} n={n:<4} p50 {p50:.2} ms, p99 {p99:.2} ms, max {max:.2} ms");
    }
    let (p50, p99, max) = (pct(&mut all, 0.5), pct(&mut all, 0.99), pct(&mut all, 1.0));
    let nodes = TREE_NODES.load(std::sync::atomic::Ordering::Relaxed);
    if nodes > 0 {
        println!("  AccessKit tree: {nodes} nodes in the last frame's update");
    }
    println!(
        "keystroke → frame 10 MB{label}: p50 {p50:.2} ms, p99 {p99:.2} ms, max {max:.2} ms (NFR-4 p99 < 16 ms) -> {}",
        if p99 < 16.0 { "OK" } else { "OVER" }
    );
}

fn main() {
    if std::env::args().any(|a| a == "--list") {
        return; // `cargo test --benches` probes the harness
    }
    if let Ok(p) = std::env::var("MARKISE_BENCH_CHILD") {
        child(&PathBuf::from(p));
        return;
    }
    let one = corpus("1mb.md", 1 << 20, Profile::Mixed);
    let ten = corpus("10mb.md", 10 << 20, Profile::Mixed);
    if std::env::args().any(|a| a == "line") {
        type_with_spelling(&one_line());
        return;
    }
    if std::env::args().any(|a| a == "paragraph") {
        type_with_spelling(&one_paragraph());
        type_with_spelling(&one_line());
        return;
    }
    if std::env::args().any(|a| a == "spelling") {
        type_with_spelling(&ten);
        type_with_spelling(&one_paragraph());
        type_with_spelling(&one_line());
        return;
    }

    println!("M1 headless measurements (release, {})", std::env::consts::ARCH);
    for (label, path, budget, mem_budget) in [("1 MB", &one, 200.0, 80), ("10 MB", &ten, 1000.0, 300)] {
        let mut runs = Vec::new();
        for _ in 0..5 {
            let (_ctx, app, ms) = open(path);
            runs.push(ms);
            drop(app);
        }
        let med = pct(&mut runs, 0.5);
        println!(
            "open {label} to first rendered frame: median {med:.1} ms (runs {:?}) budget {budget} ms -> {}",
            runs.iter().map(|x| format!("{x:.0}")).collect::<Vec<_>>(),
            if med < budget { "OK" } else { "OVER" }
        );
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .env("MARKISE_BENCH_CHILD", path)
            .output()
            .unwrap();
        let s = String::from_utf8_lossy(&out.stdout);
        let mut it = s.split_whitespace();
        let (a, b) = (it.next().unwrap_or("?"), it.next().unwrap_or("?"));
        println!(
            "  RSS in a fresh process (headless, no window/GPU driver): {a} MB after open, {b} MB after scrolling 60k pt; budget {mem_budget} MB for the whole app"
        );
    }

    // ---- scrolling the 10 MB document (from item 2000: past the corpus's very tall [TOC])
    let (ctx, mut app, _) = open(&ten);
    app.viewer().unwrap().ed.view.scroll_to_item(2000);
    let center = Pos2::new(W * 0.6, H * 0.5);
    frame(&ctx, &mut app, vec![Event::PointerMoved(center)]);
    let mut times = Vec::new();
    for _ in 0..600 {
        let ev = Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, -60.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Default::default(),
        };
        let (t, _) = frame(&ctx, &mut app, vec![ev]);
        times.push(t.as_secs_f64() * 1e3);
        if std::env::var_os("MARKISE_BENCH_DEBUG").is_some() && t.as_secs_f64() > 0.005 {
            let v = app.viewer().unwrap();
            eprintln!(
                "slow frame {} {:.1}ms anchor={:?} laid_out={} cache={}",
                times.len(),
                t.as_secs_f64() * 1e3,
                v.ed.view.anchor(),
                v.ed.view.laid_out.len(),
                v.ed.view.cache.len()
            );
        }
    }
    let (p50, p99, max) = (pct(&mut times, 0.5), pct(&mut times, 0.99), pct(&mut times, 1.0));
    let anchor = app.viewer().unwrap().ed.view.anchor();
    println!("  (scrolled from item 2000 to item {} of the 10 MB document)", anchor.0);
    println!(
        "wheel scroll 10 MB, 600 frames: p50 {p50:.2} ms, p99 {p99:.2} ms, max {max:.2} ms (60 fps budget 16.7 ms, 120 fps 8.3 ms) -> {}",
        if p99 < 8.3 {
            "OK (CPU side)"
        } else if p99 < 16.7 {
            "OK at 60 fps (CPU side)"
        } else {
            "OVER"
        }
    );
    // jumps: scrollbar drags to pseudo-random positions (each frame lays out a new screen)
    let mut times = Vec::new();
    let mut seed = 12345u64;
    for _ in 0..200 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let y = 30.0 + ((seed >> 33) as f32 / (1u64 << 31) as f32) * (H - 80.0);
        let p = Pos2::new(W - 4.0, y);
        let evs = vec![
            Event::PointerMoved(p),
            Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
            Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            },
        ];
        // the jump is applied and the new screen laid out in this frame
        let (t, _) = frame(&ctx, &mut app, evs);
        times.push(t.as_secs_f64() * 1e3);
    }
    let (p50, p99, max) = (pct(&mut times, 0.5), pct(&mut times, 0.99), pct(&mut times, 1.0));
    println!(
        "scrollbar jump 10 MB, 200 jumps (frame that lays out the new screen): p50 {p50:.2} ms, p99 {p99:.2} ms, max {max:.2} ms"
    );
    let cache = &app.viewer().unwrap().ed.view.cache;
    println!(
        "  process RSS after scrolling: {} MB (layout cache: {} entries, ~{} MB)",
        rss_mb(),
        cache.len(),
        cache.bytes() >> 20
    );
    print_atlas(&app.glyph_atlas_stats());

    // ---- idle
    frame(&ctx, &mut app, vec![Event::PointerGone]);
    let mut delays = Vec::new();
    for _ in 0..30 {
        let (_, d) = frame(&ctx, &mut app, vec![]);
        delays.push(d);
    }
    let settled = delays.iter().rposition(|d| *d != Duration::MAX).map_or(0, |i| i + 1);
    let requested = delays.iter().skip(settled).filter(|d| **d != Duration::MAX).count();
    println!(
        "idle after input stops: animation frames until settled {settled}, repaints requested afterwards {requested} (NFR-10 wants 0)"
    );

    // ---- typing in the 10 MB document (NFR-4, ADR 0005 T7; after the idle check: the
    // focused caret blinks)
    type_10mb(&ctx, &mut app, "");

    drop(app);

    // ---- ADR 0005 T8: typing with and without an accessibility client, each on a freshly
    // opened document (a pair measured the same way), then wheel scrolling with one
    for a11y in [false, true] {
        let (ctx, mut app, _) = open(&ten);
        if a11y {
            ctx.enable_accesskit();
        }
        let label = if a11y {
            " (fresh, accessibility client)"
        } else {
            " (fresh, no accessibility client)"
        };
        type_10mb(&ctx, &mut app, label);
    }
    let (ctx, mut app, _) = open(&ten);
    ctx.enable_accesskit();
    wheel_with_accesskit(&ctx, &mut app);
    drop(app);
    type_with_spelling(&ten);
    type_with_spelling(&one_paragraph());
    type_with_spelling(&one_line());
}

/// A 10 MB document that is one paragraph (soft line breaks only; ADR 0028: spelling works
/// on the paragraph's visible segments, not on the whole paragraph).
fn one_paragraph() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../benches/corpus");
    let p = dir.join("10mb-one-paragraph.md");
    if !p.exists() {
        std::fs::create_dir_all(&dir).unwrap();
        let words = [
            "quick", "brown", "fox", "jumps", "ovr", "lazy", "dog", "and", "teh", "end",
        ];
        let mut s = String::with_capacity(10 << 20);
        let mut i = 0usize;
        while s.len() < 10 << 20 {
            for k in 0..12 {
                s.push_str(words[(i * 7 + k * 3) % words.len()]);
                s.push(' ');
            }
            s.push_str("line\n");
            i += 1;
        }
        std::fs::write(&p, s).unwrap();
    }
    p
}

/// A 10 MiB document that is one line of words (issue #302: no work proportional to the line
/// per keystroke, beyond the edit itself).
fn one_line() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../benches/corpus");
    let p = dir.join("10mb-one-line.md");
    if !p.exists() {
        std::fs::create_dir_all(&dir).unwrap();
        let words = ["quick ", "brown ", "fox ", "jumps ", "ovr ", "lazy ", "dog ", "and "];
        let mut s = String::with_capacity(10 << 20);
        let mut i = 0usize;
        while s.len() < 10 << 20 {
            s.push_str(words[i % words.len()]);
            i += 1;
        }
        s.push('\n');
        std::fs::write(&p, s).unwrap();
    }
    p
}

/// ADR 0028: typing with spelling off and on (the system's checker), each on a freshly opened
/// document.
fn type_with_spelling(ten: &Path) {
    for on in [false, true] {
        let opts = AppOptions {
            spelling: on.then(markise_ui_egui::spelling::system_backend),
            ..bench_options()
        };
        let (ctx, mut app, _) = open_with(ten, opts);
        let name = ten.file_name().and_then(|n| n.to_str()).unwrap_or("?");
        let label = format!(" ({name}, fresh, spelling {})", if on { "on" } else { "off" });
        type_n(&ctx, &mut app, &label, 1000);
        for _ in 0..20 {
            frame(&ctx, &mut app, vec![]);
            std::thread::sleep(Duration::from_millis(10));
        }
        let (words, _) = app.flagged_words(false);
        println!("  words flagged on screen after typing: {}", words.len());
        let c = app.viewer().unwrap().spelling(false).cost();
        if c.frames > 0 {
            println!(
                "  spelling on the UI thread: {} frames, mean {:.2} ms, max {:.2} ms (lookups max {:.2} ms)",
                c.frames,
                c.total.as_secs_f64() * 1e3 / c.frames as f64,
                c.max.as_secs_f64() * 1e3,
                c.lookups_max.as_secs_f64() * 1e3
            );
        }
    }
}

/// Wheel scrolling through the 10 MB document while egui builds the AccessKit tree.
fn wheel_with_accesskit(ctx: &Context, app: &mut MarkiseApp) {
    app.viewer().unwrap().ed.view.scroll_to_item(2000);
    frame(ctx, app, vec![Event::PointerMoved(Pos2::new(W * 0.6, H * 0.5))]);
    let mut times = Vec::new();
    for _ in 0..600 {
        let ev = Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, -60.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Default::default(),
        };
        times.push(frame(ctx, app, vec![ev]).0.as_secs_f64() * 1e3);
    }
    let (p50, p99, max) = (pct(&mut times, 0.5), pct(&mut times, 0.99), pct(&mut times, 1.0));
    let nodes = TREE_NODES.load(std::sync::atomic::Ordering::Relaxed);
    println!(
        "wheel scroll 10 MB with an accessibility client (fresh), 600 frames: p50 {p50:.2} ms, p99 {p99:.2} ms, \
         max {max:.2} ms ({nodes} AccessKit nodes in the last frame)"
    );
}

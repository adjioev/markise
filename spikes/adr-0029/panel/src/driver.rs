//! The driver: one scenario per process, on its own thread. It hands jobs to the UI thread (run at
//! the start of a frame), runs AppKit work on the main queue, calls the page's test entry points,
//! and writes what it measured as JSON. A watchdog ends the process whatever happens, so no window
//! and no page outlive their time (the hostile page included).

use std::net::{IpAddr, Ipv4Addr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use serde_json::{Value, json};

use crate::mac::{self, ax, capture, input, menu, panel};
use crate::timing::{Timing, percentiles};
use crate::{Args, Job, Spike, bridge};

const STEP: Duration = Duration::from_millis(10);

struct D {
    jobs: Sender<Job>,
    ctx: egui::Context,
    timing: Arc<Mutex<Timing>>,
}

pub fn start(jobs: Sender<Job>, ctx: egui::Context, timing: Arc<Mutex<Timing>>, args: Args) {
    let limit = if args.scenario == "forbidden" { 300 } else { 90 };
    watchdog(Duration::from_secs(limit));
    if args.scenario == "interactive" {
        let d = D { jobs, ctx, timing };
        std::thread::spawn(move || {
            d.open("fixture.html");
        });
        return;
    }
    std::thread::spawn(move || {
        let d = D { jobs, ctx, timing };
        d.main(|| mac::activate());
        d.wait_doc();
        let load_before = load();
        let result = run(&d, &args);
        let active = d.main(mac::is_active);
        let out = json!({
            "scenario": args.scenario, "renderer": args.renderer, "variant": args.variant,
            "load_before": load_before, "load": load(), "active_at_end": active, "result": result,
        });
        println!("SPIKE-RESULT {out}");
        if let Some(p) = &args.out {
            let _ = std::fs::write(p, serde_json::to_string_pretty(&out).unwrap());
        }
        d.main(panel::close);
        std::process::exit(0);
    });
}

fn watchdog(limit: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        eprintln!("spike: watchdog after {limit:?}");
        std::process::exit(3);
    });
}

fn load() -> [f64; 3] {
    let mut l = [0f64; 3];
    unsafe { libc::getloadavg(l.as_mut_ptr(), 3) };
    l
}

fn run(d: &D, args: &Args) -> Value {
    match args.scenario.as_str() {
        "bridge" => bridge_scenario(d),
        "focus" => focus(d),
        "rect" => rect(d),
        "overlay" => overlay(d),
        "ax" => accessibility(d),
        "typing" => typing(d),
        "idle" => idle(d),
        "crash" => crash(d),
        "forbidden" => forbidden(d),
        other => json!({ "error": format!("no scenario {other}") }),
    }
}

impl D {
    /// Runs `f` at the start of the next frame, with the app.
    fn frame<R: Send + 'static>(&self, f: impl FnOnce(&mut Spike, &egui::Context) -> R + Send + 'static) -> R {
        let (tx, rx) = channel();
        let job: Job = Box::new(move |s, c| {
            let _ = tx.send(f(s, c));
        });
        self.jobs.send(job).expect("the app");
        self.ctx.request_repaint();
        rx.recv_timeout(Duration::from_secs(20)).expect("a frame")
    }

    /// Runs `f` on the main queue, between events.
    fn main<R: Send + 'static>(&self, f: impl FnOnce() -> R + Send + 'static) -> R {
        let (tx, rx) = channel();
        mac::on_main(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(Duration::from_secs(20)).expect("the main queue")
    }

    fn frames(&self) -> u64 {
        self.timing.lock().unwrap().frames
    }

    fn wait_frames(&self, n: u64) {
        let f0 = self.frames();
        self.ctx.request_repaint();
        let end = Instant::now() + Duration::from_secs(3);
        while self.frames() < f0 + n && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(2));
            self.ctx.request_repaint();
        }
    }

    /// Waits until `f` holds; the milliseconds it took, if it did within `limit_ms`.
    fn until(&self, limit_ms: u64, f: impl Fn() -> bool) -> Option<f64> {
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(limit_ms) {
            if f() {
                return Some(t.elapsed().as_secs_f64() * 1e3);
            }
            std::thread::sleep(STEP);
        }
        None
    }

    /// The page's `spikeTest(name)`, parsed.
    fn page(&self, name: &str) -> Result<Value, String> {
        let (tx, rx) = channel();
        let name = name.to_string();
        mac::on_main(move || {
            panel::eval("return await window.spikeTest(arg);", &name, move |r| {
                let _ = tx.send(r);
            });
        });
        let text = rx.recv_timeout(Duration::from_secs(30)).map_err(|e| e.to_string())??;
        serde_json::from_str(&text).map_err(|e| e.to_string())
    }

    fn wait_doc(&self) {
        let loaded = || self.frame(|s, _| s.app.viewer().is_some_and(|v| v.ed.session.text().len() > 1_000_000));
        let end = Instant::now() + Duration::from_secs(30);
        while !loaded() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
        }
        self.wait_frames(5);
    }

    /// Opens a page in the panel and waits for its hello; the milliseconds to it.
    fn open(&self, page: &str) -> Option<f64> {
        let hellos = bridge::HELLOS.load(Ordering::SeqCst);
        let t = Instant::now();
        self.frame(|s, _| s.panel_open = true);
        let page = page.to_string();
        self.main(move || panel::open(&page));
        self.until(15_000, || bridge::HELLOS.load(Ordering::SeqCst) > hellos)?;
        self.wait_frames(2);
        Some(t.elapsed().as_secs_f64() * 1e3)
    }

    fn close(&self) {
        self.frame(|s, _| s.panel_open = false);
        self.main(panel::close);
    }

    fn key(&self, c: char) {
        self.main(move || {
            mac::activate();
            let w = key_window();
            input::key(&w, &c.to_string(), input::key_code(c), input::no_flags());
        });
    }

    fn chord(&self, c: char, flags: objc2_app_kit::NSEventModifierFlags, code: u16) {
        let flags = flags.bits();
        self.main(move || {
            mac::activate();
            let w = key_window();
            let f = objc2_app_kit::NSEventModifierFlags::from_bits_retain(flags);
            input::key(&w, &c.to_string(), code, f);
        });
        std::thread::sleep(Duration::from_millis(600));
    }

    fn doc_state(&self) -> (u64, usize) {
        self.frame(|s, _| {
            let v = s.app.viewer().expect("a document");
            (v.ed.session.revision().counter, v.ed.session.text().len())
        })
    }

    fn doc_hash(&self) -> u64 {
        self.frame(|s, _| {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            s.app.viewer().expect("a document").ed.session.text().hash(&mut h);
            h.finish()
        })
    }

    /// Puts the caret in the middle of the document, scrolled into view.
    fn caret_mid(&self) {
        self.frame(|s, _| {
            let v = s.app.viewer().expect("a document");
            let at = caret_near(v.ed.session.text(), 0.5);
            let item = v.model().item_at_offset(at);
            v.ed.view.scroll_to_item(item.saturating_sub(1));
            v.ed.set_caret(markise_doc::DocPos::new(at), false);
        });
        self.wait_frames(3);
    }
}

fn first_responder() -> String {
    let w = panel::window().expect("window");
    w.firstResponder().map_or("none".into(), |r| r.class().name().to_string_lossy().into_owned())
}

fn key_window() -> objc2::rc::Retained<objc2_app_kit::NSWindow> {
    let mtm = objc2::MainThreadMarker::new().expect("main");
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    app.keyWindow().or_else(panel::window).expect("a window")
}

/// An offset inside a word of a text line near `frac` (from benches/huge.rs).
fn caret_near(text: &str, frac: f64) -> usize {
    let b = text.as_bytes();
    let mut p = ((text.len() as f64) * frac) as usize;
    p = p.clamp(1, text.len().saturating_sub(3));
    while p + 2 < b.len() && !(b[p].is_ascii_lowercase() && b[p + 1].is_ascii_lowercase() && b[p - 1] != b'\n') {
        p += 1;
    }
    p + 1
}

fn ms(t: Instant) -> f64 {
    (t.elapsed().as_secs_f64() * 1e3 * 100.0).round() / 100.0
}

// ---- bridge (criteria: round trip, criterion 4) ----

fn bridge_scenario(d: &D) -> Value {
    let probe = Probe::start();
    let first_open_ms = d.open("fixture.html");
    let first_open_lag = probe.stop();
    let before = d.doc_hash();
    let (rev0, _) = d.doc_state();
    mac::host::STATS.big_answers_ms.lock().unwrap().clear();
    let round = d.page("roundtrip");
    let (rev1, _) = d.doc_state();
    let big = mac::host::STATS.big_answers_ms.lock().unwrap().clone();
    let apply_ms = d.frame(|s, _| s.apply_ms.clone());
    // one undo step takes the plugin's whole edit away, byte for byte
    d.frame(|s, _| {
        let v = s.app.viewer().expect("a document");
        v.ed.edit(|s| s.undo())
    });
    let after_undo = d.doc_hash();
    let slice = measure_slice_handoff(d);
    json!({
        "first_open_to_hello_ms": first_open_ms,
        "first_open_main_thread_lag_ms": first_open_lag,
        "page_round_trip": round.unwrap_or_else(|e| json!({ "error": e })),
        "revision_before": rev0, "revision_after_apply": rev1,
        "one_undo_restores_text": before == after_undo,
        "big_answer_main_thread_ms": big,
        "apply_edits_ui_thread_ms": apply_ms,
        "slice_handoff": slice,
    })
}

/// An immutable `NSString` (made by `from_str`), which is safe to hand to another thread.
struct Immutable(objc2::rc::Retained<objc2_foundation::NSString>);
unsafe impl Send for Immutable {}

/// Handing 1 MiB to the page, timed on the UI thread alone: making the engine's string and the call.
fn measure_slice_handoff(d: &D) -> Value {
    let ascii = "a".repeat(1 << 20);
    let cyrillic = "ж".repeat(1 << 19);
    let emoji = "😀".repeat(1 << 18);
    let mut out = serde_json::Map::new();
    for (name, text) in [("ascii", ascii), ("cyrillic_2_bytes", cyrillic), ("emoji_4_bytes", emoji)] {
        let mut times = Vec::new();
        for _ in 0..20 {
            let t = text.clone();
            times.push(d.main(move || {
                let json = json!({ "event": "spike.slice", "data": { "text": t } }).to_string();
                let start = Instant::now();
                panel::event(&json);
                start.elapsed().as_secs_f64() * 1e3
            }));
            std::thread::sleep(Duration::from_millis(30));
        }
        out.insert(name.to_string(), percentiles(&times));
        // the engine's string made on this thread (as the bridge worker would): the UI thread only calls
        let mut prebuilt = Vec::new();
        for _ in 0..20 {
            let json = json!({ "event": "spike.slice", "data": { "text": text } }).to_string();
            let ns = Immutable(objc2_foundation::NSString::from_str(&json));
            prebuilt.push(d.main(move || {
                let ns = ns;
                let start = Instant::now();
                panel::eval_ns("window.__markiseEvent(arg); return 1;", &ns.0, |_| {});
                start.elapsed().as_secs_f64() * 1e3
            }));
            std::thread::sleep(Duration::from_millis(30));
        }
        out.insert(format!("{name}_string_made_off_ui_thread"), percentiles(&prebuilt));
    }
    Value::Object(out)
}

// ---- focus, IME, shortcuts (criterion 2) ----

fn focus(d: &D) -> Value {
    d.caret_mid();
    d.open("fixture.html");
    let mut r = serde_json::Map::new();
    // control: the same chords with the document focused
    d.main(panel::focus_document);
    let p0 = menu::COUNTS.palette.load(Ordering::SeqCst);
    d.chord('p', input::command_shift(), input::key_code('p'));
    r.insert("control_palette_chord_from_document".into(), json!(menu::COUNTS.palette.load(Ordering::SeqCst) > p0));
    let n0 = menu::COUNTS.next_pane.load(Ordering::SeqCst);
    d.chord(input::F6_CHAR, input::function_key(), input::F6);
    r.insert("control_f6_from_document".into(), json!(menu::COUNTS.next_pane.load(Ordering::SeqCst) > n0));
    r.insert("control_f6_moved_focus_to_panel".into(), json!(d.main(panel::panel_focused)));
    d.main(panel::focus_document);
    let (rev0, _) = d.doc_state();
    let text0 = d.timing.lock().unwrap().text_events;
    let keys0 = d.timing.lock().unwrap().key_events;
    let rects = d.page("rects").unwrap_or(json!({}));
    let field = rects.get("field").cloned().unwrap_or(json!([10, 40, 100, 20]));
    let (fx, fy) = (field[0].as_f64().unwrap() + 10.0, field[1].as_f64().unwrap() + field[3].as_f64().unwrap() / 2.0);
    d.main(move || {
        mac::activate();
        let w = panel::web_window().expect("the page's window");
        if let Some(p) = panel::page_point_in_window(fx, fy) {
            input::click(&w, p);
        }
    });
    std::thread::sleep(Duration::from_millis(300));
    r.insert("click_focuses_panel".into(), json!(d.main(panel::panel_focused)));
    r.insert("page_active_element".into(), d.page("active").unwrap_or(json!(null)));
    for c in ['a', 'b', 'c'] {
        d.key(c);
    }
    std::thread::sleep(Duration::from_millis(300));
    r.insert("typed_in_field".into(), d.page("value").unwrap_or(json!(null)));
    d.chord('\u{1b}', input::no_flags(), input::ESCAPE);
    std::thread::sleep(Duration::from_millis(200));
    let (t, k) = {
        let t = d.timing.lock().unwrap();
        (t.text_events - text0, t.key_events - keys0)
    };
    r.insert("egui_text_events_while_panel_focused".into(), json!(t));
    r.insert("egui_key_events_while_panel_focused".into(), json!(k));
    let p0 = menu::COUNTS.palette.load(Ordering::SeqCst);
    d.chord('p', input::command_shift(), input::key_code('p'));
    r.insert("palette_chord_from_panel".into(), json!(menu::COUNTS.palette.load(Ordering::SeqCst) > p0));
    let saved = d.main(pasteboard_save);
    d.main(|| pasteboard_set("PASTED"));
    let to_panel0 = menu::COUNTS.to_panel.load(Ordering::SeqCst);
    d.chord('v', input::command(), input::key_code('v'));
    std::thread::sleep(Duration::from_millis(200));
    r.insert("paste_in_field".into(), d.page("value").unwrap_or(json!(null)));
    d.chord('z', input::command(), input::key_code('z'));
    std::thread::sleep(Duration::from_millis(200));
    r.insert("undo_in_field".into(), d.page("value").unwrap_or(json!(null)));
    d.main(move || pasteboard_restore(saved));
    r.insert("edit_commands_routed_to_panel".into(), json!(menu::COUNTS.to_panel.load(Ordering::SeqCst) - to_panel0));
    let (rev1, _) = d.doc_state();
    r.insert("document_untouched_while_panel_focused".into(), json!(rev0 == rev1));
    // F6: back to the document, type there, and into the panel again
    d.chord(input::F6_CHAR, input::function_key(), input::F6);
    r.insert("f6_to_document".into(), json!(!d.main(panel::panel_focused)));
    let (_, len0) = d.doc_state();
    let text_before = d.timing.lock().unwrap().text_events;
    d.key('q');
    std::thread::sleep(Duration::from_millis(500));
    let (_, len1) = d.doc_state();
    r.insert("typing_after_f6_lands_in_document".into(), json!(len1 == len0 + 1));
    r.insert("egui_text_events_after_f6".into(), json!(d.timing.lock().unwrap().text_events - text_before));
    r.insert("first_responder_after_f6".into(), json!(d.main(first_responder)));
    // the same after a click on the document
    d.main(|| {
        let w = panel::window().expect("window");
        input::click(&w, objc2_foundation::NSPoint::new(400.0, 400.0));
    });
    std::thread::sleep(Duration::from_millis(300));
    let (_, len2) = d.doc_state();
    d.key('q');
    std::thread::sleep(Duration::from_millis(500));
    let (_, len3) = d.doc_state();
    r.insert("typing_after_click_on_document_lands".into(), json!(len3 == len2 + 1));
    d.chord(input::F6_CHAR, input::function_key(), input::F6);
    r.insert("f6_to_panel".into(), json!(d.main(panel::panel_focused)));
    // a click on the document takes the keyboard back
    d.main(|| {
        let w = panel::window().expect("window");
        input::click(&w, objc2_foundation::NSPoint::new(400.0, 400.0));
    });
    std::thread::sleep(Duration::from_millis(200));
    r.insert("click_on_document_takes_keyboard".into(), json!(!d.main(panel::panel_focused)));
    r.insert("app_was_active".into(), json!(d.main(mac::is_active)));
    Value::Object(r)
}

type Saved = Vec<Vec<(String, Vec<u8>)>>;

fn pasteboard_save() -> Saved {
    use objc2_app_kit::NSPasteboard;
    let pb = NSPasteboard::generalPasteboard();
    let items = pb.pasteboardItems().map(|i| i.to_vec()).unwrap_or_default();
    items
        .iter()
        .map(|item| {
            let types = item.types().to_vec();
            types
                .iter()
                .filter_map(|t| item.dataForType(t).map(|d| (t.to_string(), d.to_vec())))
                .collect()
        })
        .collect()
}

fn pasteboard_set(text: &str) {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    pb.setString_forType(&objc2_foundation::NSString::from_str(text), unsafe { NSPasteboardTypeString });
}

fn pasteboard_restore(saved: Saved) {
    use objc2::AnyThread;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboard, NSPasteboardItem};
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let items: Vec<_> = saved
        .into_iter()
        .map(|kinds| {
            let item = NSPasteboardItem::init(NSPasteboardItem::alloc());
            for (t, bytes) in kinds {
                let data = objc2_foundation::NSData::with_bytes(&bytes);
                item.setData_forType(&data, &objc2_foundation::NSString::from_str(&t));
            }
            item
        })
        .collect();
    let writers: Vec<_> = items.iter().map(|i| ProtocolObject::from_ref(&**i)).collect();
    pb.writeObjects(&objc2_foundation::NSArray::from_slice(&writers));
}

// ---- the panel follows its place (criterion 1) ----

/// Where the page is on screen against where the panel's body is: edge offsets in points.
fn check_place(d: &D) -> Value {
    let body = d.frame(|s, _| *s.body.lock().unwrap());
    let Some([x, y, w, h]) = body else { return json!({ "error": "no body" }) };
    let picture = d.main(|| {
        let window = panel::window()?;
        let view = panel::view()?;
        let content = window.convertRectToScreen(view.convertRect_toView(view.bounds(), None));
        let mtm = objc2::MainThreadMarker::new().expect("main");
        let screens = objc2_app_kit::NSScreen::screens(mtm);
        let primary = screens.firstObject()?.frame();
        let top = primary.size.height - (content.origin.y + content.size.height);
        let bounds = objc2_core_foundation::CGRect::new(
            objc2_core_foundation::CGPoint::new(content.origin.x, top),
            objc2_core_foundation::CGSize::new(content.size.width, content.size.height),
        );
        capture::screen(bounds, window.windowNumber() as u32)
    });
    let Some(p) = picture else { return json!({ "error": "no picture of the window" }) };
    let row = (y + h * 0.15) as usize;
    let col = (x + w * 0.85) as usize;
    let center = p.pixel((x + w * 0.85) as usize, (y + h * 0.15) as usize);
    let (Some((l, r)), Some((t, b))) = (p.page_run_x(row), p.page_run_y(col)) else {
        return json!({ "page_visible": false, "body": [x, y, w, h], "pixel_at_scan": center });
    };
    let edges = [l as f64 - x, (r + 1) as f64 - (x + w), t as f64 - y, (b + 1) as f64 - (y + h)];
    let worst = edges.iter().fold(0f64, |m, e| m.max(e.abs()));
    json!({ "page_visible": true, "edge_offsets_pt": edges, "worst_pt": worst, "body": [x, y, w, h] })
}

fn worst_of(v: &Value) -> f64 {
    v.get("worst_pt").and_then(Value::as_f64).unwrap_or(f64::INFINITY)
}

fn set_window_size(d: &D, w: f64, h: f64) {
    d.main(move || {
        let window = panel::window().expect("window");
        let mut f = window.frame();
        f.size = objc2_foundation::NSSize::new(w, h);
        window.setFrame_display(f, true);
    });
}

fn rect(d: &D) -> Value {
    d.open("fixture.html");
    std::thread::sleep(Duration::from_millis(300));
    let mut steps = Vec::new();
    let mut step = |d: &D, name: &str| {
        d.wait_frames(1);
        let one = check_place(d);
        d.wait_frames(2);
        std::thread::sleep(Duration::from_millis(100));
        let settled = check_place(d);
        steps.push(json!({ "step": name, "after_1_frame": one, "settled": settled }));
    };
    step(d, "initial");
    for (w, h) in [(1000.0, 700.0), (1400.0, 900.0), (1300.0, 800.0)] {
        set_window_size(d, w, h);
        step(d, &format!("window {w}x{h}"));
    }
    // a splitter drag on the panel's left edge, made of mouse events
    let edge = d.frame(|s, c| s.body.lock().unwrap().map(|b| (b[0] / c.zoom_factor() as f64, b[1])));
    if let Some((ex, ey)) = edge {
        let drag = |kind: objc2_app_kit::NSEventType, x: f64| {
            d.main(move || {
                let w = panel::window().expect("window");
                let h = panel::view().expect("view").bounds().size.height;
                input::mouse(&w, kind, objc2_foundation::NSPoint::new(x, h - ey - 200.0));
            });
        };
        drag(objc2_app_kit::NSEventType::MouseMoved, ex - 1.0);
        d.wait_frames(2);
        drag(objc2_app_kit::NSEventType::LeftMouseDown, ex - 1.0);
        for k in 1..=6 {
            drag(objc2_app_kit::NSEventType::LeftMouseDragged, ex - 1.0 - 20.0 * k as f64);
            step(d, &format!("splitter drag {k}"));
        }
        drag(objc2_app_kit::NSEventType::LeftMouseUp, ex - 121.0);
    }
    d.frame(|s, _| s.app.set_zoom(1.5));
    step(d, "zoom 1.5");
    d.frame(|s, _| s.app.set_zoom(1.0));
    step(d, "zoom 1.0");
    d.main(|| panel::window().expect("window").toggleFullScreen(None));
    std::thread::sleep(Duration::from_millis(2500));
    step(d, "full screen");
    d.main(|| panel::window().expect("window").toggleFullScreen(None));
    std::thread::sleep(Duration::from_millis(2500));
    step(d, "full screen off");
    let worst_settled = steps.iter().map(|s| worst_of(&s["settled"])).fold(0f64, f64::max);
    let worst_one = steps.iter().map(|s| worst_of(&s["after_1_frame"])).fold(0f64, f64::max);
    let frames_set = panel::EVENTS.frames_set.load(Ordering::Relaxed);
    json!({ "steps": steps, "worst_settled_pt": worst_settled, "worst_after_1_frame_pt": worst_one,
            "view_frames_set": frames_set, "frames": d.frames() })
}

// ---- egui over the panel: the snapshot stands in ----

fn overlay(d: &D) -> Value {
    d.open("fixture.html");
    std::thread::sleep(Duration::from_millis(300));
    let t = Instant::now();
    d.frame(|s, _| s.overlay = true);
    let shown = d.until(3000, || d.frame(|s, _| s.snapshot_shown_at.is_some()));
    d.wait_frames(2);
    let with_overlay = check_place(d);
    let main_ms = d.frame(|s, _| s.snapshot_main_ms.clone());
    d.frame(|s, _| s.overlay = false);
    d.wait_frames(2);
    std::thread::sleep(Duration::from_millis(100));
    let after = check_place(d);
    json!({ "snapshot_shown_after_ms": shown, "total_ms": ms(t), "snapshot_ui_thread_ms": main_ms,
            "with_overlay": with_overlay, "after": after })
}

// ---- screen reader (criterion 7) ----

fn accessibility(d: &D) -> Value {
    d.open("fixture.html");
    // the first question wakes AccessKit up; its tree comes with a later frame
    let first = d.main(ax_trees);
    for _ in 0..10 {
        d.wait_frames(1);
        std::thread::sleep(Duration::from_millis(100));
    }
    let tree = d.main(ax_trees);
    let trusted = ax::trusted();
    let served = if trusted { ax::as_server_sees(std::process::id() as i32, 600) } else { Vec::new() };
    let has = |lines: &[String], s: &str| lines.iter().any(|l| l.contains(s));
    let view_children = d.main(|| {
        let view = panel::view().expect("view");
        let kids: Option<objc2::rc::Retained<objc2_foundation::NSArray<objc2::runtime::AnyObject>>> =
            unsafe { objc2::msg_send![&*view, accessibilityChildren] };
        let kids = kids.map(|k| k.to_vec()).unwrap_or_default();
        kids.iter().map(|k| k.class().name().to_string_lossy().into_owned()).collect::<Vec<_>>()
    });
    json!({
        "first_look_lines": first.0.len(),
        "window": { "lines": tree.0.len(), "web_area": has(&tree.0, "AXWebArea"),
                    "egui_reload_button": has(&tree.0, "\"Reload\""), "page_text_field": has(&tree.0, "AXTextField") },
        "winit_view_accessibility_children": view_children,
        "web_view_alone": { "lines": tree.1.len(), "web_area": has(&tree.1, "AXWebArea") },
        "trusted_for_ax_api": trusted,
        "as_server_sees": { "web_area": has(&served, "AXWebArea"), "egui_reload_button": has(&served, "\"Reload\""),
                            "page_apply_button": has(&served, "\"Apply\""), "page_text_field": has(&served, "AXTextField"),
                            "tree": served },
        "window_tree": tree.0,
        "web_view_tree": tree.1,
    })
}

/// The tree from the window (and the panel's child window), and from the web view by itself.
fn ax_trees() -> (Vec<String>, Vec<String>) {
    let w = panel::window().expect("window");
    let mut lines = ax::in_process(&w, 400);
    if let Some(ww) = panel::web_window().filter(|ww| ww.windowNumber() != w.windowNumber()) {
        lines.push("-- child window --".into());
        lines.extend(ax::in_process(&ww, 200));
    }
    let web = panel::web().map(|web| ax::in_process(&web, 200)).unwrap_or_default();
    (lines, web)
}

// ---- typing with a hostile page (criterion 3) ----

/// How long the main thread takes to run a block queued every 2 ms.
struct Probe {
    stop: Arc<AtomicBool>,
    lags: Arc<Mutex<Vec<f64>>>,
}

impl Probe {
    fn start() -> Probe {
        let stop = Arc::new(AtomicBool::new(false));
        let lags = Arc::new(Mutex::new(Vec::new()));
        let (s, l) = (stop.clone(), lags.clone());
        std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                let t = Instant::now();
                let l = l.clone();
                mac::on_main(move || l.lock().unwrap().push(t.elapsed().as_secs_f64() * 1e3));
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        Probe { stop, lags }
    }

    fn stop(self) -> Value {
        self.stop.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(20));
        percentiles(&self.lags.lock().unwrap())
    }
}

const KEYS: usize = 150;
const LETTERS: &[char] = &['a', 's', 'd', 'f', 'g', 'h', 'j', 'k', 'l', 'e', 'r', 't', 'u', 'i', 'o', 'n', 'm'];

fn type_series(d: &D) -> Value {
    d.main(panel::focus_document);
    d.caret_mid();
    std::thread::sleep(Duration::from_millis(300));
    d.timing.lock().unwrap().reset_series();
    let (_, len0) = d.doc_state();
    let cpu0 = self_cpu_ms();
    let in0 = mac::host::STATS.in_ns.load(Ordering::Relaxed);
    let rx0 = mac::host::STATS.received.load(Ordering::Relaxed);
    let refused0 = mac::host::STATS.refused.load(Ordering::Relaxed);
    let probe = Probe::start();
    let t = Instant::now();
    for i in 0..KEYS {
        let c = LETTERS[i % LETTERS.len()];
        d.timing.lock().unwrap().pending.push_back((c, Instant::now()));
        mac::on_main(move || {
            let w = key_window();
            input::key(&w, &c.to_string(), input::key_code(c), input::no_flags());
        });
        std::thread::sleep(Duration::from_millis(33));
    }
    std::thread::sleep(Duration::from_millis(400));
    let secs = t.elapsed().as_secs_f64();
    let lag = probe.stop();
    let (_, len1) = d.doc_state();
    let tm = d.timing.lock().unwrap();
    let in_ms = (mac::host::STATS.in_ns.load(Ordering::Relaxed) - in0) as f64 / 1e6;
    json!({
        "keys": KEYS, "seen": tm.latencies_ms.len(), "document_grew_by": len1 as i64 - len0 as i64,
        "latency_ms": percentiles(&tm.latencies_ms),
        "frame_cpu_ms": percentiles(&tm.frame_cpu_ms),
        "main_thread_lag_ms": lag,
        "process_cpu_percent": (self_cpu_ms() - cpu0) / (secs * 10.0),
        "bridge_messages_per_s": (mac::host::STATS.received.load(Ordering::Relaxed) - rx0) as f64 / secs,
        "bridge_refused_per_s": (mac::host::STATS.refused.load(Ordering::Relaxed) - refused0) as f64 / secs,
        "bridge_receive_ui_ms_per_s": in_ms / secs,
        "load": load(),
    })
}

fn typing(d: &D) -> Value {
    let baseline = type_series(d);
    d.open("fixture.html");
    let idle_panel = type_series(d);
    // the hostile page lives for one series only: the process's watchdog bounds it as well
    d.open("hostile.html");
    std::thread::sleep(Duration::from_millis(1500));
    let hostile = type_series(d);
    let page = d.page("stats").unwrap_or(json!(null));
    let pid = d.main(panel::pid);
    d.close();
    let gone = pid.and_then(|p| d.until(5000, || !alive(p)));
    json!({ "no_panel": baseline, "idle_panel": idle_panel, "hostile_panel": hostile,
            "hostile_page_counts": page, "hostile_process_gone_after_close_ms": gone })
}

// ---- idle (criterion 5) ----

fn self_cpu_ms() -> f64 {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    let tv = |t: libc::timeval| t.tv_sec as f64 * 1e3 + t.tv_usec as f64 / 1e3;
    tv(ru.ru_utime) + tv(ru.ru_stime)
}

#[allow(deprecated)]
fn pid_cpu_ms(pid: i32) -> Option<f64> {
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTASKINFO, 0, (&mut info as *mut libc::proc_taskinfo).cast(), size) };
    if got != size {
        return None;
    }
    let mut tb = libc::mach_timebase_info { numer: 0, denom: 0 };
    unsafe { libc::mach_timebase_info(&mut tb) };
    let ticks = (info.pti_total_user + info.pti_total_system) as f64;
    Some(ticks * tb.numer as f64 / tb.denom as f64 / 1e6)
}

fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

fn idle_window(d: &D, pid: Option<i32>) -> Value {
    let (f0, c0) = (d.frames(), self_cpu_ms());
    let w0 = pid.and_then(pid_cpu_ms);
    std::thread::sleep(Duration::from_secs(5));
    let (f1, c1) = (d.frames(), self_cpu_ms());
    let w1 = pid.and_then(pid_cpu_ms);
    json!({
        "frames_in_5s": f1 - f0,
        "editor_cpu_percent": (c1 - c0) / 50.0,
        "page_process_cpu_percent": w0.zip(w1).map(|(a, b)| (b - a) / 50.0),
    })
}

fn idle(d: &D) -> Value {
    d.main(panel::focus_document);
    std::thread::sleep(Duration::from_secs(2));
    let without = idle_window(d, None);
    d.open("fixture.html");
    std::thread::sleep(Duration::from_secs(2));
    let pid = d.main(panel::pid);
    let with = idle_window(d, pid);
    d.close();
    let gone = pid.and_then(|p| d.until(5000, || !alive(p)));
    json!({ "no_panel": without, "idle_panel": with, "page_pid": pid, "page_process_gone_after_close_ms": gone,
            "load": load() })
}

// ---- killing the page's process (criterion 6) ----

fn crash(d: &D) -> Value {
    d.caret_mid();
    d.open("fixture.html");
    let Some(pid) = d.main(panel::pid) else { return json!({ "error": "no pid" }) };
    let crashed0 = panel::EVENTS.crashed.load(Ordering::SeqCst);
    unsafe { libc::kill(pid, libc::SIGKILL) };
    let told = d.until(5000, || panel::EVENTS.crashed.load(Ordering::SeqCst) > crashed0);
    let f0 = d.frames();
    d.main(panel::focus_document);
    let (_, len0) = d.doc_state();
    for c in ['a', 'b', 'c'] {
        d.key(c);
    }
    std::thread::sleep(Duration::from_millis(300));
    let (_, len1) = d.doc_state();
    let hellos = bridge::HELLOS.load(Ordering::SeqCst);
    let t = Instant::now();
    d.main(panel::reload);
    let reloaded = d.until(10_000, || bridge::HELLOS.load(Ordering::SeqCst) > hellos);
    let pid2 = d.main(panel::pid);
    let round = d.page("rects").is_ok();
    json!({
        "killed_pid": pid, "editor_told_ms": told, "frames_after_kill": d.frames() - f0,
        "typing_after_kill_lands": len1 == len0 + 3, "reload_to_hello_ms": reloaded.map(|_| ms(t)),
        "new_pid": pid2, "bridge_works_after_reload": round,
    })
}

// ---- ADR 0023's forbidden page in a visible, clickable panel (criterion 8) ----

fn local_address() -> IpAddr {
    let found = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|s| {
        s.connect((Ipv4Addr::new(192, 0, 2, 1), 9))?;
        s.local_addr()
    });
    match found {
        Ok(a) if !a.ip().is_unspecified() => a.ip(),
        _ => IpAddr::V4(Ipv4Addr::LOCALHOST),
    }
}

/// A TCP listener and a UDP socket on one port of any interface; hears anything until stopped.
fn listen() -> (u16, Arc<AtomicBool>, std::thread::JoinHandle<Vec<String>>) {
    let (tcp, udp) = loop {
        let tcp = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).expect("tcp");
        let port = tcp.local_addr().unwrap().port();
        if let Ok(udp) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)) {
            break (tcp, udp);
        }
    };
    let port = tcp.local_addr().unwrap().port();
    tcp.set_nonblocking(true).unwrap();
    udp.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let heard = std::thread::spawn(move || {
        let mut heard = Vec::new();
        let mut buf = [0u8; 64];
        while !s.load(Ordering::SeqCst) {
            if let Ok((_, from)) = tcp.accept() {
                heard.push(format!("tcp {from}"));
            }
            if let Ok((_, from)) = udp.recv_from(&mut buf) {
                heard.push(format!("udp {from}"));
            }
        }
        heard
    });
    (port, stop, heard)
}

const ATTEMPTS: &str = include_str!("../pages/forbidden-attempts.names");

fn forbidden_at(d: &D, address: IpAddr) -> Value {
    let (port, stop, heard) = listen();
    let target = format!("{address}:{port}");
    let t2 = target.clone();
    d.main(move || mac::scheme::set_target(&t2));
    let reports = d.frame(|s, _| {
        s.reports.lock().unwrap().clear();
        s.reports.clone()
    });
    d.open("forbidden.html");
    let report = || reports.lock().unwrap().iter().find(|r| r["kind"] == "forbidden").cloned();
    d.until(240_000, || report().is_some());
    let Some(report) = report() else {
        stop.store(true, Ordering::SeqCst);
        return json!({ "error": "the page did not finish" });
    };
    for name in ["link", "blank", "submit"] {
        let at = &report["targets"][name];
        let (x, y) = (at[0].as_f64().unwrap_or(0.0), at[1].as_f64().unwrap_or(0.0));
        d.main(move || {
            let w = panel::web_window().expect("window");
            if let Some(p) = panel::page_point_in_window(x, y) {
                input::click(&w, p);
            }
        });
        std::thread::sleep(Duration::from_millis(500));
    }
    let still_ours = d.page("where").ok();
    std::thread::sleep(Duration::from_millis(500));
    stop.store(true, Ordering::SeqCst);
    let heard = heard.join().unwrap_or_default();
    let cells: Vec<String> = report["cells"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(String::from)).collect();
    let mut wrong = Vec::new();
    for (k, name) in ATTEMPTS.lines().enumerate() {
        let c = cells.get(k).map_or("missing", String::as_str);
        if !c.starts_with("rgb(0, 255") {
            wrong.push(format!("{name}: {c}"));
        }
    }
    d.close();
    json!({
        "target": target, "attempts": ATTEMPTS.lines().count(), "not_stopped": wrong, "heard": heard,
        "page_still_its_own_after_clicks": still_ours,
        "refused_by_policy": panel::EVENTS.refused.lock().unwrap().len(),
    })
}

fn forbidden(d: &D) -> Value {
    let local = forbidden_at(d, local_address());
    let loopback = forbidden_at(d, IpAddr::V4(Ipv4Addr::LOCALHOST));
    json!({ "local_address": local, "loopback": loopback })
}

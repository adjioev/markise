//! Spike S0 of ADR 0029: the real Markise editor (markise-ui-egui) in an eframe window, with a
//! right side panel whose body is a locked-down WKWebView and a JSON bridge to the document.
//!
//! `spike-adr-0029-panel [--renderer wgpu|glow] [--variant subview|child] [--scenario NAME]
//!  [--doc PATH] [--out PATH]`
//!
//! Scenarios: `all` (every automated check, then exit), `startup` (print the time to the first
//! frame and exit), `interactive` (the panel opens with the fixture; for the owner's checklist).
//! The driver (driver.rs) runs on its own thread and talks to the UI thread through jobs.

mod bridge;
#[cfg(all(target_os = "macos", feature = "webkit"))]
mod driver;
#[cfg(all(target_os = "macos", feature = "webkit"))]
mod mac;
mod timing;

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui;
use markise_ui_egui::{AppOptions, ConfigDir, MarkiseApp};

use timing::Timing;

#[derive(Clone, Debug)]
pub struct Args {
    pub renderer: String,
    pub variant: String,
    pub scenario: String,
    pub doc: Option<PathBuf>,
    pub out: Option<PathBuf>,
}

fn parse_args() -> Args {
    let mut a = Args {
        renderer: "wgpu".into(),
        variant: "subview".into(),
        scenario: "all".into(),
        doc: None,
        out: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let v = it.next().unwrap_or_default();
        match k.as_str() {
            "--renderer" => a.renderer = v,
            "--variant" => a.variant = v,
            "--scenario" => a.scenario = v,
            "--doc" => a.doc = Some(PathBuf::from(v)),
            "--out" => a.out = Some(PathBuf::from(v)),
            _ => panic!("unknown argument {k}"),
        }
    }
    a
}

/// The 10 MiB mixed corpus (the NFR reference document), written once.
fn ensure_doc(path: &PathBuf) {
    if !path.exists() {
        let text = markise_corpus::generate(10 << 20, 7);
        std::fs::write(path, text).expect("write the corpus");
    }
}

/// A job the driver hands to the UI thread; it runs at the start of a frame.
pub type Job = Box<dyn FnOnce(&mut Spike, &egui::Context) + Send>;

pub struct Spike {
    pub app: MarkiseApp,
    pub args: Args,
    pub timing: Arc<Mutex<Timing>>,
    jobs: Receiver<Job>,
    jobs_tx: Option<Sender<Job>>,
    started: bool,
    process_start_ms: f64,
    /// The panel is shown (egui side); the native view follows.
    pub panel_open: bool,
    /// egui draws over the panel (a menu, say): the view steps aside, its snapshot stands in.
    pub overlay: bool,
    pub snapshot: Option<egui::TextureHandle>,
    pub snapshot_shown_at: Option<Instant>,
    snapshot_asked: bool,
    /// The panel's body in window points from the top left, as last placed.
    pub body: Arc<Mutex<Option<[f64; 4]>>>,
    pub latest: bridge::Latest,
    pub reports: bridge::Reports,
    edits: Receiver<bridge::EditJob>,
    edits_tx: Sender<bridge::EditJob>,
    last_revision: Option<u64>,
    pub apply_ms: Vec<f64>,
    snapshot_rx: Receiver<(Option<(usize, usize, Vec<u8>)>, f64)>,
    pub snapshot_tx: Sender<(Option<(usize, usize, Vec<u8>)>, f64)>,
    pub snapshot_main_ms: Vec<f64>,
}

impl Spike {
    fn new(args: Args, process_start_ms: f64) -> Self {
        let open = args.doc.clone().into_iter().collect();
        let app = MarkiseApp::new(AppOptions {
            open,
            system_fonts: true,
            config: ConfigDir::None,
            welcome: false,
            ..Default::default()
        });
        let (jobs_tx, jobs) = channel();
        let (edits_tx, edits) = channel();
        let (snapshot_tx, snapshot_rx) = channel();
        Spike {
            app,
            args,
            timing: Arc::new(Mutex::new(Timing::default())),
            jobs,
            jobs_tx: Some(jobs_tx),
            started: false,
            process_start_ms,
            panel_open: false,
            overlay: false,
            snapshot: None,
            snapshot_shown_at: None,
            snapshot_asked: false,
            body: Arc::new(Mutex::new(None)),
            latest: Arc::new(Mutex::new(None)),
            reports: Arc::new(Mutex::new(Vec::new())),
            edits,
            edits_tx,
            last_revision: None,
            apply_ms: Vec::new(),
            snapshot_rx,
            snapshot_tx,
            snapshot_main_ms: Vec::new(),
        }
    }

    /// The first frame: start-up time, the native side, the driver.
    fn start(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        self.started = true;
        let first_frame_ms = process_age_ms(self.process_start_ms);
        if self.args.scenario == "startup" {
            println!("FIRST_FRAME {first_frame_ms:.2}");
            std::process::exit(0);
        }
        #[cfg(all(target_os = "macos", feature = "webkit"))]
        self.start_native(ctx, frame);
        let _ = (ctx, frame);
    }

    #[cfg(all(target_os = "macos", feature = "webkit"))]
    fn start_native(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let handle = frame.window_handle().expect("a window handle");
        let RawWindowHandle::AppKit(h) = handle.as_raw() else {
            panic!("not AppKit");
        };
        let variant = if self.args.variant == "child" { mac::panel::Variant::Child } else { mac::panel::Variant::Subview };
        mac::panel::init(h.ns_view.as_ptr(), variant);
        mac::menu::install();
        let c = ctx.clone();
        let edits = self.edits_tx.clone();
        let worker = bridge::spawn(self.latest.clone(), self.reports.clone(), move |a| match a {
            bridge::Answer::Reply { key, json } => mac::on_main(move || mac::host::answer(key, &json)),
            bridge::Answer::Edit(job) => {
                let _ = edits.send(job);
                c.request_repaint();
            }
        });
        mac::host::install(worker);
        let jobs = self.jobs_tx.take().expect("once");
        driver::start(jobs, ctx.clone(), self.timing.clone(), self.args.clone());
    }

    fn run_jobs(&mut self, ctx: &egui::Context) {
        while let Ok(job) = self.jobs.try_recv() {
            job(self, ctx);
        }
    }

    /// The snapshot the bridge reads from: an `Arc` of the document, once per revision.
    fn publish_snapshot(&mut self) {
        let Some(v) = self.app.viewer() else { return };
        let revision = v.ed.session.revision().counter;
        if self.last_revision == Some(revision) {
            return;
        }
        self.last_revision = Some(revision);
        let doc = v.ed.session.doc_arc().clone();
        *self.latest.lock().unwrap() = Some(bridge::Snapshot { doc, revision });
    }

    #[cfg(all(target_os = "macos", feature = "webkit"))]
    fn apply_edits(&mut self) {
        while let Ok(job) = self.edits.try_recv() {
            let t = Instant::now();
            let (json, event) = self.apply_one(&job);
            mac::host::answer(job.key, &json);
            if let Some(e) = event {
                mac::panel::event(&e);
            }
            self.apply_ms.push(t.elapsed().as_secs_f64() * 1e3);
        }
    }

    #[cfg(all(target_os = "macos", feature = "webkit"))]
    fn apply_one(&mut self, job: &bridge::EditJob) -> (String, Option<String>) {
        use serde_json::json;
        let Some(v) = self.app.viewer() else {
            return (bridge::error(job.id.clone(), "no_document", "no document").to_string(), None);
        };
        let now = v.ed.session.revision().counter;
        if now != job.revision {
            let why = format!("the document is at {now}");
            return (bridge::error(job.id.clone(), "stale_revision", &why).to_string(), None);
        }
        match v.ed.edit(|s| s.apply_external(&job.patches, "Spike plugin", false)) {
            Ok(()) => {
                let revision = v.ed.session.revision().counter;
                let answer = json!({ "id": job.id, "result": { "revision": revision } }).to_string();
                let data = json!({ "revision": revision, "changes": job.changes });
                let event = json!({ "event": "document.changed", "data": data }).to_string();
                (answer, Some(event))
            }
            Err(e) => (bridge::error(job.id.clone(), "invalid_edits", &e.to_string()).to_string(), None),
        }
    }

    fn panel_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut close = false;
        let mut reload = false;
        let body = egui::Panel::right("spike-plugin-panel")
            .resizable(true)
            .default_size(360.0)
            .min_size(200.0)
            .frame(egui::Frame::new().fill(egui::Color32::from_rgb(0, 80, 0)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Review (spike)").color(egui::Color32::WHITE));
                    reload = ui.button("Reload").clicked();
                    close = ui.button("Close").clicked();
                });
                let body = ui.available_rect_before_wrap();
                ui.allocate_rect(body, egui::Sense::click());
                if let Some(t) = &self.snapshot {
                    ui.painter().image(t.id(), body, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                }
                body
            })
            .inner;
        if self.overlay {
            self.overlay_ui(&ctx, body);
        }
        let z = ctx.zoom_factor() as f64;
        let r = [body.min.x as f64 * z, body.min.y as f64 * z, body.width() as f64 * z, body.height() as f64 * z];
        *self.body.lock().unwrap() = Some(r);
        #[cfg(all(target_os = "macos", feature = "webkit"))]
        {
            mac::panel::place(r[0], r[1], r[2], r[3], z);
            if reload {
                mac::panel::reload();
            }
            if close {
                self.panel_open = false;
                mac::panel::close();
            }
        }
        let _ = (reload, close);
    }

    /// Something egui draws over the panel, as a menu would.
    fn overlay_ui(&mut self, ctx: &egui::Context, body: egui::Rect) {
        let at = body.min + egui::vec2(-60.0, 40.0);
        egui::Area::new(egui::Id::new("spike-overlay"))
            .fixed_pos(at)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(220.0, 160.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 4.0, egui::Color32::from_rgb(255, 230, 0));
            });
    }

    #[cfg(all(target_os = "macos", feature = "webkit"))]
    fn follow_overlay(&mut self, ctx: &egui::Context) {
        if !self.panel_open {
            return;
        }
        mac::panel::set_hidden(self.overlay);
        if self.overlay && !self.snapshot_asked {
            self.snapshot_asked = true;
            let tx = self.snapshot_tx.clone();
            let c = ctx.clone();
            mac::panel::snapshot(move |image, ms| {
                let _ = tx.send((image, ms));
                c.request_repaint();
            });
        }
        if !self.overlay {
            self.snapshot = None;
            self.snapshot_asked = false;
            self.snapshot_shown_at = None;
        }
        while let Ok((image, ms)) = self.snapshot_rx.try_recv() {
            self.snapshot_main_ms.push(ms);
            if let (Some((w, h, bytes)), true) = (image, self.overlay) {
                let img = egui::ColorImage::from_rgba_premultiplied([w, h], &bytes);
                self.snapshot = Some(ctx.load_texture("spike-snapshot", img, egui::TextureOptions::LINEAR));
                self.snapshot_shown_at = Some(Instant::now());
            }
        }
    }
}

impl eframe::App for Spike {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        markise_ui_egui::smooth_scroll::claim_wheel_events(ctx, raw);
        self.timing.lock().unwrap().input(raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let cpu = frame.info().cpu_usage;
        self.timing.lock().unwrap().frame_start(cpu);
        if !self.started {
            self.start(&ctx, frame);
        }
        self.run_jobs(&ctx);
        #[cfg(all(target_os = "macos", feature = "webkit"))]
        {
            self.apply_edits();
            self.follow_overlay(&ctx);
        }
        if self.panel_open {
            self.panel_ui(ui);
        }
        self.app.ui(ui);
        self.publish_snapshot();
        self.timing.lock().unwrap().frame_end();
    }
}

/// Milliseconds since this process started (the kernel's start time, so dyld counts too).
fn process_age_ms(start_ms: f64) -> f64 {
    now_ms() - start_ms
}

fn now_ms() -> f64 {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    d.as_secs_f64() * 1e3
}

#[cfg(target_os = "macos")]
fn process_start_ms() -> f64 {
    let mut info: libc::kinfo_proc = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of::<libc::kinfo_proc>();
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, std::process::id() as i32];
    let ok = unsafe {
        libc::sysctl(mib.as_mut_ptr(), 4, (&mut info as *mut libc::kinfo_proc).cast(), &mut size, std::ptr::null_mut(), 0)
    };
    if ok != 0 {
        return now_ms();
    }
    let t = info.kp_proc.p_starttime;
    t.tv_sec as f64 * 1e3 + t.tv_usec as f64 / 1e3
}

#[cfg(not(target_os = "macos"))]
fn process_start_ms() -> f64 {
    now_ms()
}

fn main() -> eframe::Result<()> {
    let started = process_start_ms();
    let mut args = parse_args();
    if args.scenario != "startup" && args.doc.is_none() {
        let path = std::env::temp_dir().join("markise-spike-adr-0029-10mb.md");
        ensure_doc(&path);
        args.doc = Some(path);
    }
    let mut native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Markise spike S0 (ADR 0029)")
            .with_inner_size([1300.0, 800.0])
            .with_position([60.0, 60.0]),
        run_and_return: false,
        ..Default::default()
    };
    native.renderer = if args.renderer == "glow" { eframe::Renderer::Glow } else { eframe::Renderer::Wgpu };
    native.wgpu_options.surface.present_mode = eframe::wgpu::PresentMode::AutoVsync;
    native.wgpu_options.surface.desired_maximum_frame_latency = Some(1);
    eframe::run_native(
        "markise-spike-adr-0029",
        native,
        Box::new(move |_cc| Ok(Box::new(Spike::new(args, started)))),
    )
}

//! Frames and keystrokes. A keystroke's latency is the time from the moment the driver posted its
//! event to the main queue until the frame that shows it was built (`ui` done), plus that frame's
//! painting (eframe's `cpu_usage` of the frame, which counts `ui` and painting but not the wait for
//! vsync, minus the `ui` part). So it includes any time the main thread was busy with something
//! else, the web engine's work on the main thread included.

use std::collections::VecDeque;
use std::time::Instant;

use eframe::egui;

#[derive(Default)]
pub struct Timing {
    pub frames: u64,
    /// Text the app received (`Event::Text` and IME commits).
    pub text_events: u64,
    /// Key presses the app received.
    pub key_events: u64,
    /// Keys posted by the driver, not yet seen by the app.
    pub pending: VecDeque<(char, Instant)>,
    hook_start: Option<Instant>,
    this_frame: Vec<Instant>,
    waiting: Option<(Vec<Instant>, Instant, Instant)>,
    pub latencies_ms: Vec<f64>,
    pub ui_ms: Vec<f64>,
    pub frame_cpu_ms: Vec<f64>,
}

impl Timing {
    pub fn reset_series(&mut self) {
        self.pending.clear();
        self.latencies_ms.clear();
        self.ui_ms.clear();
        self.frame_cpu_ms.clear();
        self.waiting = None;
        self.this_frame.clear();
    }

    fn typed(&mut self, s: &str) {
        self.text_events += 1;
        for c in s.chars() {
            while let Some((k, t)) = self.pending.pop_front() {
                if k == c {
                    self.this_frame.push(t);
                    break;
                }
            }
        }
    }

    pub fn input(&mut self, raw: &egui::RawInput) {
        self.hook_start = Some(Instant::now());
        for e in &raw.events {
            match e {
                egui::Event::Text(s) => self.typed(s),
                egui::Event::Ime(egui::ImeEvent::Commit(s)) => self.typed(s),
                egui::Event::Key { pressed: true, .. } => self.key_events += 1,
                _ => {}
            }
        }
    }

    pub fn frame_start(&mut self, cpu: Option<f32>) {
        self.frames += 1;
        let Some(cpu) = cpu else { return };
        let cpu_ms = cpu as f64 * 1e3;
        self.frame_cpu_ms.push(cpu_ms);
        if let Some((keys, hook, end)) = self.waiting.take() {
            let ui = end.duration_since(hook).as_secs_f64() * 1e3;
            let paint = (cpu_ms - ui).max(0.0);
            for t0 in keys {
                self.latencies_ms.push(end.duration_since(t0).as_secs_f64() * 1e3 + paint);
            }
        }
    }

    pub fn frame_end(&mut self) {
        let end = Instant::now();
        let Some(hook) = self.hook_start else { return };
        self.ui_ms.push(end.duration_since(hook).as_secs_f64() * 1e3);
        if !self.this_frame.is_empty() {
            self.waiting = Some((std::mem::take(&mut self.this_frame), hook, end));
        }
    }
}

/// p50, p90, p99, max of a series.
pub fn percentiles(v: &[f64]) -> serde_json::Value {
    if v.is_empty() {
        return serde_json::json!(null);
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let at = |p: f64| s[((s.len() - 1) as f64 * p).round() as usize];
    let r = |x: f64| (x * 100.0).round() / 100.0;
    serde_json::json!({
        "n": s.len(), "p50": r(at(0.5)), "p90": r(at(0.9)), "p99": r(at(0.99)), "max": r(*s.last().unwrap()),
    })
}

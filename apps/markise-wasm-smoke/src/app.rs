//! A one-field eframe app for the browser: egui's text field receives what the IME text agent
//! reports, and the field's text is shaped with parley and painted through the glyph atlas every
//! frame. The test reads what happened from a shared [`Report`].

use std::cell::RefCell;
use std::rc::Rc;

use egui::{Context, Event, ImeEvent, Ui, pos2};
use markise_layout::text::{ParleyFontPlan, ParleyShaper};
use wasm_bindgen::JsValue;

use crate::fonts;
use crate::text_paint::{AtlasStats, GlyphAtlas, paint_block};

/// What the app saw and painted, for the test.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Frames run so far.
    pub frames: u32,
    /// Whether the text field has keyboard focus (egui then asks the agent for IME input).
    pub focused: bool,
    /// Preedit texts of `ImeEvent::Preedit`, in order (empty ones skipped).
    pub preedits: Vec<String>,
    /// Texts of `ImeEvent::Commit`, in order.
    pub commits: Vec<String>,
    /// The text field's text after the last frame.
    pub field: String,
    /// Glyphs painted for the field's text in the last frame, and whether any was `.notdef`.
    pub painted_glyphs: usize,
    pub notdef: bool,
    pub atlas: AtlasStats,
}

/// The report shared between the app and the test.
pub type SharedReport = Rc<RefCell<Report>>;

/// The smoke app: a text field and its text painted on the parley path.
pub struct SmokeApp {
    shaper: ParleyShaper,
    atlas: GlyphAtlas,
    field: String,
    focus_asked: bool,
    report: SharedReport,
}

impl SmokeApp {
    fn new(report: SharedReport) -> Self {
        SmokeApp {
            shaper: fonts::shaper(&ParleyFontPlan::default(), 1.0),
            atlas: GlyphAtlas::default(),
            field: String::new(),
            focus_asked: false,
            report,
        }
    }

    /// Records the IME events of this frame.
    fn record_ime(&self, ctx: &Context) {
        let mut report = self.report.borrow_mut();
        ctx.input(|i| {
            for e in &i.events {
                match e {
                    Event::Ime(ImeEvent::Preedit { text, .. }) if !text.is_empty() => {
                        report.preedits.push(text.clone());
                    }
                    Event::Ime(ImeEvent::Commit(text)) => report.commits.push(text.clone()),
                    _ => {}
                }
            }
        });
    }

    /// The text field; focused on the first frame.
    fn text_field(&mut self, ui: &mut Ui) {
        let response = ui.text_edit_singleline(&mut self.field);
        if !self.focus_asked {
            response.request_focus();
            self.focus_asked = true;
        }
        self.report.borrow_mut().focused = response.has_focus();
    }

    /// Shapes the field's text with parley and paints it through the glyph atlas.
    fn paint_field_text(&mut self, ui: &Ui) {
        let ctx = ui.ctx();
        self.shaper.set_scale(ctx.pixels_per_point());
        let shaped = fonts::shape_body(&mut self.shaper, &self.field, None);
        let block = fonts::parley_block(&*shaped);
        paint_block(&mut self.atlas, ctx, ui.painter(), block, pos2(8.0, 48.0), false);
        let mut report = self.report.borrow_mut();
        report.painted_glyphs = fonts::glyph_count(block);
        report.notdef = block.has_notdef();
        report.atlas = self.atlas.stats();
    }
}

impl eframe::App for SmokeApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.record_ime(ui.ctx());
        self.text_field(ui);
        self.paint_field_text(ui);
        let mut report = self.report.borrow_mut();
        report.frames += 1;
        report.field = self.field.clone();
    }
}

/// Starts the smoke app on `canvas` with eframe's web runner (WebGL through glow).
pub async fn start(canvas: web_sys::HtmlCanvasElement) -> Result<(eframe::WebRunner, SharedReport), JsValue> {
    let report = SharedReport::default();
    let for_app = report.clone();
    let runner = eframe::WebRunner::new();
    let creator: eframe::AppCreator<'static> = Box::new(move |_cc| Ok(Box::new(SmokeApp::new(for_app))));
    runner.start(canvas, eframe::WebOptions::default(), creator).await?;
    Ok((runner, report))
}

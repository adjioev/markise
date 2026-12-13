//! ADR 0005 T6 gate (§4.6 "wasm"), in a headless browser: fonts from bytes, shaping, the glyph
//! atlas and egui's IME text agent. Run with `scripts/wasm-smoke.sh`.

#![cfg(target_arch = "wasm32")]

use std::io::Write;

use egui::{Context, LayerId, RawInput, Shape, pos2};
use markise_layout::text::ParleyFontPlan;
use markise_text::testing::{TestFont, woff1};
use markise_wasm_smoke::app::{self, Report};
use markise_wasm_smoke::fonts;
use markise_wasm_smoke::text_paint::{GlyphAtlas, paint_block};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
use web_sys::{
    CompositionEvent, CompositionEventInit, HtmlCanvasElement, HtmlInputElement, InputEvent, InputEventInit,
};

wasm_bindgen_test_configure!(run_in_browser);

// ---------------------------------------------------------------- fonts, shaping, atlas

#[wasm_bindgen_test]
fn bundled_faces_shape_latin_without_notdef_t6() {
    let mut shaper = fonts::shaper(&ParleyFontPlan::default(), 2.0);
    let shaped = fonts::shape_body(&mut shaper, "Markise in the browser: Größe, naïve, 123", None);
    let block = fonts::parley_block(&*shaped);
    assert!(!block.has_notdef(), "{:?}", block.glyph_runs());
    assert_eq!(fonts::glyph_count(block), shaped.text().chars().count());
    assert!(shaped.size().x > 200.0, "width {}", shaped.size().x);
}

/// A face with a-z, a space and an `fi` ligature (GSUB), as WOFF 1.0 bytes.
fn smoke_face() -> TestFont {
    TestFont::new("Smoke Sans")
        .with_range('a', 'z', 500)
        .with_chars(" ", 250)
        .with_ligature("fi", 600)
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

#[wasm_bindgen_test]
fn woff_face_from_bytes_is_matched_and_ligates_t6() {
    let face = smoke_face();
    let plan = fonts::plan_from_bytes(&face.family, woff1(&face.build(), zlib)).expect("WOFF loads");
    let mut shaper = fonts::shaper(&plan, 1.0);
    let shaped = fonts::shape_body(&mut shaper, "fine fig", None);
    let ids: Vec<u32> = fonts::parley_block(&*shaped).glyph_runs()[0]
        .glyphs
        .iter()
        .map(|g| g.id)
        .collect();
    let fi = face.glyph_of_ligature("fi");
    assert_eq!(ids.iter().filter(|&&id| id == fi).count(), 2, "{ids:?}");
    // 2 ligatures + "ne" + space + "g", 16 pt at 1000 units per em
    let expected = (2.0 * 600.0 + 3.0 * 500.0 + 250.0) * 16.0 / 1000.0;
    assert!(
        (shaped.size().x - expected).abs() < 0.5,
        "{} vs {expected}",
        shaped.size().x
    );
}

#[wasm_bindgen_test]
fn thai_breaks_inside_a_spaceless_run_t6() {
    // complex-scripts (ICU4X dictionary segmentation) in the browser; the sentence of
    // markise-text's native test, with a synthetic face covering the Thai block
    let face = TestFont::new("Smoke Thai").with_range('\u{0E01}', '\u{0E5B}', 500);
    let plan = fonts::plan_from_bytes(&face.family, face.build()).expect("sfnt loads");
    let mut shaper = fonts::shaper(&plan, 1.0);
    let text = "ภาษาไทยเป็นภาษาที่ไม่มีการเว้นวรรคระหว่างคำ";
    let shaped = fonts::shape_body(&mut shaper, text, Some(60.0));
    assert!(!fonts::parley_block(&*shaped).has_notdef());
    let rows: Vec<_> = shaped.lines().into_iter().map(|l| l.range).collect();
    assert!(rows.len() > 2, "dictionary breaks expected: {rows:?}");
}

#[wasm_bindgen_test]
fn atlas_rasterises_and_uploads_the_glyphs_t6() {
    let mut shaper = fonts::shaper(&ParleyFontPlan::default(), 1.0);
    let shaped = fonts::shape_body(&mut shaper, "Atlas glyphs", None);
    let block = fonts::parley_block(&*shaped);
    let ctx = Context::default();
    let mut atlas = GlyphAtlas::default();
    let out = ctx.run_ui(RawInput::default(), |ui| {
        let painter = ui.ctx().layer_painter(LayerId::background());
        paint_block(&mut atlas, ui.ctx(), &painter, block, pos2(4.0, 4.0), false);
    });
    let stats = atlas.stats();
    // "Atlas glyphs": 9 distinct letters (the space has no ink); a letter at another subpixel
    // offset is an entry of its own
    assert!((9..=11).contains(&stats.glyphs), "{stats:?}");
    assert_eq!((stats.mono_pages, stats.color_pages), (1, 0), "{stats:?}");
    assert!(stats.uploaded_bytes > 0, "{stats:?}");
    assert!(!out.textures_delta.set.is_empty(), "the atlas page is uploaded");
    let textured = out
        .shapes
        .iter()
        .filter(|s| matches!(&s.shape, Shape::Mesh(m) if m.texture_id != egui::TextureId::default()))
        .count();
    assert_eq!(textured, 1, "one mesh for the one atlas page");
    let mut delta = out.textures_delta;
    delta.clear(); // no renderer here to apply it
}

// ---------------------------------------------------------------- IME text agent

/// Waits `ms` milliseconds (lets the browser run animation frames and events).
async fn sleep(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        web_sys::window()
            .unwrap()
            .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms)
            .unwrap();
    });
    wasm_bindgen_futures::JsFuture::from(promise).await.unwrap();
}

/// Polls `report` until `done` holds (at most five seconds).
async fn wait_for(report: &app::SharedReport, what: &str, done: impl Fn(&Report) -> bool) {
    for _ in 0..100 {
        if done(&report.borrow()) {
            return;
        }
        sleep(50).await;
    }
    panic!("timed out waiting for {what}: {:?}", report.borrow());
}

fn new_canvas() -> HtmlCanvasElement {
    let document = web_sys::window().unwrap().document().unwrap();
    let canvas: HtmlCanvasElement = document.create_element("canvas").unwrap().dyn_into().unwrap();
    canvas.style().set_property("width", "480px").unwrap();
    canvas.style().set_property("height", "160px").unwrap();
    document.body().unwrap().append_child(&canvas).unwrap();
    canvas
}

/// The text agent eframe placed next to the canvas.
fn text_agent(canvas: &HtmlCanvasElement) -> HtmlInputElement {
    let sibling = canvas.next_element_sibling().expect("text agent next to the canvas");
    sibling.dyn_into().expect("the text agent is an <input>")
}

/// What a browser IME does while composing: the agent's value changes, then an `input` event
/// with `isComposing` (the agent reads the value, not the event's data).
fn compose(agent: &HtmlInputElement, value: &str) -> Result<(), JsValue> {
    agent.set_value(value);
    let init = InputEventInit::new();
    init.set_is_composing(true);
    init.set_input_type("insertCompositionText");
    init.set_data(Some(value));
    let event = InputEvent::new_with_event_init_dict("input", &init)?;
    agent.dispatch_event(&event)?;
    Ok(())
}

fn composition(agent: &HtmlInputElement, kind: &str, data: &str) -> Result<(), JsValue> {
    let init = CompositionEventInit::new();
    init.set_data(data);
    let event = CompositionEvent::new_with_event_init_dict(kind, &init)?;
    agent.dispatch_event(&event)?;
    Ok(())
}

#[wasm_bindgen_test]
async fn ime_text_agent_composes_into_the_field_painted_by_parley_t6() {
    let canvas = new_canvas();
    let (runner, report) = app::start(canvas.clone()).await.expect("eframe starts (WebGL)");
    wait_for(&report, "the focused text field", |r| r.frames > 1 && r.focused).await;
    let agent = text_agent(&canvas);

    composition(&agent, "compositionstart", "").unwrap();
    compose(&agent, "gro").unwrap();
    wait_for(&report, "the first preedit", |r| r.preedits.iter().any(|p| p == "gro")).await;
    compose(&agent, "Größe").unwrap();
    composition(&agent, "compositionend", "Größe").unwrap();
    // the field shows a preedit already, so wait for the commit itself
    wait_for(&report, "the commit", |r| !r.commits.is_empty()).await;
    sleep(100).await;

    let r = report.borrow().clone();
    assert_eq!(r.preedits, ["gro", "Größe"]);
    assert_eq!(r.commits, ["Größe"]);
    assert_eq!(r.field, "Größe");
    assert_eq!((r.painted_glyphs, r.notdef), (5, false), "{r:?}");
    assert!(r.atlas.glyphs >= 4 && r.atlas.mono_pages == 1, "{:?}", r.atlas);
    assert!(!runner.has_panicked());
    runner.destroy();
    canvas.remove();
}

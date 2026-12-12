//! The glyph atlas, its rasteriser and painter of `markise-ui-egui` (ADR 0005 §3), compiled from
//! that crate's sources unchanged: those three files use no other module of `markise-ui-egui`,
//! which does not build for wasm. The browser therefore runs the same atlas code as the app.

#[path = "../../../crates/markise-ui-egui/src/text_paint/atlas.rs"]
pub mod atlas;
#[path = "../../../crates/markise-ui-egui/src/text_paint/paint.rs"]
pub mod paint;
#[path = "../../../crates/markise-ui-egui/src/text_paint/raster.rs"]
pub mod raster;

pub use atlas::{AtlasStats, GlyphAtlas};
pub use paint::paint_block;

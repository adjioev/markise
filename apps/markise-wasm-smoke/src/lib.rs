//! ADR 0005 T6 (§4.6): the parley text path in a browser — fonts from bytes, shaping, the glyph
//! atlas and egui's IME text agent. Compiling is not enough, so `tests/browser.rs` runs it in a
//! headless browser (`scripts/wasm-smoke.sh`, CI job `wasm smoke`).
//!
//! Covered: `markise-text` + `markise-layout`'s `ParleyShaper` built from font bytes only (egui's
//! bundled faces, a synthetic WOFF `@font-face` face), the glyph atlas and its painter (the
//! sources of `markise-ui-egui`'s `text_paint`, compiled unchanged, [`text_paint`]) and eframe's
//! web runner with its IME text agent driving an egui text field.
//!
//! Not covered: the Markise app (`markise-ui-egui` does not build for wasm: file dialogs, file
//! watching, the trash, native menus), document layout and themes in the browser.

#![cfg(target_arch = "wasm32")]

pub mod app;
pub mod fonts;
pub mod text_paint;

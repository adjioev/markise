//! The integration tests of `markise-layout`, one test binary (issue #116): every file in this
//! folder is a module here. Add new integration tests as a module (`tests/it/<topic>.rs`
//! plus a `mod` line below), not as a new `tests/*.rs` file: each of those builds and
//! links its own executable.

mod access;
mod callouts;
mod chunk_boundaries;
mod common_html;
mod diagram;
mod folding;
mod font_fallback;
mod glyph_runs;
mod highlight;
mod incremental;
mod math;
mod native;
mod paging;
mod remaining_text;
mod seam;
mod sections;
mod segments;
mod site;
mod source_view;
mod theme;
mod theme_fonts;
mod view;

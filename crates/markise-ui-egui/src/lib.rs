//! `markise-ui-egui` — the egui front end (layer L6): document viewer over
//! `markise-layout`, sidebar (file tree, outline), source-code mode, app shell.

pub mod about;
pub mod app;
pub mod block_form;
pub mod block_library;
pub mod clipboard;
pub mod confirm;
pub mod diagram;
pub mod dialog;
pub mod export_ui;
pub mod fonts;
pub mod highlight;
pub mod icons;
pub mod image_picker;
pub mod images;
pub mod menu;
pub mod menu_sync;
pub mod package_ui;
pub mod palette;
pub mod prefs;
pub mod section_panel;
pub mod shortcuts;
pub mod side_by_side;
pub mod sidebar;
pub mod smooth_scroll;
pub mod source;
pub mod spelling;
pub mod text_look;
pub mod text_paint;
pub mod themes;
pub mod toolbar;
pub mod tutorial;
pub mod updates;
pub mod viewer;
#[doc(hidden)]
pub mod wake_track;
pub mod word_count;

pub use app::{AppOptions, FoldMemory, FoldState, MarkiseApp, MenuHost, ThemeChoice, ViewMode, rss_mb};
pub use markise_engine::settings::Appearance;
pub use text_look::TextTuning;
pub use themes::ConfigDir;

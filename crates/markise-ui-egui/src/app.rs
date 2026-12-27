//! The application shell: menu bar, sidebar, viewer / source editor, file I/O wiring.
//!
//! `MarkiseApp::ui` is toolkit-glue free (plain `egui::Context`), so the desktop app (eframe)
//! and headless tests / measurements drive the same code.
//!
//! Document state machine (see `docs/adr/0002-ui-layout.md`, "Document lifecycle"):
//! - **One editor session per document.** The rendered view, full Source mode and both panes
//!   of Side by Side edit the same session (ADR 0006, M2d); every edit updates the view model
//!   and the source view incrementally, so there is no derived buffer and no background rebuild.
//! - **Saving writes a text snapshot** of the session (materialised hints, revision counter).
//!   Success records the session state as saved and the new [`DiskVersion`]; the document is
//!   dirty while the session state differs from the saved one (and its text from the saved
//!   text).
//! - **Continuations carry their preconditions.** Save-then-Close / Install / Open run only if
//!   the save covered the current text (`text_rev == saved rev`); otherwise the question is
//!   asked again. An overwrite authorization (expected disk version) travels with its save
//!   request. Discard performs the action without touching the document: if opening the
//!   other file fails, the edited document stays as it was (dirty).
//! - Every load and save records the file's disk version; saves refuse to overwrite external
//!   changes (see `markise_engine::save`). Watcher events always trigger a reload check; a
//!   file equal to the recorded version (our own save) is recognised by the loader right after
//!   reading, without parsing it, and ignored; events during a load or save are queued. Loads run on one cancellable loader worker (latest request wins).
//! - **Progressive open** (issue #126, ADR 0017): a large file shows its first part at once;
//!   the whole document replaces it in place when parsed (`app/progressive.rs`). Until then
//!   the document is *partial*: saves wait, nothing writes the part alone.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use egui::{Context, RichText, ThemePreference};
use markise_engine::Wake;
use markise_engine::editor::SaveSnapshot;
use markise_engine::jobs::{Hooks, SaveText, Saved, spawn_save};
use markise_engine::load::{Loaded, Loader, Outcome, StageHook};
use markise_engine::save::{DiskVersion, Expect, SaveError};
use markise_engine::settings::Appearance;
use markise_engine::tree::{MARKDOWN_EXTENSIONS, TEXT_EXTENSIONS, is_markdown};
use markise_engine::watch::{FileWatcher, WatchEvent};
use markise_layout::{DocModel, block::color};
use markise_md::{MarkdownFormat, ParseOptions};
use markise_theme::Overrides;
use markise_theme::Theme;
use markise_theme::catalog::{StyleId, ThemeId};

use crate::images::TextureStore;
use crate::section_panel::{OutlineDoc, section_outline};
use crate::side_by_side::{DEFAULT_SPLIT, SideBySide};
use crate::sidebar::{EditEnd, FileTree, Tab, TreeAction, outline};
use crate::source::SourceEditor;
use crate::themes::{ConfigDir, InstallDone, ThemeEvent, ThemeManager};
use crate::viewer::DocViewer;

mod attach;
mod backlinks;
mod block_form;
mod block_library;
mod dialect;
mod files;
mod find;
mod focus;
mod folding;
pub use folding::{FoldMemory, FoldState};
mod full_view;
mod help;
mod image_edit;
mod insert_table;
mod menus;
mod package;
mod palette;
mod path_check;
mod prefs;
mod progressive;
mod quick_open;
mod review;
mod section_form;
mod session;
mod tags;
mod updates;
mod vault;
mod workflow;
pub use dialect::InlineExtension;
pub use menus::MenuHost;
pub use vault::{Completion, NavHistory, Suggestion};

/// The three mutually exclusive view modes (spec 04 §3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    Rendered,
    Source,
    SideBySide,
}

/// Light/dark choice; `System` follows the OS (default). Picks the selected theme's light or
/// dark variant (ADR 0004).
pub type ThemeChoice = Appearance;

/// How long the first frame may wait for the selected theme's import (no flash of the
/// default theme at startup; a typical import takes 1–5 ms).
const FIRST_THEME_WAIT: Duration = Duration::from_millis(300);

/// How long the status bar shows a zoom change back to 100 %.
const ZOOM_NOTE: Duration = Duration::from_secs(2);

/// Startup options.
#[derive(Clone)]
pub struct AppOptions {
    /// Paths from the command line (`markise <file|folder>…`).
    pub open: Vec<PathBuf>,
    /// Print the timing log (`MARKISE_TIMING=1`).
    pub timing: bool,
    /// With `timing`: quit after the first document frame (or the first frame without a
    /// document) plus this many idle seconds, logging repaint counts (`MARKISE_TIMING_EXIT`).
    pub exit_after_idle: Option<f32>,
    /// Process start, for the startup measurement.
    pub start: Instant,
    /// Use system fonts (off in tests for determinism).
    pub system_fonts: bool,
    /// Worker hooks (tests inject delays / failures deterministically).
    pub hooks: Hooks,
    /// Loader stage hook (tests).
    pub load_hook: Option<StageHook>,
    /// Progressive open of large files (issue #126; `None`: off). Default: on with the
    /// default sizes unless `MARKISE_PROGRESSIVE_OPEN=0`.
    pub progressive: Option<markise_engine::load::ProgressiveOpts>,
    /// Settings file, user themes (`ConfigDir::None` in tests: nothing is read or written in
    /// the user's config folder).
    pub config: ConfigDir,
    /// Markdown parse options for opened documents.
    pub parse: ParseOptions,
    /// Syntax-highlight fenced code (View menu "Highlight Code"; session setting for now).
    pub highlight_code: bool,
    /// Diagnostic overrides of glyph hinting and the coverage curve (issue #172).
    pub text_tuning: crate::text_look::TextTuning,
    /// Short git commit of the build (About window), if known.
    pub commit: Option<String>,
    /// Shows the yes/no questions (unsaved changes, Move to Trash, …). Default: the in-app
    /// dialog ([`crate::confirm::InApp`], no OS window); the desktop app passes
    /// [`crate::confirm::native`]; tests pass [`crate::confirm::Scripted`].
    pub confirm: Arc<dyn crate::confirm::Confirm>,
    /// Files copied in a file manager, read on paste ([`crate::clipboard`]). Default: none;
    /// the desktop app passes the system clipboard's file list, tests a scripted one.
    pub clipboard_files: Arc<dyn crate::clipboard::ClipboardFiles>,
    /// Open the welcome tutorial at the first launch ([`crate::tutorial`]; the settings flag
    /// `tutorialShown` records it). The desktop app sets it; tests opt in.
    pub welcome: bool,
    /// Update checks (issue #70): the desktop app passes its HTTP client; the default (tests,
    /// tools) is [`crate::updates::UpdateSource::Off`]: nothing ever contacts the network.
    pub updates: crate::updates::UpdateSource,
    /// Watch the open document, its folder and the user theme folder for changes on disk
    /// (default: on). Tests that do not exercise watching turn it off: on macOS every watcher
    /// is an FSEvents registration, and those are serialized system-wide, so a suite opening
    /// one per test slows down and flakes under load (issue #151). Off, changes on disk are
    /// not noticed until the file is opened again.
    pub watch: bool,
    /// Chooses a file for an image field of a block's form, starting in the given folder.
    /// Default: the system's file dialog; tests pass their own.
    pub block_image_picker: Option<block_form::ImagePicker>,
    /// What draws blocks by their site's code (ADR 0023). `None`: nothing does, and they stay cards.
    /// The app passes [`crate::viewer::system_web_helpers`]; tests pass a helper of their own or none.
    pub web_helpers: Option<crate::viewer::HelperSource>,
    /// The spell checker (ADR 0028). Default: none, nothing is checked (tests, tools); the
    /// desktop app passes [`markise_spell::system_backend`], tests a word list.
    pub spelling: Option<markise_spell::BackendFactory>,
    /// Record the open folder and document at quit and reopen them at the next start
    /// (issue #290; the setting `files.restoreSession` turns it off). The desktop app sets
    /// it; tests opt in.
    pub session: bool,
}

impl Default for AppOptions {
    fn default() -> Self {
        AppOptions {
            open: Vec::new(),
            timing: false,
            exit_after_idle: None,
            start: Instant::now(),
            system_fonts: false,
            hooks: Hooks::default(),
            load_hook: None,
            progressive: markise_engine::load::ProgressiveOpts::from_env(),
            config: ConfigDir::None,
            parse: ParseOptions::default(),
            highlight_code: true,
            text_tuning: Default::default(),
            commit: None,
            confirm: Arc::new(crate::confirm::InApp),
            clipboard_files: Arc::new(crate::clipboard::NoFiles),
            welcome: false,
            updates: Default::default(),
            watch: true,
            block_image_picker: None,
            web_helpers: None,
            spelling: None,
            session: false,
        }
    }
}

/// What a link click should do (only http/https/mailto open without asking).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkAction {
    /// `http`, `https`, `mailto`: open in the browser / mail client.
    Open(String),
    /// Any other scheme (`file:`, `vscode:`, …): ask before handing it to the OS.
    Confirm(String),
    /// `#anchor` inside the document.
    Anchor(String),
    /// A Markdown file next to the document: open it in Markise.
    LocalDoc(PathBuf),
    /// Another local path: not opened (reported).
    LocalOther(PathBuf),
}

fn scheme(target: &str) -> Option<&str> {
    let (s, _) = target.split_once(':')?;
    // a single letter is a Windows drive (`C:\…`), not a scheme
    (s.len() >= 2
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.')))
    .then_some(s)
}

pub fn classify_link(target: &str, base_dir: Option<&Path>) -> LinkAction {
    let t = target.trim();
    if t.starts_with('#') {
        return LinkAction::Anchor(t.to_string());
    }
    if let Some(s) = scheme(t) {
        return match s.to_ascii_lowercase().as_str() {
            "http" | "https" | "mailto" => LinkAction::Open(t.to_string()),
            _ => LinkAction::Confirm(t.to_string()),
        };
    }
    let file = t.split('#').next().unwrap_or("");
    let p = base_dir.map_or_else(|| PathBuf::from(file), |d| d.join(file));
    if is_markdown(&p) {
        LinkAction::LocalDoc(p)
    } else {
        LinkAction::LocalOther(p)
    }
}

struct DocState {
    /// Unique per opened document (stale job results are matched against it).
    id: u64,
    /// The `keyBinding` settings value last applied to this document's keymap.
    key_bindings_applied: Option<Vec<(String, String)>>,
    /// The file; for an untitled document a placeholder in the folder Save As proposes
    /// (relative links and images resolve against it) — see [`DocState::file`].
    path: PathBuf,
    /// A new document that has never been saved (File → New): no file on disk yet.
    untitled: bool,
    viewer: DocViewer,
    lossy: bool,
    deleted: bool,
    /// The disk content the saved revision corresponds to (loaded or last saved).
    disk: Option<DiskVersion>,
    /// UI state of the source editor (Source and Side by Side modes).
    source_ui: SourceEditor,
    /// Session revision counter of the newest successful save (orders save results).
    saved_rev: u64,
    /// Content identity of the text the saved revision holds: undoing back to it reads clean
    /// although the session state differs (ADR 0006 §4.3 intent).
    saved_fp: Option<TextFp>,
    /// Content identity of the current text, cached per session revision counter.
    fp_cache: std::cell::Cell<Option<(u64, TextFp)>>,
    /// Progressive open (issue #126): the session holds only the first part of the file
    /// (the rest is loading, or failed to load). Never saved, backed up or exported as is.
    partial: bool,
}

/// Content identity of a document text: length and hash — the same identity the load and
/// save workers compute for the bytes they read or write ([`DiskVersion::text_identity`]), so
/// a loaded or saved text never has to be hashed again on the UI thread (issue #29).
type TextFp = markise_engine::save::TextIdentity;

fn text_fp(text: &str) -> TextFp {
    markise_engine::save::text_identity(text)
}

/// The content identity of a loaded document's text, from what the loader read (a lossily
/// decoded text differs from the bytes: hashed here; such files are rare and cannot be saved).
fn loaded_fp(loaded: &Loaded) -> TextFp {
    if loaded.lossy {
        text_fp(loaded.doc.text())
    } else {
        debug_assert_eq!(loaded.version.text_identity(), text_fp(loaded.doc.text()));
        loaded.version.text_identity()
    }
}

impl DocState {
    /// The document's file on disk (`None` for an untitled document).
    fn file(&self) -> Option<&Path> {
        (!self.untitled).then_some(self.path.as_path())
    }

    /// Name shown in the title bar and questions.
    fn display_name(&self) -> String {
        if self.untitled {
            return "Untitled".into();
        }
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Kept for call sites that fold edits into the document state: the session is the only
    /// state now, so there is nothing to fold.
    fn sync(&mut self) {}

    /// Unsaved changes: the text differs from the saved one, or a comment draft is open in a
    /// card (issue #87; it counts for every workflow that asks before discarding: close,
    /// New, Open, reload, recovery backups — Codex review of #158).
    fn dirty(&self) -> bool {
        self.viewer.has_card_draft() || self.dirty_text()
    }

    /// The session's text differs from the saved text (a card draft not counted).
    fn dirty_text(&self) -> bool {
        let s = &self.viewer.ed.session;
        if !s.is_dirty() {
            // the saved state itself (StateId, ADR 0006 §4.3)
            return false;
        }
        if !s.hints().is_empty() {
            // a hinted state is never the saved one (saving would materialise escapes)
            return true;
        }
        // another state with exactly the saved text (e.g. edited back by hand)
        let Some(saved) = self.saved_fp else { return true };
        if s.text().len() != saved.0 {
            return true; // no hashing while the length differs (typing)
        }
        self.current_fp() != saved
    }

    /// Content identity of the current text (hashed once per revision; only when the length
    /// matches the saved text's).
    fn current_fp(&self) -> TextFp {
        let key = self.viewer.ed.session.revision().counter;
        if let Some((k, fp)) = self.fp_cache.get()
            && k == key
        {
            return fp;
        }
        let fp = text_fp(self.viewer.ed.session.text());
        self.fp_cache.set(Some((key, fp)));
        fp
    }

    /// What a save writes now, its revision and the session state it records as saved.
    /// Literal hints are materialised first (ADR 0006 §2.6).
    fn snapshot(&mut self) -> (SaveText, u64, Option<SaveSnapshot>) {
        match self.viewer.ed.edit(|s| s.prepare_save()) {
            Ok(snap) => (SaveText::Exact(snap.text.clone()), snap.counter, Some(snap)),
            Err(_) => (
                SaveText::Exact(self.viewer.ed.session.doc().snapshot()),
                self.viewer.ed.session.revision().counter,
                None,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoadReason {
    Open,
    /// Open after the user chose Discard: installs without asking again.
    OpenDiscarding,
    /// Watcher event: check for an external change.
    Reload,
    /// The user chose "reload from disk": replace the document even with local edits.
    AcceptReload,
}

struct LoadInfo {
    path: PathBuf,
    started: Instant,
    reason: LoadReason,
    generation: u64,
}

/// What to do after a successful save — only if the save covered the current text.
enum Then {
    Nothing,
    Close,
    Open(PathBuf),
    Install(Box<Loaded>),
    /// File → New: replace the document with an untitled one.
    New,
    /// Help → Tutorial: replace the document with the tutorial's scratch copy.
    Tutorial,
}

struct SaveRequest {
    /// Overwrite authorization: the disk version the user saw (None = the recorded version).
    expect: Option<Expect>,
    /// Save As: write to this file and make it the document's file.
    target: Option<PathBuf>,
    then: Then,
}

struct Saving {
    doc_id: u64,
    rx: Receiver<Saved>,
    then: Then,
    /// The session state the save writes (marked saved on success).
    snap: Option<SaveSnapshot>,
    /// Save As: the document's new file once the save succeeded.
    target: Option<PathBuf>,
    /// The file written.
    path: PathBuf,
}

/// A question waiting for the user.
enum Ask {
    /// Unsaved changes: Save / Discard / Cancel, then continue with the action.
    Unsaved(Then),
    /// A changed draft in a block's form: Save / Discard / Cancel, then continue.
    BlockDraft(block_form::DraftNext),
    /// A link with a non-web scheme.
    Link(String),
    /// "Import theme…": a theme of that name exists; replace it?
    ReplaceTheme { src: PathBuf, existing: Vec<PathBuf> },
    /// Move to Trash from the file tree.
    Trash(PathBuf),
    /// Create the note `rel` (vault path) for an unresolved link (spec 06 V2.8).
    CreateNote { rel: String },
    /// Save Copy Without Comments: accept or reject the pending suggestions in the copy?
    /// `doc` / `counter`: the document and revision it was asked for (a copy is written only
    /// of that state; the question goes when the document is replaced).
    CleanCopy { suggestions: usize, doc: u64, counter: u64 },
    /// Preferences → Reset to Defaults for this section.
    ResetPrefs(crate::prefs::Section),
}

enum Banner {
    Error(String),
    Info(String),
    /// External change while there are unsaved local edits.
    Conflict(Box<Loaded>),
    /// Save refused: the file changed on disk (`found` = what is there now). `target`: the
    /// Save As destination that conflicted ("Overwrite" retries it, not the old file).
    SaveConflict {
        found: Option<DiskVersion>,
        target: Option<PathBuf>,
    },
    /// What was just done, which one press takes back: for that document and revision, and for a while.
    Undo {
        text: String,
        origin: (u64, u64),
        until: f64,
    },
}

/// How long a notice with Undo stays, in seconds.
const UNDO_NOTICE_SECONDS: f64 = 8.0;

/// Notice shown while the open file is missing on disk (C18).
const DELETED_NOTICE: &str = "The file was deleted or moved on disk. Save to write it again.";

/// Measurement log state (env-gated).
struct Timing {
    enabled: bool,
    start: Instant,
    frames: u64,
    first_frame_logged: bool,
    /// Click/command time, size and path of the open being measured.
    open_started: Option<(Instant, usize, PathBuf)>,
    exit_after_idle: Option<f32>,
    idle_from: Option<(Instant, u64)>,
    idle_input_frames: u64,
    idle_unprompted_frames: u64,
}

impl Timing {
    fn log(&self, msg: &str) {
        if self.enabled {
            eprintln!(
                "markise-timing: t={:.1}ms {msg}",
                self.start.elapsed().as_secs_f64() * 1e3
            );
        }
    }
}

pub struct MarkiseApp {
    /// Keymap for host commands while no document is open (registry defaults + keyBinding).
    host_keymap: markise_engine::editor::keymap::Keymap,
    host_bindings_applied: Option<Vec<(String, String)>>,
    /// Test hook replacing the settings file's `keyBinding`.
    key_bindings_override: Option<Vec<(String, String)>>,
    ctx: Option<Context>,
    wake: Option<Wake>,
    hooks: Hooks,
    web_helpers: Option<crate::viewer::HelperSource>,
    /// The spell checker's backend and, once started, its thread (ADR 0028).
    spell_backend: Option<markise_spell::BackendFactory>,
    speller: Option<markise_spell::Speller>,
    load_hook: Option<StageHook>,
    doc: Option<DocState>,
    next_doc_id: u64,
    loader: Option<Loader>,
    load: Option<LoadInfo>,
    /// Progressive open settings (issue #126; `None`: off).
    progressive_opts: Option<markise_engine::load::ProgressiveOpts>,
    /// The progressive open of the document shown, waiting for its whole document
    /// ([`progressive`]).
    progressive: Option<progressive::Progressive>,
    /// A progressive open whose first part was not shown (the current document had unsaved
    /// edits): its whole document goes through the usual question; the current document's
    /// own continuation (`progressive`) stays until it is replaced.
    progressive_waiting: Option<progressive::Progressive>,
    /// A watcher event arrived while a load / save was running: check again afterwards.
    reload_pending: bool,
    saving: Option<Saving>,
    queued_save: Option<SaveRequest>,
    ask: Option<Ask>,
    allow_close: bool,
    source_visible: bool,
    /// Side by Side mode (spec 04 §3.3; exclusive with `source_visible`).
    side_by_side: bool,
    /// The mode ⌃⌘/ returns to from Side by Side: Source (`true`) or Rendered.
    sbs_return_source: bool,
    sbs: SideBySide,
    /// Keystroke processing times of the source editor (input → laid out and painted, ms;
    /// measurements, tests).
    pub source_input_ms: Vec<f64>,
    sidebar_visible: bool,
    /// The sidebar's Tags view (ADR 0027).
    tags_view: tags::TagsView,
    /// The sidebar's Backlinks view (issue #288).
    backlinks_view: backlinks::BacklinksView,
    /// Formatting toolbar state (spec 04 §3.2; shown per the `showToolbar` setting).
    toolbar: crate::toolbar::Toolbar,
    find: find::FindState,
    workflow: workflow::Workflow,
    quick: quick_open::QuickOpen,
    /// The command palette (issue #289).
    palette: palette::Palette,
    tab: Tab,
    /// Recent files of the session and the sidebar's collapsed sections.
    side: crate::sidebar::SideState,
    tree: Option<FileTree>,
    themes: ThemeManager,
    /// The theme report window is open.
    theme_report: bool,
    /// The "Font & size" window is open.
    font_window: bool,
    /// The Insert Table dialog is open, with its size (issue #164).
    insert_table: Option<insert_table::InsertTable>,
    section_form: Option<section_form::SectionForm>,
    /// A section's row in the outline being dragged, and what follows it.
    section_panel: crate::section_panel::PanelState,
    /// The full-window view, while it is open.
    full_view: Option<full_view::FullView>,
    /// Decodes whole images for the full-window view.
    whole_images: full_view::WholeImages,
    /// A surface asked for a full-window view of this in this frame.
    full_view_request: Option<crate::viewer::ViewTarget>,
    /// A command the document view handed over this frame (its shortcut or context menu item
    /// opens a dialog first), run like its menu item after the view.
    pending_command: Option<&'static str>,
    /// Undo, Redo or Select All for the focused text field, given to it before the Find bar
    /// reads its input: the same frame from a menu or shortcut, the next one when chosen later
    /// in the frame, e.g. in the command palette (issue #295).
    field_keys: Vec<egui::Event>,
    /// The Preferences window (issue #50).
    prefs: crate::prefs::PrefsState,
    /// Colours of the Preferences theme cards (refreshed while the window is open).
    swatches: Vec<(ThemeId, Option<crate::prefs::Swatch>)>,
    /// Summary of the last "Import theme…" (shown in the report window).
    installed: Option<InstallDone>,
    /// Fingerprint of the theme the egui visuals were built from, and whether for a
    /// high-density display.
    visuals_fp: Option<(u64, bool)>,
    text_tuning: crate::text_look::TextTuning,
    /// [`ThemeManager::generation`] of `theme`.
    theme_gen: u64,
    /// New font definitions were handed to egui; they apply at the next pass, so the font
    /// generation (part of every layout cache key) is bumped only then — otherwise layouts
    /// shaped with the old fonts would be cached under the new generation.
    fonts_pending: bool,
    parse: ParseOptions,
    watcher: Option<FileWatcher>,
    images: TextureStore,
    /// Code highlighter (created with the first frame's repaint callback; its worker starts
    /// on the first code block shown).
    highlighter: Option<Arc<crate::highlight::CodeHighlighter>>,
    highlight_code: bool,
    /// Diagram renderer (created with the first frame's repaint callback; its worker starts on
    /// the first diagram shown) and the Diagrams preference (spec 01 §4.6, default off).
    diagram_renderer: Option<Arc<crate::diagram::DiagramRenderer>>,
    diagrams: bool,
    /// Document text: the parley shaper and glyph atlas (bundled fonts until the first font
    /// definitions are installed).
    parley: crate::text_paint::ParleyText,
    banner: Option<Banner>,
    title: String,
    pending_open: Vec<PathBuf>,
    timing: Timing,
    font_gen: u64,
    theme: Theme,
    /// File → Export state (running job, previous export, result message).
    pub(crate) export: crate::export_ui::ExportUi,
    /// Status bar word count of the open document (by document id; issue #53).
    word_count: Option<(u64, crate::word_count::WordCount)>,
    /// Side by Side: the word count follows the source pane's selection (`true`) or the
    /// rendered pane's: the pane that has, or last had, the keyboard focus.
    word_count_source_pane: bool,
    /// Number of frames run (for tests and the idle-repaint measurement).
    pub frames: u64,
    /// Native menu bar (macOS, Windows); `None`: the egui menu bar is shown.
    menu_host: Option<Box<dyn MenuHost>>,
    /// Platform whose menus and shortcuts are shown.
    menu_platform: markise_engine::editor::keymap::Platform,
    /// About Markise window.
    about: crate::about::About,
    commit: Option<String>,
    /// The status bar shows the zoom until then (it changed), and always while not 100 %.
    zoom_note_until: Option<Instant>,
    /// File operations in progress (the inline rename) and the save-dialog test hook.
    pub(crate) files: files::FileOps,
    /// Shows the yes/no questions ([`AppOptions::confirm`]).
    confirm: Arc<dyn crate::confirm::Confirm>,
    /// Number of the open question ([`crate::confirm::Question::id`]): changes whenever a
    /// question is opened or answered, so an answer never applies to another question.
    question_id: u64,
    /// The widget that had the keyboard focus when the open question appeared (given back
    /// after the answer; nothing has the focus while a question is open).
    focus_before_question: Option<(egui::Id, u8)>,
    /// Vault file map, link following, Back / Forward, link autocomplete (spec 06).
    vault: vault::VaultState,
    /// Comments and suggestions: the switch, the panel's list, clean copies (ADR 0012).
    review: review::ReviewState,
    /// Pasted and dropped images and files being written (spec 04 §7.1).
    attach: attach::AttachState,
    image_edit: image_edit::ImageEditState,
    /// How long the first frame waits for the selected theme ([`FIRST_THEME_WAIT`]; tests).
    first_theme_wait: Duration,
    /// [`AppOptions::watch`]: create the document/folder watcher on the first frame.
    watch: bool,
    /// First launch: open the tutorial once the settings are read ([`AppOptions::welcome`]).
    welcome_pending: bool,
    /// Help → Keyboard Shortcuts.
    cheat_sheet: crate::shortcuts::CheatSheet,
    /// Update check: the launch check, Check for Updates…, the notice (issue #70).
    updates: crate::updates::UpdateState,
    /// The open document's block package (ADR 0019).
    package: package::PackageState,
    /// The form of a block in the side panel (ADR 0020).
    block_form: block_form::BlockFormState,
    /// The folds of each document, for the session (issue #291).
    folds: folding::FoldMemory,
    block_library: block_library::BlockLibraryState,
    /// Session restore (issue #290).
    session: session::SessionRestore,
    /// Focus mode (issue #290).
    focus: focus::FocusMode,
}

impl MarkiseApp {
    pub fn new(mut opts: AppOptions) -> Self {
        let package = package::PackageState::new(&opts.config);
        let opts_picker = opts.block_image_picker.clone();
        let web_helpers = opts.web_helpers.clone();
        let mut themes = ThemeManager::new(opts.config, opts.system_fonts);
        themes.set_watch(opts.watch);
        let diagrams = themes.diagrams();
        let mut vault = vault::VaultState::new(opts.parse.wikilinks);
        vault.inline_allowed = opts.parse.clone();
        dialect::apply_settings(&mut opts.parse, &themes);
        opts.parse.wikilinks &= themes.wikilinks();
        let review = review::ReviewState::new(opts.parse.critic_markup);
        let session = session::SessionRestore::new(opts.session, opts.open.is_empty());
        opts.parse.critic_markup &= themes.critic_markup();
        MarkiseApp {
            host_keymap: markise_engine::editor::keymap::Keymap::new(
                &markise_engine::editor::command::Registry::for_format(&markise_md::MarkdownFormat::default()),
                markise_engine::editor::keymap::Platform::current(),
            ),
            host_bindings_applied: None,
            key_bindings_override: None,
            ctx: None,
            wake: None,
            hooks: opts.hooks,
            web_helpers,
            spell_backend: opts.spelling,
            speller: None,
            watch: opts.watch,
            load_hook: opts.load_hook,
            doc: None,
            next_doc_id: 1,
            loader: None,
            load: None,
            progressive_opts: opts.progressive,
            progressive: None,
            progressive_waiting: None,
            reload_pending: false,
            saving: None,
            queued_save: None,
            ask: None,
            allow_close: false,
            source_visible: false,
            side_by_side: false,
            sbs_return_source: false,
            sbs: SideBySide::default(),
            source_input_ms: Vec::new(),
            sidebar_visible: true,
            tags_view: Default::default(),
            backlinks_view: Default::default(),
            toolbar: Default::default(),
            find: Default::default(),
            workflow: Default::default(),
            quick: Default::default(),
            palette: Default::default(),
            tab: Tab::Outline,
            side: Default::default(),
            tree: None,
            themes,
            theme_report: false,
            font_window: false,
            insert_table: None,
            section_form: None,
            section_panel: Default::default(),
            full_view: None,
            whole_images: Default::default(),
            full_view_request: None,
            pending_command: None,
            field_keys: Vec::new(),
            prefs: Default::default(),
            swatches: Vec::new(),
            installed: None,
            visuals_fp: None,
            text_tuning: opts.text_tuning,
            theme_gen: 0,
            fonts_pending: false,
            parse: opts.parse,
            watcher: None,
            images: TextureStore::default(),
            highlighter: None,
            highlight_code: opts.highlight_code,
            diagram_renderer: None,
            diagrams,
            parley: crate::text_paint::ParleyText::bundled(),
            banner: None,
            title: String::new(),
            pending_open: opts.open,
            timing: Timing {
                enabled: opts.timing,
                start: opts.start,
                frames: 0,
                first_frame_logged: false,
                open_started: None,
                exit_after_idle: opts.exit_after_idle,
                idle_from: None,
                idle_input_frames: 0,
                idle_unprompted_frames: 0,
            },
            font_gen: 0,
            theme: Theme::light(),
            export: Default::default(),
            word_count: None,
            word_count_source_pane: true,
            frames: 0,
            menu_host: None,
            menu_platform: markise_engine::editor::keymap::Platform::current(),
            about: Default::default(),
            commit: opts.commit,
            zoom_note_until: None,
            files: Default::default(),
            confirm: opts.confirm,
            question_id: 0,
            focus_before_question: None,
            vault,
            review,
            attach: attach::AttachState::new(opts.clipboard_files),
            image_edit: Default::default(),
            first_theme_wait: FIRST_THEME_WAIT,
            welcome_pending: opts.welcome,
            cheat_sheet: Default::default(),
            updates: crate::updates::UpdateState::new(opts.updates),
            package,
            block_form: block_form::BlockFormState::new(opts_picker),
            folds: folding::FoldMemory::default(),
            block_library: Default::default(),
            session,
            focus: Default::default(),
        }
    }

    /// The spell thread while spelling is on (started on first use; ADR 0028).
    fn speller_for_frame(&mut self) -> Option<markise_spell::Speller> {
        if !self.themes.editing().spellcheck {
            return None;
        }
        if self.speller.is_none() {
            let factory = self.spell_backend.clone()?;
            let wake = self.wake.clone()?;
            let dict = self.themes.settings_file().map(|p| p.with_file_name("dictionary.txt"));
            self.speller = Some(markise_spell::Speller::spawn(factory, wake, dict));
        }
        self.speller.clone()
    }

    // ------------------------------------------------------------------ accessors (tests)

    /// Repaint callback for workers (a no-op before the first frame).
    pub(crate) fn wake_handle(&self) -> Wake {
        self.wake.clone().unwrap_or_else(|| Arc::new(|| {}))
    }

    /// The open document's file (`None` without a document or for an untitled one).
    pub fn document_path(&self) -> Option<&Path> {
        self.doc.as_ref().and_then(|d| d.file())
    }

    /// An untitled (never saved) document is open.
    pub fn is_untitled(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.untitled)
    }

    pub fn model(&self) -> Option<&Arc<DocModel>> {
        self.doc.as_ref().map(|d| d.viewer.model())
    }

    /// The theme's generated content (heading prefixes, quote marks) the document fonts cannot
    /// draw: `(selector, text)` pairs, skipped when laying out.
    pub fn undrawable_generated(&mut self) -> Vec<(String, String)> {
        markise_layout::block::undrawable_generated(&self.theme, &mut self.parley.shaper)
    }

    /// Pixels per point the document text is shaped and rasterised for (diagnostics, tests).
    pub fn document_text_scale(&self) -> f32 {
        self.parley.shaper.scale()
    }

    /// Counters of the document text's glyph atlas.
    pub fn glyph_atlas_stats(&self) -> crate::text_paint::AtlasStats {
        self.parley.atlas.stats()
    }

    /// The text of the document the preview shows (the model's document).
    pub fn viewed_text(&self) -> Option<&str> {
        self.doc.as_ref().map(|d| d.viewer.ed.session.text())
    }

    /// A load is running (also while a progressively opened document waits for the rest of
    /// its file).
    pub fn is_loading(&self) -> bool {
        self.load.is_some() || self.progressive.is_some() || self.progressive_waiting.is_some()
    }

    /// A load or save job is running.
    pub fn is_busy(&self) -> bool {
        self.saving.is_some() || self.is_loading()
    }

    /// A save job is running.
    pub fn is_saving(&self) -> bool {
        self.saving.is_some()
    }

    pub fn in_source_mode(&self) -> bool {
        self.source_visible
    }

    /// The current view mode (spec 04 §3.3).
    pub fn view_mode(&self) -> ViewMode {
        if self.side_by_side {
            ViewMode::SideBySide
        } else if self.source_visible {
            ViewMode::Source
        } else {
            ViewMode::Rendered
        }
    }

    /// Vertical scroll offset of the source editor (points), if it exists.
    pub fn source_scroll_offset(&self) -> Option<f32> {
        let p = self.doc.as_ref()?.viewer.ed.source.as_ref()?;
        Some(p.view.scroll_y() as f32)
    }

    /// Source line (fractional) at the top of the source editor's viewport.
    pub fn source_top_line(&self) -> Option<f32> {
        let p = self.doc.as_ref()?.viewer.ed.source.as_ref()?;
        Some(p.view.line_at_y(p.view.scroll_y()))
    }

    /// The source editor's selection (byte offsets), if it is open (tests).
    pub fn source_selection(&self) -> Option<std::ops::Range<usize>> {
        let p = self.doc.as_ref()?.viewer.ed.source.as_ref()?;
        Some(p.sel.primary().range())
    }

    /// The source editor's caret offset, if it is open (tests).
    pub fn source_caret(&self) -> Option<usize> {
        let p = self.doc.as_ref()?.viewer.ed.source.as_ref()?;
        Some(p.sel.primary().focus.offset)
    }

    /// The fold toggles in the Source mode's gutter in the last frame (tests, issue #291).
    pub fn source_fold_marks(&self) -> Vec<crate::source::SourceFoldMark> {
        self.doc
            .as_ref()
            .map_or_else(Vec::new, |d| d.source_ui.fold_marks().to_vec())
    }

    /// Source editor display preferences (View menu; persisted as `source`).
    pub fn source_prefs(&self) -> markise_engine::settings::SourceSettings {
        self.themes.source_prefs()
    }

    pub fn set_source_prefs(&mut self, p: markise_engine::settings::SourceSettings) {
        self.themes.set_source_prefs(p);
    }

    /// The source editor's screen rectangle at the last frame (tests click into it).
    pub fn source_rect(&self) -> Option<egui::Rect> {
        self.doc.as_ref()?.source_ui.rect()
    }

    /// Whether the source editor has the keyboard focus.
    fn source_focused(&self) -> bool {
        match (&self.doc, &self.ctx) {
            (Some(d), Some(c)) => d.viewer.ed.source.is_some() && (self.source_visible || d.source_ui.has_focus(c)),
            _ => false,
        }
    }

    /// Screen rectangle (last frame) of the document item holding `offset` (tests).
    pub fn viewer_item_rect(&self, offset: usize) -> Option<egui::Rect> {
        self.doc.as_ref()?.viewer.item_screen_rect(offset)
    }

    /// Whole-window zoom factor (View → Zoom In / Zoom Out / Actual Size; issue #43).
    pub fn zoom(&self) -> f32 {
        self.themes.zoom()
    }

    /// Sets the whole-window zoom (clamped to 50–300 %, persisted); the status bar shows it.
    pub fn set_zoom(&mut self, z: f32) {
        self.themes.set_zoom(z);
        self.zoom_note_until = Some(Instant::now() + ZOOM_NOTE);
        if let Some(c) = &self.ctx {
            c.request_repaint();
        }
    }

    /// Zoom In (`dir` > 0) / Zoom Out by one 10 % step.
    fn zoom_step(&mut self, dir: i32) {
        let tenths = (self.zoom() * 10.0).round() as i32 + dir.signum();
        self.set_zoom(tenths as f32 / 10.0);
    }

    /// Side by Side divider position (fraction of the width for the source pane).
    pub fn side_by_side_split(&self) -> f32 {
        self.themes.side_by_side_split().unwrap_or(DEFAULT_SPLIT)
    }

    pub fn set_side_by_side_split(&mut self, v: f32) {
        self.themes.set_side_by_side_split(v);
    }

    pub fn viewer(&mut self) -> Option<&mut DocViewer> {
        self.doc.as_mut().map(|d| &mut d.viewer)
    }

    /// The words flagged by the last frame of the rendered view (`source`: of Source Mode) and
    /// the screen boxes of their squiggles (ADR 0028; tests).
    pub fn flagged_words(&self, source: bool) -> (Vec<crate::spelling::Flagged>, Vec<egui::Rect>) {
        let Some(d) = self.doc.as_ref() else {
            return Default::default();
        };
        let s = d.viewer.spelling(source);
        (s.shown().to_vec(), s.painted().to_vec())
    }

    /// The document text while the source editor is open (tests).
    pub fn source_buffer(&self) -> Option<&str> {
        let d = self.doc.as_ref()?;
        d.viewer.ed.source.as_ref()?;
        Some(d.viewer.ed.session.text())
    }

    /// Test hook: edits the document text as a whole through the source editor (the change is
    /// applied as verbatim minimal patches — one "Typing" transaction — exactly as if typed).
    pub fn edit_source_text(&mut self, f: impl FnOnce(&mut String)) {
        let Some(d) = self.doc.as_mut() else { return };
        if d.viewer.ed.source.is_none() {
            return;
        }
        let old = d.viewer.ed.session.text().to_string();
        let mut new = old.clone();
        f(&mut new);
        let ps = crate::source::diff_patches(&old, &new);
        if ps.is_empty() {
            return;
        }
        // the caret after the last change (in post-edit coordinates)
        let mut shift = 0isize;
        let mut caret = 0usize;
        for p in ps.patches() {
            caret = (p.range.start as isize + shift) as usize + p.insert.len();
            shift += p.insert.len() as isize - p.range.len() as isize;
        }
        let ed = &mut d.viewer.ed;
        ed.release();
        let _ = ed
            .session
            .source_edit("Typing", ps, Some(markise_doc::Selection::caret(caret)));
        ed.sync();
        ed.source_selection_from_session();
    }

    /// The authoritative text of the document.
    pub fn document_text(&self) -> Option<String> {
        Some(self.doc.as_ref()?.viewer.ed.session.text().to_string())
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// Unsaved edits exist.
    pub fn is_dirty(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.dirty())
    }

    /// Blocks until the file watcher has applied every earlier request (tests only: never on
    /// a real UI thread). `Err` names watches that are not in effect.
    pub fn wait_for_watches(&self) -> Result<(), String> {
        self.watcher.as_ref().map_or(Ok(()), |w| w.sync())
    }

    /// Test hook: how long the first frame may wait for the settings and the selected theme
    /// (default [`FIRST_THEME_WAIT`], a startup budget). Tests that check "no flash of the
    /// default theme" raise it, so a loaded machine cannot exhaust the budget (issue #42).
    #[doc(hidden)]
    pub fn set_first_theme_wait(&mut self, wait: Duration) {
        self.first_theme_wait = wait;
    }

    /// Test hook: blocks until the document/folder watch and the theme folder watch have
    /// applied every request, so their catch-up events are queued for the next frame (never
    /// on a real UI thread). See [`MarkiseApp::background_settled`].
    /// `None` when a watcher did not answer within `timeout` (a hang guard: the test fails
    /// instead of blocking); `Err` names a watch that is not in effect.
    #[doc(hidden)]
    pub fn sync_background_watches(&self, timeout: Duration) -> Option<Result<(), String>> {
        let t = Instant::now();
        let doc = match &self.watcher {
            Some(w) => w.sync_within(Some(timeout))?,
            None => Ok(()),
        };
        let themes = self.themes.sync_watch(timeout.saturating_sub(t.elapsed()))?;
        Some(doc.and(themes))
    }

    /// Test hook (issue #147): file-system events the app's watchers (open document and
    /// folder, theme folder) passed on so far. Such an event can arrive at any time — the file
    /// system reports with a delay, on macOS even changes made just before a watch started —
    /// so no "settled" state excludes it; quiet checks compare this count before and after.
    #[doc(hidden)]
    pub fn watch_fs_events(&self) -> u64 {
        self.watcher.as_ref().map_or(0, FileWatcher::fs_events) + self.themes.watch_fs_events()
    }

    /// Test hook ("background settled", issue #42): no background job is outstanding — no
    /// load or save, the theme worker, vault scanner, file tree lister, image decoders and
    /// the highlight / diagram / math workers have nothing queued or unapplied, and every
    /// watch request was covered by [`MarkiseApp::sync_background_watches`]. Once this holds
    /// after a frame, nothing wakes the UI until new input arrives, so tests wait for it
    /// instead of sleeping (idle-repaint checks, `Harness::run`). Startup work that is still
    /// to be *started* (files queued for opening) counts as outstanding.
    #[doc(hidden)]
    pub fn background_settled(&self) -> bool {
        !self.is_busy()
            && self.queued_save.is_none()
            && !self.reload_pending
            && self.pending_open.is_empty()
            && !self.fonts_pending
            && self.themes.is_idle()
            && self.watcher.as_ref().is_none_or(FileWatcher::is_synced)
            && self.vault_settled()
            && self.review_settled()
            && self.attach_settled()
            && self.image_edit.is_settled()
            && self.images.is_idle()
            && self.doc.as_ref().is_none_or(|d| !d.viewer.site_busy())
            && self.full_view_settled()
            && self.tree.as_ref().is_none_or(FileTree::is_idle)
            && !self.highlighter.as_ref().is_some_and(|h| h.busy())
            && !self.diagram_renderer.as_ref().is_some_and(|d| d.busy())
            && !self.export.is_running()
            && self.updates.running.is_none()
            && self.package.is_idle()
            && self.session_settled()
            && self.find_settled()
            && self.recent_settled()
            && self.block_form.is_idle()
            && self.word_count.as_ref().is_none_or(|(_, w)| w.settled())
            && self.doc.as_ref().is_none_or(|d| d.viewer.comments_settled())
            // every published result's wake-up has returned (a result can be taken before
            // the worker's wake runs; that late wake must not land in an idle check)
            && crate::wake_track::unwoken() == 0
            && markise_engine::wake_track::unwoken() == 0
            && markise_blocks::wake_track::unwoken() == 0
    }

    /// The open document's file was deleted on disk and not recreated (tests).
    pub fn document_deleted(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.deleted)
    }

    /// Text of the banner, if any (tests).
    pub fn banner_text(&self) -> Option<String> {
        self.banner.as_ref().map(|b| match b {
            Banner::Error(e) => format!("error: {e}"),
            Banner::Info(m) | Banner::Undo { text: m, .. } => m.clone(),
            Banner::Conflict(_) => "conflict: changed on disk".into(),
            Banner::SaveConflict { .. } => "save-conflict".into(),
        })
    }

    /// A yes/no question is open (unsaved changes, link, theme, Move to Trash, export
    /// overwrite).
    pub fn is_asking(&self) -> bool {
        self.question().is_some()
    }

    pub fn set_theme_choice(&mut self, c: ThemeChoice) {
        self.themes.set_appearance(c);
    }

    /// Orderly shutdown: writes pending settings and the session to restore.
    pub fn on_exit(&mut self) {
        self.themes.flush();
        // after the flush: the record follows the setting as saved, by whichever instance
        self.session_write();
    }

    /// Selects a style, keeping the colors (menu, tests).
    pub fn select_style(&mut self, id: StyleId) {
        self.themes.select_style(id);
    }

    /// Selects a color family, keeping the style (menu, tests).
    pub fn select_colors(&mut self, id: ThemeId) {
        self.themes.select_colors(id);
    }

    /// Sets the typography overrides (menu, tests).
    pub fn set_overrides(&mut self, o: Overrides) {
        self.themes.set_overrides(o);
    }

    /// Selects a complete theme: its style and colors (menu, tests).
    pub fn select_theme(&mut self, id: ThemeId) {
        self.themes.select(id);
    }

    /// The theme currently rendered.
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn theme_manager(&self) -> &ThemeManager {
        &self.themes
    }

    /// Names in the file tree as last shown, top to bottom (tests: wait for the listing).
    pub fn file_tree_rows(&self) -> Vec<String> {
        self.tree.as_ref().map(|t| t.row_names()).unwrap_or_default()
    }

    /// The sidebar's Recent files, the most recent first (tests).
    pub fn recent_files(&self) -> &[PathBuf] {
        self.side.recent()
    }

    /// While a block or a section is being dragged keys edit nothing behind it, whoever holds the focus; Esc is
    /// what the drag itself goes by.
    fn drag_holds_the_keyboard(&self, ctx: &egui::Context) {
        let block = self.doc.as_ref().is_some_and(|d| d.viewer.is_dragging_block());
        if !(block || self.section_panel.is_dragging()) {
            return;
        }
        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                egui::Event::Key { key, .. } => *key == egui::Key::Escape,
                egui::Event::Text(_)
                | egui::Event::Paste(_)
                | egui::Event::Copy
                | egui::Event::Cut
                | egui::Event::Ime(_) => false,
                _ => true,
            })
        });
    }

    /// What dragging a section's row in the outline shows.
    pub fn section_drag_shown(&self) -> Option<&crate::section_panel::SectionDragShown> {
        self.section_panel.drag_shown()
    }

    /// Shows the Files (`true`) or Outline tab of the sidebar.
    pub fn show_files_tab(&mut self, files: bool) {
        self.tab = if files { Tab::Files } else { Tab::Outline };
    }

    /// The sidebar's view (activity bar).
    pub fn sidebar_tab(&self) -> Tab {
        self.tab
    }

    /// Chooses the sidebar's view (activity bar; tests).
    pub fn set_sidebar_tab(&mut self, tab: Tab) {
        self.tab = tab;
    }

    /// Expands or collapses a folder of the file tree.
    pub fn toggle_folder(&mut self, dir: &Path) {
        if let Some(t) = self.tree.as_mut() {
            t.toggle(dir);
        }
    }

    /// "Import theme…" with a known file (tests; the menu asks with a file dialog).
    pub fn import_theme(&mut self, css: PathBuf) {
        self.themes.install(css);
    }

    // ------------------------------------------------------------------ opening

    /// Opens a file (background load) or mounts a folder; asks first if the current
    /// document has unsaved edits.
    pub fn open(&mut self, path: PathBuf) {
        // what the user opens wins over the last session
        self.session_cancel();
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        if path.is_dir() {
            self.mount_folder(path);
            return;
        }
        if self.doc.as_ref().is_some_and(|d| d.file() == Some(path.as_path())) {
            return;
        }
        if let Some(then) = self.ask_before_leaving(Then::Open(path)) {
            self.perform_open(then);
        }
    }

    /// Opens a file whose path is already canonical and known to name a file (a vault index
    /// entry, a note just created): no file-system calls on the UI thread; the loader reports
    /// a file that vanished meanwhile.
    pub(crate) fn open_known_file(&mut self, path: PathBuf) {
        self.session_cancel();
        if self.doc.as_ref().is_some_and(|d| d.file() == Some(path.as_path())) {
            return;
        }
        if let Some(then) = self.ask_before_leaving(Then::Open(path)) {
            self.perform_open(then);
        }
    }

    /// Shows `path` (a folder) in the sidebar's file tree and watches it.
    fn mount_folder(&mut self, path: PathBuf) {
        if let Some(w) = self.watcher.as_mut() {
            w.watch_folder(&path);
        }
        self.remember_path(&path);
        self.tree = Some(FileTree::new(path));
        self.tab = Tab::Files;
        self.sidebar_visible = true;
    }

    /// Continues an open nobody has to be asked about.
    fn perform_open(&mut self, then: Then) {
        if let Then::Open(path) = then {
            self.open_now(path, LoadReason::Open);
        }
    }

    /// Asks what becomes of a changed block draft, then of unsaved edits, before `then`; `then`
    /// comes back when there is nothing to ask.
    fn ask_before_leaving(&mut self, then: Then) -> Option<Then> {
        if self.block_draft_changed() {
            self.set_ask(Ask::BlockDraft(block_form::DraftNext::Then(then)));
            None
        } else if self.is_dirty() {
            self.set_ask(Ask::Unsaved(then));
            None
        } else {
            Some(then)
        }
    }

    fn open_now(&mut self, path: PathBuf, reason: LoadReason) {
        if self.tree.is_none()
            && !self.workflow.drafts.contains(&path)
            && let Some(parent) = path.parent()
        {
            // Mount the file's folder (lazy listing, decision M1-1).
            self.tree = Some(FileTree::new(parent.to_path_buf()));
            if let Some(w) = self.watcher.as_mut() {
                w.watch_folder(parent);
            }
        }
        self.start_load(path, reason);
    }

    fn start_load(&mut self, path: PathBuf, reason: LoadReason) {
        let Some(wake) = self.wake.clone() else {
            self.pending_open.push(path);
            return;
        };
        if self.loader.is_none() {
            match Loader::with_progressive(self.parse.clone(), wake, self.load_hook.clone(), self.progressive_opts) {
                Ok(l) => self.loader = Some(l),
                Err(e) => {
                    self.banner = Some(Banner::Error(e));
                    return;
                }
            }
        }
        if self.timing.enabled && matches!(reason, LoadReason::Open | LoadReason::OpenDiscarding) {
            // (measurement only: no file access on the UI thread otherwise)
            let size = std::fs::metadata(&path).map(|m| m.len() as usize).unwrap_or(0);
            self.timing.open_started = Some((Instant::now(), size, path.clone()));
            self.timing
                .log(&format!("open-start path={} bytes={size}", path.display()));
        }
        // a watcher event only needs a full load when the content differs from what the
        // document was loaded from or last saved as: the loader compares right after reading
        // (our own save's event then costs one read, not a second parsed document; issue #29)
        let known = match reason {
            LoadReason::Reload => self
                .doc
                .as_ref()
                .filter(|d| d.file() == Some(path.as_path()))
                .and_then(|d| d.disk),
            _ => None,
        };
        // the single loader worker cancels whatever it was doing for an older request (and a
        // newer request supersedes an open waiting to be shown)
        self.progressive_waiting = None;
        let loader = self.loader.as_ref().expect("loader");
        let generation = match (known, reason) {
            (Some(v), _) => loader.request_unless(path.clone(), v),
            // opens may show the first part of a large file first (issue #126)
            (None, LoadReason::Open | LoadReason::OpenDiscarding) => loader.request_open(path.clone()),
            (None, _) => loader.request(path.clone()),
        };
        self.load = Some(LoadInfo {
            path,
            started: Instant::now(),
            reason,
            generation,
        });
    }

    fn poll_loading(&mut self) {
        let Some(loader) = &self.loader else { return };
        let mut got = None;
        while let Some((generation, r)) = loader.try_recv() {
            if self.load.as_ref().is_some_and(|l| l.generation == generation) {
                got = Some(r);
            } // else: superseded
        }
        let Some(r) = got else { return };
        let l = self.load.take().expect("load");
        match r {
            Err(e) => {
                // a file that cannot be opened (gone, unreadable) leaves Recent
                if matches!(l.reason, LoadReason::Open | LoadReason::OpenDiscarding) {
                    self.side.forget(&l.path);
                }
                self.banner = Some(Banner::Error(e));
            }
            Ok(Outcome::Unchanged { path, version, read }) => {
                self.timing.log(&format!(
                    "reload-unchanged path={} read={:.1}ms wall={:.1}ms",
                    path.display(),
                    read.as_secs_f64() * 1e3,
                    l.started.elapsed().as_secs_f64() * 1e3
                ));
                self.disk_unchanged(&path, version);
            }
            Ok(Outcome::Partial(part)) => self.partial_arrived(*part, l.reason, l.started),
            Ok(Outcome::Loaded(loaded)) => {
                self.log_loaded(&loaded, l.started);
                match l.reason {
                    LoadReason::Open => {
                        // edits may have been made while the open was pending
                        if let Some(Then::Install(loaded)) = self.ask_before_leaving(Then::Install(Box::new(loaded))) {
                            self.install(*loaded);
                        }
                    }
                    LoadReason::OpenDiscarding => self.install(loaded),
                    LoadReason::Reload => self.external_change(loaded),
                    LoadReason::AcceptReload => self.accept_reload(loaded),
                }
            }
        }
        if std::mem::take(&mut self.reload_pending) {
            self.request_reload();
        }
    }

    fn log_loaded(&self, loaded: &Loaded, started: Instant) {
        let t = loaded.timings;
        self.timing.log(&format!(
            "loaded path={} bytes={} items={} read={:.1}ms parse={:.1}ms model={:.1}ms wall={:.1}ms",
            loaded.path.display(),
            loaded.bytes,
            loaded.model.items.len(),
            t.read.as_secs_f64() * 1e3,
            t.parse.as_secs_f64() * 1e3,
            t.model.as_secs_f64() * 1e3,
            started.elapsed().as_secs_f64() * 1e3
        ));
    }

    /// The highlight source views use: the highlighter when highlighting is on.
    fn view_highlights(&self) -> Arc<dyn markise_layout::Highlights + Send + Sync> {
        match (&self.highlighter, self.highlight_code) {
            (Some(h), true) => h.clone(),
            _ => Arc::new(markise_layout::NoHighlights),
        }
    }

    /// The diagram source views use: the renderer when diagrams are on.
    fn view_diagrams(&self) -> Arc<dyn markise_layout::Diagrams + Send + Sync> {
        match (&self.diagram_renderer, self.diagrams) {
            (Some(d), true) => d.clone(),
            _ => Arc::new(markise_layout::NoDiagrams),
        }
    }

    /// A new viewer was created for a new document.
    fn document_changed(&mut self, viewer: &mut DocViewer) {
        if let Some(h) = &self.highlighter {
            h.document_changed();
        }
        if let Some(d) = &self.diagram_renderer {
            d.document_changed();
        }
        viewer.ed.view.set_highlights(self.view_highlights());
        viewer.ed.view.set_diagrams(self.view_diagrams());
    }

    /// Switches diagram rendering on or off (View menu "Diagrams"; spec 01 §4.6 preference,
    /// persisted in the settings file, default on — DG-2/DG-7).
    pub fn set_diagrams(&mut self, on: bool) {
        self.themes.set_diagrams(on);
        self.apply_diagrams(on);
    }

    /// Shows diagrams rendered or as source in the open document (no settings write).
    fn apply_diagrams(&mut self, on: bool) {
        self.diagrams = on;
        let d = self.view_diagrams();
        if let Some(doc) = self.doc.as_mut() {
            doc.viewer.ed.view.set_diagrams(d);
        }
    }

    /// Whether diagrams are rendered.
    pub fn diagrams(&self) -> bool {
        self.diagrams
    }

    /// The diagram renderer, once the first frame created it (tests).
    pub fn diagram_renderer(&self) -> Option<&Arc<crate::diagram::DiagramRenderer>> {
        self.diagram_renderer.as_ref()
    }

    /// Switches code highlighting on or off (View menu).
    pub fn set_highlight_code(&mut self, on: bool) {
        self.highlight_code = on;
        let h = self.view_highlights();
        if let Some(d) = self.doc.as_mut() {
            d.viewer.ed.view.set_highlights(h);
        }
    }

    /// Whether the formatting toolbar is shown (View → Toolbar, persisted as `showToolbar`;
    /// spec 04 §3.2). In this version it is shown over the rendered document only (Rendered,
    /// and the rendered pane of Side by Side); source mode has no toolbar yet.
    pub fn show_toolbar(&self) -> bool {
        self.themes.show_toolbar()
    }

    /// Where the formatting toolbar sits (Preferences → Appearance, persisted as
    /// `toolbarPosition`; spec 04 §3.2).
    pub fn toolbar_position(&self) -> markise_engine::settings::ToolbarPosition {
        self.themes.toolbar_position()
    }

    /// Preferences → Appearance → Toolbar position (commands `view.toolbarTop` / `view.toolbarBottom`).
    pub fn set_toolbar_position(&mut self, p: markise_engine::settings::ToolbarPosition) {
        if p != self.toolbar_position() {
            // an open drop-down belongs to the old placement
            self.toolbar.close();
        }
        self.themes.set_toolbar_position(p);
    }

    /// The toolbar sits at the bottom of the editor area.
    fn toolbar_at_bottom(&self) -> bool {
        self.toolbar_position() == markise_engine::settings::ToolbarPosition::Bottom
    }

    /// Whether the sidebar shows its Recent section (View → Show Recent Files, persisted as
    /// `sidebar.showRecent`; issue #57).
    pub fn show_recent(&self) -> bool {
        self.themes.show_recent()
    }

    /// View → Show Recent Files, and Hide Recent in the section's context menu.
    pub fn set_show_recent(&mut self, on: bool) {
        self.themes.set_show_recent(on);
    }

    /// Whether the status bar shows the word count (Preferences → General, persisted as
    /// `statusBar.showWordCount`; issue #53).
    pub fn show_word_count(&self) -> bool {
        self.themes.show_word_count()
    }

    pub fn set_show_word_count(&mut self, on: bool) {
        self.themes.set_show_word_count(on);
        if !on {
            self.word_count = None;
        }
    }

    /// The count the status bar shows (click it to cycle; persisted as `statusBar.count`).
    pub fn count_mode(&self) -> markise_engine::settings::CountMode {
        self.themes.count_mode()
    }

    pub fn set_count_mode(&mut self, mode: markise_engine::settings::CountMode) {
        self.themes.set_count_mode(mode);
    }

    /// Word-count statistics of the open document (tests): blocks counted, bytes read, the
    /// most bytes read in one frame.
    pub fn word_count_stats(&self) -> Option<markise_engine::count::CounterStats> {
        let (id, w) = self.word_count.as_ref()?;
        (self.doc.as_ref()?.id == *id).then(|| w.stats())
    }

    /// View → Toolbar.
    pub fn set_show_toolbar(&mut self, on: bool) {
        self.themes.set_show_toolbar(on);
        if !on {
            self.toolbar.close();
        }
    }

    /// The toolbar's controls as shown now (tests): `None` while no toolbar is visible.
    pub fn toolbar_state(&self) -> Option<crate::toolbar::Model> {
        self.toolbar_visible().then(|| self.toolbar_model(!self.side_by_side))
    }

    /// Toolbar drop-down open / groups collapsed into More (tests).
    pub fn toolbar(&self) -> &crate::toolbar::Toolbar {
        &self.toolbar
    }

    /// The toolbar is drawn this frame: enabled, a document is open and the rendered document
    /// is visible (not in source mode).
    fn toolbar_visible(&self) -> bool {
        self.show_toolbar() && self.doc.is_some() && !self.source_visible && self.chrome_shown()
    }

    /// Whether code highlighting is on.
    pub fn highlight_code(&self) -> bool {
        self.highlight_code
    }

    /// The code highlighter, once the first frame created it (tests).
    pub fn highlighter(&self) -> Option<&Arc<crate::highlight::CodeHighlighter>> {
        self.highlighter.as_ref()
    }

    fn install(&mut self, loaded: Loaded) {
        self.install_doc(loaded, false);
    }

    /// Installs the first part of a progressively opened file (issue #126): `loaded.doc` is
    /// the part, its version and decoding describe the whole file.
    fn install_partial(&mut self, loaded: Loaded) {
        self.install_doc_as(loaded, false, true);
    }

    /// Replaces the document; `untitled`: a new document without a file (`loaded.path` is
    /// its placeholder, not watched).
    fn install_doc(&mut self, loaded: Loaded, untitled: bool) {
        self.install_doc_as(loaded, untitled, false);
    }

    fn install_doc_as(&mut self, loaded: Loaded, untitled: bool, partial: bool) {
        // a progressive open still loading belongs to the document being replaced (and one
        // waiting to be shown is superseded by this install)
        self.progressive = None;
        self.progressive_waiting = None;
        // a question about the replaced document's content goes with it
        if matches!(self.ask, Some(Ask::CleanCopy { .. })) {
            self.ask = None;
            self.question_id += 1;
        }
        let recovered = self.workflow.drafts.contains(&loaded.path);
        self.forget_backup();
        let untitled = untitled || recovered;
        if recovered {
            self.workflow.recovered = Some(loaded.path.clone());
        }
        if !untitled {
            self.remember_path(&loaded.path);
        }
        if !untitled && self.themes.file_settings().record_recent {
            self.side.opened(&loaded.path);
        }
        let same = !untitled
            && self
                .doc
                .as_ref()
                .is_some_and(|d| d.file() == Some(loaded.path.as_path()));
        if !same {
            self.images.clear();
        }
        self.source_visible = false;
        self.sbs = SideBySide::default();
        self.sbs.sync_source = true;
        self.banner = loaded.lossy.then(|| {
            Banner::Info("The file is not valid UTF-8; it was decoded lossily and saving is disabled.".into())
        });
        if let Some(w) = self.watcher.as_mut() {
            if untitled {
                // a new document without a file: nothing on disk to watch
                w.clear_file();
            } else {
                w.watch_file(&loaded.path, Some(loaded.version));
            }
        }
        self.nav_leave();
        self.remember_block_views();
        self.remember_folds();
        let format: Arc<dyn markise_doc::DocumentFormat> = Arc::new(MarkdownFormat {
            opts: self.parse.clone(),
        });
        let saved_fp = if partial {
            // the whole file's identity (a lossily decoded one is hashed when it is complete)
            (!loaded.lossy).then(|| loaded.version.text_identity())
        } else {
            Some(loaded_fp(&loaded))
        };
        let mut viewer = DocViewer::new(format, loaded.doc, loaded.model, &self.theme, Some(loaded.path.clone()));
        viewer.partial = partial;
        viewer.set_font_generation(self.font_gen);
        self.document_changed(&mut viewer);
        // nothing in a block shows until it is known whether a package hides it (ADR 0024)
        viewer.ed.view.set_blocks_veiled(self.block_package_store_in_use());
        let id = self.next_doc_id;
        self.next_doc_id += 1;
        self.doc = Some(DocState {
            key_bindings_applied: None,
            id,
            path: loaded.path,
            untitled,
            viewer,
            lossy: loaded.lossy,
            deleted: false,
            disk: (!untitled).then_some(loaded.version),
            source_ui: SourceEditor::new(),
            saved_rev: 0,
            saved_fp,
            fp_cache: std::cell::Cell::new(None),
            partial,
        });
        if recovered {
            let d = self.doc.as_mut().unwrap();
            d.path = std::env::temp_dir().join("Recovered.md");
            d.saved_fp = None;
            d.viewer.ed.session.clear_saved_state();
        }
        self.bring_back_block_views();
        self.bring_back_folds();
        self.nav_installed(untitled);
    }

    // ------------------------------------------------------------------ external changes

    /// Watcher event for the open file (spec 04 §11).
    fn request_reload(&mut self) {
        if self.is_loading() || self.saving.is_some() {
            self.reload_pending = true;
            return;
        }
        if let Some(path) = self.doc.as_ref().and_then(|d| d.file()).map(Path::to_path_buf) {
            self.start_load(path, LoadReason::Reload);
        }
    }

    fn external_change(&mut self, loaded: Loaded) {
        let Some(doc) = self.doc.as_mut() else { return };
        if doc.file() != Some(loaded.path.as_path()) {
            return;
        }
        // every version of the open file the UI reads is the watcher's new baseline, whatever
        // is decided below (the same text, a conflict, a reload later): a later change from it
        // must be reported, a return to an older version included
        if let Some(w) = &self.watcher {
            w.acknowledge(&doc.path, Some(loaded.version));
        }
        if doc.disk.is_some_and(|d| d.same_content(&loaded.version)) {
            self.same_content_on_disk();
            return;
        }
        if self.saving.is_some() {
            self.reload_pending = true; // decide after our save finished
            return;
        }
        if self.is_dirty() {
            if let Some(Banner::SaveConflict { found, target: None }) = &mut self.banner {
                // keep the save-conflict choices; "Overwrite" now targets the newest version
                *found = Some(loaded.version);
            } else {
                self.banner = Some(Banner::Conflict(Box::new(loaded)));
            }
            return;
        }
        self.accept_reload(loaded);
    }

    /// A reload check found `version` on disk with the content the document already has
    /// ([`Outcome::Unchanged`]): nothing was parsed.
    fn disk_unchanged(&mut self, path: &Path, version: DiskVersion) {
        let Some(doc) = self.doc.as_mut() else { return };
        if doc.file() != Some(path) {
            return;
        }
        // as for a full load: what the UI read is the watcher's new baseline
        if let Some(w) = &self.watcher {
            w.acknowledge(&doc.path, Some(version));
        }
        if doc.disk.is_some_and(|d| d.same_content(&version)) {
            self.same_content_on_disk();
        } else {
            // the document's disk version changed while the check ran (a save finished): the
            // check compared with an older version, so decide with a full load
            self.request_reload();
        }
    }

    /// The open file holds the document's disk version: our own save, a touch without a
    /// content change, or the file is back after a deletion with the same content.
    fn same_content_on_disk(&mut self) {
        let Some(doc) = self.doc.as_mut() else { return };
        if std::mem::take(&mut doc.deleted) && matches!(&self.banner, Some(Banner::Info(m)) if m == DELETED_NOTICE) {
            self.banner = None;
        }
    }

    /// Replaces the document's text with `loaded` (explicit decision, or a clean document).
    fn accept_reload(&mut self, loaded: Loaded) {
        let Some(doc) = self.doc.as_mut() else { return };
        if doc.file() != Some(loaded.path.as_path()) {
            return;
        }
        // one undoable "Reload from Disk" transaction (ADR 0006 §4.3); disk is now current.
        // In full Source mode the reload is not a source edit: the source session restarts
        // around it (spec 02 §12.1, external change while in source mode)
        let in_session = doc.viewer.ed.session.in_source_session();
        if in_session {
            doc.viewer.ed.session.end_source_session();
        }
        let fp = loaded_fp(&loaded);
        let _ = doc.viewer.install(loaded.doc, loaded.model, "Reload from Disk", false);
        doc.viewer.ed.session.mark_current_saved();
        if in_session {
            doc.viewer.ed.session.begin_source_session();
        }
        if let Some(h) = &self.highlighter {
            h.document_changed();
        }
        if let Some(d) = &self.diagram_renderer {
            d.document_changed();
        }
        doc.disk = Some(loaded.version);
        if let Some(w) = &self.watcher {
            w.acknowledge(&doc.path, Some(loaded.version));
        }
        doc.lossy = loaded.lossy;
        doc.deleted = false;
        doc.saved_rev = doc.viewer.ed.session.revision().counter;
        doc.saved_fp = Some(fp);
        if matches!(self.banner, Some(Banner::Conflict(_) | Banner::SaveConflict { .. })) {
            self.banner = None;
        }
    }

    fn poll_watcher(&mut self) {
        let mut events = Vec::new();
        if let Some(w) = &self.watcher {
            while let Some(e) = w.try_recv() {
                events.push(e);
            }
        }
        for e in events {
            match e {
                WatchEvent::FileChanged(p) => {
                    if self
                        .doc
                        .as_ref()
                        .and_then(|d| d.file())
                        .is_some_and(|f| same_file(f, &p))
                    {
                        self.request_reload();
                    }
                }
                WatchEvent::FileRemoved(p) => {
                    if let Some(doc) = &mut self.doc
                        && doc.file().is_some_and(|f| same_file(f, &p))
                    {
                        // C18: keep the content, mark it; saving recreates the file.
                        doc.deleted = true;
                        self.banner = Some(Banner::Info(DELETED_NOTICE.into()));
                        // later catch-ups know it is gone: a recreation is then reported
                        // even with the same content
                        if let Some(w) = &self.watcher {
                            w.acknowledge(&doc.path, None);
                        }
                    }
                }
                // a note written in place: its tags are read again (ADR 0027)
                WatchEvent::NoteChanged(p) => self.vault_changed(&p),
                WatchEvent::DirChanged(d) => {
                    self.vault_changed(&d);
                    if let (Some(t), Some(w)) = (self.tree.as_mut(), self.wake.as_ref()) {
                        t.invalidate(&d, w);
                    }
                }
                // live reload: re-import the affected theme, re-render (new fingerprint)
                // `.obsidian/app.json` edited (also in place): re-read the vault settings
                WatchEvent::VaultConfigChanged(root) => self.vault_changed(&root.join(".obsidian")),
                WatchEvent::ThemeChanged(p) => self.themes.file_changed(&p),
                // the folder watch (re)started: what changed before it has no events
                WatchEvent::FolderWatched(_) => {
                    self.vault_rescan();
                    if let (Some(t), Some(w)) = (self.tree.as_mut(), self.wake.as_ref()) {
                        t.invalidate_all(w);
                    }
                }
                WatchEvent::Error(e) => {
                    self.timing.log(&format!("watch-error {e}"));
                    if self.banner.is_none() {
                        self.banner = Some(Banner::Info(format!(
                            "Changes made by other programs may not be noticed: {e}"
                        )));
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------ saving

    fn start_save(&mut self, req: SaveRequest) {
        self.start_save_with(req, true);
    }

    /// `commit`: a comment being written in its card is saved into the document first
    /// (issue #87); refused, nothing is saved and the draft stays. Autosave does not commit
    /// (the user is still writing): it saves the document text as it is.
    fn start_save_with(&mut self, req: SaveRequest, commit: bool) {
        if commit && let Err(e) = self.commit_card_edit() {
            self.queued_save = None;
            self.banner = Some(Banner::Error(e));
            return;
        }
        // progressive open (issue #126): the session holds only the first part of the file;
        // the save runs once the whole document is in (status bar: "saving when done")
        let req = match self.defer_save(req) {
            Ok(()) => return,
            Err(req) => req,
        };
        if self.is_partial() {
            self.banner = Some(Banner::Error(
                "Only the first part of the file could be loaded; saving is disabled.".into(),
            ));
            return;
        }
        if self.saving.is_some() {
            // latest request wins, but a pending continuation is not forgotten
            let then = match (&req.then, self.queued_save.take()) {
                (Then::Nothing, Some(q)) => q.then,
                _ => req.then,
            };
            self.queued_save = Some(SaveRequest {
                expect: req.expect,
                target: req.target,
                then,
            });
            return;
        }
        let mut req = req;
        if self.doc.as_ref().is_some_and(|d| d.untitled) && req.target.is_none() {
            // an untitled document is saved through Save As (spec 04 §2); Cancel in the
            // dialog cancels the save and its continuation
            match self.pick_save_target() {
                Some((p, expect)) => {
                    req.target = Some(p);
                    req.expect = Some(expect);
                }
                None => return,
            }
        }
        let (Some(doc), Some(wake)) = (self.doc.as_mut(), self.wake.clone()) else {
            return;
        };
        doc.sync();
        if doc.lossy {
            self.banner = Some(Banner::Error("Saving is disabled for a lossily decoded file.".into()));
            return;
        }
        if !doc.dirty_text() && !doc.deleted && req.expect.is_none() && req.target.is_none() {
            // the file already holds exactly this text
            self.finish_then(req.then);
            return;
        }
        let expect = req.expect.unwrap_or(match (doc.disk, doc.deleted) {
            (Some(v), false) => Expect::Version(v),
            (Some(v), true) => Expect::VersionOrMissing(v),
            (None, _) => Expect::Missing,
        });
        // the text's content identity comes back from the save worker with the written version
        // (no whole-text hash on the UI thread; issue #29)
        let (text, rev, snap) = doc.snapshot();
        let path = req.target.clone().unwrap_or_else(|| doc.path.clone());
        let rx = spawn_save(text, path.clone(), expect, rev, self.hooks.clone(), wake);
        self.saving = Some(Saving {
            doc_id: doc.id,
            rx,
            then: req.then,
            snap,
            target: req.target,
            path,
        });
    }

    /// Saves a comment being edited in its card (issue #87) before the document is saved,
    /// closed or shown in another view mode, where the card is not drawn.
    fn commit_card_edit(&mut self) -> Result<(), String> {
        match self.doc.as_mut() {
            Some(d) => d.viewer.commit_card_edit(),
            None => Ok(()),
        }
    }

    /// [`Self::commit_card_edit`] for operations that stop when it is refused: the reason is
    /// shown in a banner; `false`: stop.
    fn card_edit_saved(&mut self) -> bool {
        match self.commit_card_edit() {
            Ok(()) => true,
            Err(e) => {
                self.banner = Some(Banner::Error(e));
                false
            }
        }
    }

    /// Autosave: the document's text as it is; a comment draft open in a card is not
    /// committed (it is in the crash-recovery backup instead).
    pub(super) fn autosave_now(&mut self) {
        self.start_save_with(
            SaveRequest {
                expect: None,
                target: None,
                then: Then::Nothing,
            },
            false,
        );
    }

    /// Saves the document (Cmd/Ctrl+S).
    pub fn save(&mut self) {
        self.start_save(SaveRequest {
            expect: None,
            target: None,
            then: Then::Nothing,
        });
    }

    fn poll_save(&mut self) {
        let Some(s) = &self.saving else { return };
        let saved = match s.rx.try_recv() {
            Ok(x) => x,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(_) => Saved {
                rev: 0,
                result: Err(SaveError::Io("the save worker stopped unexpectedly".into())),
                bytes: 0,
            },
        };
        let s = self.saving.take().expect("saving");
        let current = self.doc.as_ref().is_some_and(|d| d.id == s.doc_id);
        // the document's file changed while saving (renamed): the old path was written, the
        // document's file may not hold this text — keep it unsaved
        if current && saved.result.is_ok() && s.target.is_none() && self.doc.as_ref().is_some_and(|d| d.path != s.path)
        {
            self.queued_save = None;
            self.banner = Some(Banner::Error(format!(
                "The file was renamed while saving; the save went to {}. Save again.",
                s.path.display()
            )));
            if std::mem::take(&mut self.reload_pending) {
                self.request_reload();
            }
            return;
        }
        if current {
            let doc = self.doc.as_mut().expect("doc");
            match saved.result {
                Ok(out) => {
                    if let Some(target) = s.target.clone() {
                        // Save As: the document now lives in the new file
                        doc.path = target;
                        doc.untitled = false;
                        doc.lossy = false;
                    }
                    doc.disk = Some(out.version);
                    if let Some(w) = &self.watcher {
                        w.acknowledge(&doc.path, Some(out.version));
                    }
                    doc.deleted = false;
                    if saved.rev >= doc.saved_rev {
                        doc.saved_rev = saved.rev;
                        // the written bytes are exactly the saved text
                        doc.saved_fp = Some(out.version.text_identity());
                    }
                    if let Some(snap) = &s.snap {
                        doc.viewer.ed.session.mark_saved(snap);
                    } else {
                        // the snapshot could not be prepared: no history state is known to
                        // be on disk
                        doc.viewer.ed.session.clear_saved_state();
                    }
                    self.timing.log(&format!("saved bytes={}", saved.bytes));
                    self.banner = out.kept_backup.map(|b| {
                        Banner::Info(format!(
                            "Saved. Another program changed the file while saving; its version was kept in {}",
                            b.display()
                        ))
                    });
                    if let Some(target) = s.target {
                        // watched from now on, with what was just written as the baseline
                        let written = self.doc.as_ref().and_then(|d| d.disk);
                        self.document_moved(&target, written);
                    }
                    if !self.is_dirty() {
                        self.forget_backup();
                    }
                    // the folder index reads the saved note again (tags, backlinks), also when
                    // the watcher is off or slow
                    if let Some(p) = self.document_path().map(Path::to_path_buf) {
                        self.vault_changed(&p);
                    }
                    self.finish_then(s.then);
                }
                Err(SaveError::Conflict { found }) => {
                    // what the save found on disk is what the UI has now seen
                    if let Some(w) = &self.watcher {
                        w.acknowledge(&doc.path, found);
                    }
                    self.queued_save = None;
                    self.banner = Some(Banner::SaveConflict {
                        found,
                        target: s.target.clone(),
                    });
                }
                Err(SaveError::Io(e)) => {
                    // spec 04 §10: content stays in the editor, still unsaved; report it
                    self.queued_save = None;
                    self.banner = Some(Banner::Error(format!("Save failed: {e}")));
                }
            }
        }
        if let Some(q) = self.queued_save.take() {
            self.start_save(q);
        }
        if std::mem::take(&mut self.reload_pending) {
            self.request_reload();
        }
    }

    /// Goes on after a block draft was answered for.
    fn block_draft_next(&mut self, next: block_form::DraftNext) {
        match next {
            block_form::DraftNext::StopPackage => {
                self.block_package_action(crate::package_ui::PackageAction::Forget);
            }
            block_form::DraftNext::DeleteBlock(opener) => {
                self.delete_block_now(opener);
            }
            block_form::DraftNext::DeleteSection(index) => {
                self.delete_section_now(index);
            }
            block_form::DraftNext::EnterRead => {
                self.toggle_read_mode();
            }
            block_form::DraftNext::Then(Then::Close) => {
                if self.request_close() {
                    self.allow_close = true;
                    if let Some(c) = &self.ctx {
                        c.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
            block_form::DraftNext::Then(then) => self.finish_then(then),
        }
    }

    /// Runs a save continuation if its precondition holds: the saved revision covers the
    /// current text. Otherwise (the user kept typing) the question is asked again.
    fn finish_then(&mut self, then: Then) {
        if matches!(then, Then::Nothing) {
            return;
        }
        if let Some(d) = &mut self.doc {
            d.sync();
        }
        // (a draft may have changed while the save ran)
        if let Some(then) = self.ask_before_leaving(then) {
            self.perform(then);
        }
    }

    /// Performs an action without saving (Discard, or after a covering save). Discard does
    /// not modify the document: if the action fails (e.g. the other file cannot be opened),
    /// the edited document stays as it was.
    fn perform(&mut self, then: Then) {
        match then {
            Then::Nothing => {}
            Then::Open(path) => self.open_now(path, LoadReason::OpenDiscarding),
            Then::Install(loaded) => self.install(*loaded),
            Then::New => self.new_document_now(),
            Then::Tutorial => self.open_tutorial_now(),
            Then::Close => {
                self.forget_backup();
                self.allow_close = true;
                if let Some(c) = &self.ctx {
                    c.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    /// The window is about to close; returns `true` if it may (no unsaved edits). Otherwise
    /// the Save / Discard / Cancel question is shown.
    pub fn request_close(&mut self) -> bool {
        // the full-window view goes first, then the window's close goes on
        self.close_full_view();
        // (an open comment draft makes the document dirty: Save / Discard / Cancel is asked)
        if let Some(d) = &mut self.doc {
            d.sync();
        }
        if !self.allow_close && self.block_draft_changed() {
            self.set_ask(Ask::BlockDraft(block_form::DraftNext::Then(Then::Close)));
            return false;
        }
        if self.allow_close || !self.is_dirty() {
            self.forget_backup();
            return true;
        }
        if self.themes.file_settings().save_on_close && self.saving.is_none() {
            self.start_save(SaveRequest {
                expect: None,
                target: None,
                then: Then::Close,
            });
            return false;
        }
        self.set_ask(Ask::Unsaved(Then::Close));
        false
    }

    /// Toggles source-code mode, mapping the viewport middle and the caret in both directions
    /// (spec 02 §12.1). Full Source mode keeps its own undo history (ADR 0006 §4.3).
    pub fn toggle_source(&mut self) {
        // Read has no source pane (ADR 0024): it can only be left
        if self.read_mode_on() && !self.source_visible {
            return;
        }
        // the clean review previews are read-only only in the rendered view (issue #88):
        // cleared before the switch (opening the source pane materializes literal hints),
        // set again after it when the rendered view is shown
        if let Some(d) = self.doc.as_mut() {
            d.viewer.ed.session.set_read_only(None);
        }
        self.toggle_source_now();
        self.apply_review_read_only();
    }

    /// A mode switch ends an IME composition in the document view without an edit (ADR 0005
    /// §4.4).
    fn cancel_composition(&mut self) {
        if let Some(doc) = self.doc.as_mut() {
            doc.viewer.ed.session.ime_cancel();
        }
    }

    fn toggle_source_now(&mut self) {
        if !self.card_edit_saved() {
            return;
        }
        self.cancel_composition();
        if self.side_by_side {
            // ⌘/ from Side by Side → Source, full width (spec 04 §3.3)
            self.set_view_mode(ViewMode::Source);
            return;
        }
        if self.doc.is_none() {
            return;
        }
        if !self.source_visible {
            self.open_source_pane();
            let Some(doc) = self.doc.as_mut() else { return };
            let line = rendered_middle_line(&doc.viewer);
            doc.source_ui.center_line(line);
            doc.source_ui.request_focus();
            doc.viewer.ed.session.begin_source_session();
            self.source_visible = true;
        } else {
            self.source_visible = false;
            let Some(doc) = self.doc.as_mut() else { return };
            let vh = doc.source_ui.rect().map_or(600.0, |r| r.height());
            source_middle_to_rendered(&mut doc.viewer, vh);
            doc.viewer.ed.session.end_source_session();
            leave_source_pane(&mut doc.viewer);
        }
    }

    /// Creates the source pane (if missing) for the current text: literal hints expire on a
    /// mode switch (ADR 0006 §2.6).
    fn open_source_pane(&mut self) {
        let prefs = self.themes.source_prefs();
        let Some(doc) = self.doc.as_mut() else { return };
        let _ = doc.viewer.ed.edit(|s| s.expire_hints());
        if doc.viewer.ed.source.is_none() {
            let w = doc.source_ui.rect().map_or(600.0, |r| r.width());
            let ppp = self.ctx.as_ref().map_or(1.0, |c| c.pixels_per_point());
            doc.viewer.ed.open_source(crate::source::params(&prefs), w, ppp);
        }
    }

    /// ⌃⌘/ (spec 04 §3.3): Rendered or Source → Side by Side, remembering that mode; again →
    /// back to the remembered mode.
    pub fn toggle_side_by_side(&mut self) {
        // Read has no source pane (ADR 0024): it can only be left
        if self.read_mode_on() && !self.side_by_side {
            return;
        }
        // the clean review previews are read-only only in the rendered view (issue #88):
        // cleared before the switch (opening the source pane materializes literal hints),
        // set again after it when the rendered view is shown
        if let Some(d) = self.doc.as_mut() {
            d.viewer.ed.session.set_read_only(None);
        }
        self.toggle_side_by_side_now();
        self.apply_review_read_only();
    }

    fn toggle_side_by_side_now(&mut self) {
        if !self.card_edit_saved() {
            return;
        }
        if self.side_by_side {
            let back = if self.sbs_return_source {
                ViewMode::Source
            } else {
                ViewMode::Rendered
            };
            self.set_view_mode(back);
        } else {
            self.sbs_return_source = self.source_visible;
            self.enter_side_by_side();
        }
    }

    /// Sets the view mode directly (View menu radio items); Rendered and Source become the
    /// mode ⌃⌘/ returns to.
    pub fn set_view_mode(&mut self, m: ViewMode) {
        // Read has no source pane (ADR 0024)
        if self.read_mode_on() && m != ViewMode::Rendered {
            return;
        }
        // the clean review previews are read-only only in the rendered view (issue #88):
        // cleared before the switch (opening the source pane materializes literal hints),
        // set again after it when the rendered view is shown
        if let Some(d) = self.doc.as_mut() {
            d.viewer.ed.session.set_read_only(None);
        }
        self.set_view_mode_now(m);
        self.apply_review_read_only();
    }

    fn set_view_mode_now(&mut self, m: ViewMode) {
        if self.doc.is_none() {
            return;
        }
        if !self.card_edit_saved() {
            return;
        }
        self.cancel_composition();
        match m {
            ViewMode::SideBySide => {
                if !self.side_by_side {
                    // like ⌃⌘/: leaving Side by Side returns to the mode it was entered from
                    self.sbs_return_source = self.source_visible;
                    self.enter_side_by_side();
                }
            }
            ViewMode::Source | ViewMode::Rendered => {
                self.sbs_return_source = m == ViewMode::Source;
                if self.side_by_side {
                    // the panes already show the same place: keep the positions
                    self.side_by_side = false;
                    let Some(doc) = self.doc.as_mut() else { return };
                    if m == ViewMode::Source {
                        doc.viewer.ed.session.begin_source_session();
                        doc.source_ui.request_focus();
                        self.source_visible = true;
                    } else {
                        leave_source_pane(&mut doc.viewer);
                        self.source_visible = false;
                    }
                } else if (m == ViewMode::Source) != self.source_visible {
                    self.toggle_source();
                }
            }
        }
    }

    fn enter_side_by_side(&mut self) {
        let from_source = self.source_visible;
        self.open_source_pane();
        let Some(doc) = self.doc.as_mut() else { return };
        // Side by Side edits are transactions of the single live history
        doc.viewer.ed.session.end_source_session();
        // the source pane takes the keyboard focus (typing goes on where the caret is)
        doc.source_ui.request_focus();
        self.source_visible = false;
        self.side_by_side = true;
        // the pane the user was looking at leads; the other follows on the first frame
        self.sbs.sync_rendered = from_source;
        self.sbs.sync_source = !from_source;
    }

    fn open_dialog(&mut self) {
        let mut exts: Vec<&str> = MARKDOWN_EXTENSIONS.to_vec();
        exts.extend_from_slice(TEXT_EXTENSIONS);
        if let Some(p) = rfd::FileDialog::new()
            .add_filter("Markdown", MARKDOWN_EXTENSIONS)
            .add_filter("Plain text", TEXT_EXTENSIONS)
            .add_filter("All supported", &exts)
            .pick_file()
        {
            self.open(p);
        }
    }

    fn open_folder_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new().pick_folder() {
            self.open(p);
        }
    }

    fn wants_dark(&self, ctx: &Context) -> bool {
        appearance_dark(ctx, self.themes.appearance())
    }

    fn resolve_theme(&mut self, ctx: &Context) {
        let dark = self.wants_dark(ctx);
        self.themes.update(dark);
        if self.theme_gen != self.themes.generation() {
            self.theme_gen = self.themes.generation();
            self.theme = self.themes.theme().clone();
            if let Some(d) = &self.diagram_renderer {
                d.set_font_size(self.theme.font_size);
            }
        }
        let ppp = ctx.pixels_per_point();
        let key = (self.theme.fingerprint(), crate::text_look::is_high_density(ppp));
        if self.visuals_fp != Some(key) {
            // the text options apply at the next pass (which rebuilds the glyph atlas)
            if self.visuals_fp.is_some_and(|(_, density)| density != key.1) {
                ctx.request_repaint();
            }
            self.visuals_fp = Some(key);
            ctx.set_visuals(visuals_for(&self.theme, self.text_tuning, ppp));
            crate::dialog::Look::from_theme(&self.theme).store(ctx);
        }
    }

    fn poll_themes(&mut self, ctx: &Context) {
        for e in self.themes.poll() {
            self.theme_event(ctx, e);
        }
        // a debounced settings write is due later: wake up for it
        if let Some(t) = self.themes.save_deadline() {
            ctx.request_repaint_after(t.saturating_duration_since(std::time::Instant::now()));
        }
    }

    fn theme_event(&mut self, ctx: &Context, e: ThemeEvent) {
        match e {
            ThemeEvent::Fonts(f) => {
                self.install_fonts(ctx, crate::fonts::definitions_with(&f.defaults, &f.set), &f.parley);
                self.fonts_pending = true;
                ctx.request_repaint();
            }
            ThemeEvent::Installed(done) => {
                self.installed = Some(done);
                self.theme_report = true;
            }
            ThemeEvent::InstallCollision { src, existing } => {
                self.set_ask(Ask::ReplaceTheme { src, existing });
            }
            ThemeEvent::Error(e) => self.banner = Some(Banner::Error(e)),
        }
    }

    /// Hands font definitions to egui (window chrome) and, with the theme's fonts, to the
    /// document text's parley shaper.
    fn install_fonts(
        &mut self,
        ctx: &Context,
        defs: egui::FontDefinitions,
        plan: &markise_layout::text::ParleyFontPlan,
    ) {
        let mono = self.themes.monocolor_emoji();
        self.parley.set_fonts(&defs, plan, mono);
        ctx.set_fonts(defs);
    }

    fn import_theme_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new()
            .set_title("Import Theme")
            .add_filter("CSS theme", &["css"])
            .pick_file()
        {
            self.themes.install(p);
        }
    }

    fn open_theme_folder(&mut self) {
        match self.themes.user_dir().map(Path::to_path_buf) {
            Some(d) => {
                if let Err(e) = crate::themes::open_folder(&d) {
                    self.banner = Some(Banner::Error(format!("Cannot open {}: {e}", d.display())));
                }
            }
            None => self.banner = Some(Banner::Info("No user theme folder in this session.".into())),
        }
    }

    fn update_title(&mut self, ctx: &Context) {
        let title = match &self.doc {
            Some(d) => {
                let name = d.display_name();
                format!("{name}{} — Markise", if self.is_dirty() { " •" } else { "" })
            }
            None => "Markise".to_string(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    /// Follows a link as a click on it in the document does (tests).
    pub fn follow_link(&mut self, target: &str) {
        if let Some(c) = self.ctx.clone() {
            self.open_link(&c, target);
        }
    }

    fn open_link(&mut self, ctx: &Context, target: &str) {
        // a tag in the document: the notes with it (spec 06 V10.4)
        if let Some(name) = target.strip_prefix(markise_layout::TAG_LINK_PREFIX) {
            self.show_tag(name);
            return;
        }
        if self.follow_vault_link(target) {
            return;
        }
        let base = self.doc.as_ref().and_then(|d| d.path.parent().map(Path::to_path_buf));
        match classify_link(target, base.as_deref()) {
            LinkAction::Open(u) => ctx.open_url(egui::OpenUrl::new_tab(u)),
            LinkAction::Confirm(u) => self.set_ask(Ask::Link(u)),
            LinkAction::Anchor(a) => {
                if let Some(d) = &mut self.doc {
                    d.viewer.scroll_to_anchor(&a);
                }
            }
            LinkAction::LocalDoc(p) if p.is_file() => self.open(p),
            LinkAction::LocalDoc(p) | LinkAction::LocalOther(p) => {
                self.banner = Some(Banner::Info(format!("Not opened: {}", p.display())));
            }
        }
    }

    /// Runs one frame in the root `Ui` of a pass (`Context::run_ui`, `eframe::App::ui`).
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        if ctx.input(|i| i.viewport().visible() == Some(false)) {
            // minimized or occluded (issue #132): nothing would be shown, and presenting can
            // block (macOS withholds drawables). eframe runs no pass for a hidden window;
            // should one run anyway, it does no work and asks for no repaint. Background
            // results wait in their channels; un-occluding repaints and picks them up.
            return;
        }
        if self.ctx.is_none() {
            // chrome text (status bar, sidebar, toolbar, dialogs) is not selectable: no I-beam
            // over it (issue #36); text that is worth copying opts back in locally
            ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
            // egui's own ⌘+ / ⌘- / ⌘0 zoom would scale the whole UI on top of our heading
            // level and paragraph commands bound to ⌘= / ⌘- / ⌘0 (issue #39)
            ctx.options_mut(|o| o.zoom_with_keyboard = false);
            let c = ctx.clone();
            self.wake = Some(Arc::new(move || c.request_repaint()));
            self.ctx = Some(ctx.clone());
            if let Some(w) = self.wake.clone() {
                self.highlighter = Some(Arc::new(crate::highlight::CodeHighlighter::new(w.clone())));
                self.diagram_renderer = Some(Arc::new(crate::diagram::DiagramRenderer::new(w, self.theme.font_size)));
                let h = self.view_highlights();
                let dg = self.view_diagrams();
                if let Some(d) = self.doc.as_mut() {
                    d.viewer.ed.view.set_highlights(h);
                    d.viewer.ed.view.set_diagrams(dg);
                }
            }
            if let Some(w) = self.wake.clone() {
                if self.watch {
                    self.watcher = FileWatcher::with_hooks(w.clone(), self.hooks.clone()).ok();
                }
                self.themes.start(w);
            }
            // first frame: wait briefly for the settings and the selected theme (no flash of
            // the default theme)
            let c = ctx.clone();
            for e in self
                .themes
                .wait_ready(&|a| appearance_dark(&c, a), self.first_theme_wait)
            {
                self.theme_event(ctx, e);
            }
        }
        // whole-window zoom (issue #43): egui's zoom factor scales every point. It takes effect
        // at the next pass, so it is applied before anything is laid out: on the first frame
        // (the settings were just read) that pass only installs the fonts; a later change
        // discards the pass already laid out at the old scale
        let z = self.themes.zoom();
        if (ctx.zoom_factor() - z).abs() > 1e-4 {
            ctx.set_zoom_factor(z);
            if self.frames > 0 {
                ctx.request_discard("zoom changed");
            }
        }
        // (the user theme folder is created, canonicalized and watched by the theme worker)
        if !crate::fonts::installed(ctx) {
            // faces were loaded by the theme worker (no font file access on the UI thread);
            // until they arrive egui's bundled fonts are used
            let fonts = self.themes.last_fonts.clone().unwrap_or_default();
            let defs = crate::fonts::definitions_with(&fonts.defaults, &fonts.set);
            self.install_fonts(ctx, defs, &fonts.parley);
            self.font_gen += 1;
            ctx.request_repaint();
            return; // fonts apply at the next pass
        }
        if std::mem::take(&mut self.fonts_pending) {
            // the definitions set last pass are active from this pass on
            self.font_gen += 1;
        }
        self.frames += 1;
        self.timing.frames += 1;
        if ctx.input(|i| i.viewport().close_requested()) && !self.request_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        for p in std::mem::take(&mut self.pending_open) {
            self.open(p);
        }
        self.poll_loading();
        self.poll_progressive();
        self.poll_save();
        self.poll_watcher();
        self.poll_themes(ctx);
        self.workflow_poll(ctx);
        self.session_poll();
        self.first_launch_tutorial();
        self.launch_update_check();
        self.poll_update_check();
        self.poll_block_package();
        if self.export.poll() && self.export.is_asking_large() {
            self.opened_export_question();
        }
        if self.images.poll(ctx) {
            let changed = self.images.take_changed();
            if let Some(d) = &mut self.doc {
                d.viewer.ed.view.images_changed_for(&changed);
            }
        }
        self.images.ensure_math(ctx);
        if self.images.poll_math()
            && let Some(d) = &mut self.doc
        {
            d.viewer.ed.view.math_changed();
        }
        if let (Some(t), Some(w)) = (&mut self.tree, &self.wake) {
            t.poll(w);
        }
        self.vault_poll();
        self.attach_poll();
        self.resolve_theme(ctx);
        // the settings file (read in the background) may switch diagrams
        if self.themes.diagrams() != self.diagrams {
            self.apply_diagrams(self.themes.diagrams());
        }
        self.apply_key_bindings();
        let speller = self.speller_for_frame();
        if let Some(d) = self.doc.as_mut() {
            d.viewer.set_speller(speller);
            let mut p = self.themes.editing().to_prefs();
            p.rule_stars = d.viewer.ed.view.sections_on();
            if *d.viewer.ed.session.prefs() != p {
                d.viewer.ed.session.set_prefs(p);
            }
        }

        // ---- shortcuts (consumed before widgets see them). The application commands' own
        // chords first (Open Folder ⇧⌘O before ⌘O, Side by Side ⌃⌘/ before ⌘/): they carry more
        // modifiers than the registry host commands below.
        // while a question is open nothing else runs: no application command (shortcut or
        // menu: see `menu_action_by`), and no widget has the keyboard focus, so typing does
        // not reach the document; the focus comes back after the answer
        // the cheat sheet is modal for the keyboard: nothing underneath acts on its keys
        if !self.is_asking() {
            self.cheat_sheet.take_keys(ctx);
        }
        self.full_view_check();
        if self.is_asking() || self.full_view.is_some() {
            if let Some(id) = ctx.memory(|m| m.focused()) {
                self.focus_before_question.get_or_insert((id, 0));
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
        } else {
            // give the focus back; the frame after an answer the dialog's layer may still
            // block interaction (the widget drops the focus again), so retry until it sticks,
            // something else takes the focus, or a few frames passed
            if let Some((id, tries)) = self.focus_before_question.take() {
                match ctx.memory(|m| m.focused()) {
                    Some(f) if f == id && tries > 0 => {} // it stuck
                    Some(f) if f != id => {}              // the user focused something else
                    _ if tries >= 10 => {}
                    _ => {
                        ctx.memory_mut(|m| m.request_focus(id));
                        self.focus_before_question = Some((id, tries + 1));
                        ctx.request_repaint();
                    }
                }
            }
        }
        if !self.is_asking() {
            self.app_shortcuts(ctx);
            // host commands (Save, Open…, Source Code Mode, Toggle Sidebar) go through the
            // effective keymap, so `keyBinding` overrides rebind, unbind or take over their
            // chords (performed through the menu dispatch, exactly like choosing the menu item)
            for id in self.take_host_shortcuts(ctx) {
                self.menu_command(ctx, id, crate::menu::Trigger::Shortcut);
            }
        }
        self.full_view_keys(ctx);
        self.focus_before_widgets(ctx);

        self.find_update(ctx);
        self.drag_holds_the_keyboard(ctx);
        self.menus_ui(ui);
        self.give_field_keys(ctx);
        self.find_ui(ui);
        if self.chrome_shown() {
            self.status_bar(ui);
        }
        if let Some(r) = self.files.rename.as_mut() {
            r.drawn = false;
        }
        if self.sidebar_visible && self.chrome_shown() {
            self.sidebar(ui);
        } else if self.files.rename.is_some() {
            self.tree_action(ctx, TreeAction::EndRename(EditEnd::CommitOrCancel));
        }
        self.block_form_panel(ui);
        self.rename_blur(ctx);
        self.complete_pre_input(ctx);
        self.attach_pre_input(ctx);
        self.image_edit_frame(ctx);
        self.quick_window(ctx);
        self.palette_window(ctx);
        self.block_library_window(ctx);
        self.shortcuts_window(ctx);
        self.central(ui);
        self.complete_update();
        self.complete_ui(ctx);
        self.theme_report_window(ctx);
        self.font_window(ctx);
        if let Some(id) = self.pending_command.take() {
            self.menu_command(ctx, id, crate::menu::Trigger::Shortcut);
        }
        self.insert_table_window(ctx);
        self.section_form_window(ctx);
        self.full_view_window(ctx);
        self.preferences_window(ctx);
        self.recovery_window(ctx);
        self.about.show(ctx, self.commit.as_deref());
        self.update_card(ctx);
        self.package_card(ctx);
        self.dialogs(ctx);
        self.focus_after_widgets(ctx);
        self.update_title(ctx);
        self.sync_native_menu();
        self.after_frame(ctx);
    }

    /// Opens a question (replacing one still open: it gets a new number, so an answer given
    /// to the old one is not applied to this one).
    fn set_ask(&mut self, a: Ask) {
        self.ask = Some(a);
        self.question_id += 1;
    }

    /// The export overwrite question was opened.
    pub(crate) fn opened_export_question(&mut self) {
        self.question_id += 1;
    }

    /// The open yes/no question, if any: the pending [`Ask`], else the export overwrite.
    pub fn question(&self) -> Option<crate::confirm::Question> {
        use crate::confirm::Question;
        let file_name = |p: &Path| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string())
        };
        let q = match self.ask.as_ref() {
            Some(Ask::Unsaved(_)) => {
                Question::unsaved(&self.doc.as_ref().map(DocState::display_name).unwrap_or_default())
            }
            Some(Ask::BlockDraft(_)) => Question::block_draft(self.block_form().map_or("", |f| f.title())),
            Some(Ask::Link(url)) => Question::open_link(url),
            Some(Ask::ReplaceTheme { src, existing }) => {
                let files: Vec<String> = existing.iter().map(|p| file_name(p)).collect();
                Question::replace_theme(&file_name(src), &files)
            }
            Some(Ask::Trash(p)) => Question::trash(&file_name(p), p.is_dir()),
            Some(Ask::CreateNote { rel, .. }) => {
                let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
                Question::create_note(name, dir)
            }
            Some(Ask::CleanCopy { suggestions, .. }) => Question::clean_copy(*suggestions),
            Some(Ask::ResetPrefs(s)) => Question::reset_settings(s.label()),
            None => match self.export.pending_large() {
                Some((_, est)) => Question::large_export(&est.human(), est.tocs),
                None => {
                    let req = self.export.pending_overwrite()?;
                    Question::export_overwrite(&req.output)
                }
            },
        };
        Some(q.with_id(self.question_id))
    }

    /// Shows the open question through [`AppOptions::confirm`] and applies the answer.
    fn dialogs(&mut self, ctx: &Context) {
        let Some(q) = self.question() else { return };
        let confirm = self.confirm.clone();
        match confirm.ask(ctx, &q) {
            Some(c) => self.answer(q.id, c),
            None if !confirm.draws_in_app(&q) => crate::dialog::waiting(ctx, &q),
            None => {}
        }
    }

    /// Applies the answer to the open question (the same one [`Self::question`] describes).
    pub fn answer_question(&mut self, c: crate::confirm::Choice) {
        self.answer(self.question_id, c);
    }

    /// Applies the answer given to question number `id`; ignored if that question is not the
    /// open one any more.
    fn answer(&mut self, id: u64, c: crate::confirm::Choice) {
        use crate::confirm::Choice;
        if id != self.question_id || self.question().is_none() {
            return;
        }
        self.question_id += 1;
        match (c, self.ask.take()) {
            (Choice::Replace, Some(Ask::ReplaceTheme { src, .. })) => self.themes.install_replacing(src),
            (Choice::Open, Some(Ask::Link(url))) => {
                if let Some(c) = &self.ctx {
                    c.open_url(egui::OpenUrl::new_tab(url));
                }
            }
            (Choice::DontSave, Some(Ask::Unsaved(then))) => self.perform(then),
            (Choice::Save, Some(Ask::Unsaved(then))) => self.start_save(SaveRequest {
                expect: None,
                target: None,
                then,
            }),
            (Choice::Save, Some(Ask::BlockDraft(next))) => {
                self.block_form_write();
                // a refusal stays in the panel with its reason, and the action waits for another try
                if self.block_form().is_none() {
                    self.block_draft_next(next);
                }
            }
            (Choice::DontSave, Some(Ask::BlockDraft(next))) => {
                self.block_form_discard();
                self.block_draft_next(next);
            }
            (Choice::MoveToTrash, Some(Ask::Trash(p))) => self.move_to_trash(&p),
            (Choice::Create, Some(Ask::CreateNote { rel })) => self.create_note(rel),
            (Choice::AcceptAll | Choice::RejectAll, Some(Ask::CleanCopy { doc, counter, .. })) => {
                // only of the state it was asked for (issue #126 review: never of another
                // document, e.g. the first part of a file opened meanwhile)
                if self
                    .doc
                    .as_ref()
                    .is_some_and(|d| d.id == doc && d.viewer.ed.session.revision().counter == counter)
                {
                    self.write_clean_copy(c == Choice::RejectAll);
                }
            }
            (Choice::Reset, Some(Ask::ResetPrefs(s))) => self.reset_preferences(s),
            (_, Some(_)) => {} // Cancel (or a choice the question does not offer)
            (c, None) if self.export.is_asking_large() => {
                if let Some(r) = self.export.answer_large(c == Choice::ExportAnyway) {
                    self.start_export(r);
                }
            }
            (c, None) => {
                if let Some(r) = self.export.answer_overwrite(c == Choice::Overwrite) {
                    self.start_export(r);
                }
            }
        }
    }

    /// Consumes this frame's key presses bound to host commands in the effective keymap (the
    /// document's, else the app's) and returns those command ids.
    fn take_host_shortcuts(&mut self, ctx: &Context) -> Vec<&'static str> {
        let platform = markise_engine::editor::keymap::Platform::current();
        let km = match &self.doc {
            Some(d) => d.viewer.keymap(),
            None => &self.host_keymap,
        };
        let registry = markise_engine::editor::command::Registry::new();
        let mut out = Vec::new();
        ctx.input_mut(|i| {
            i.events.retain(|e| {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = e
                else {
                    return true;
                };
                let Some(chord) = crate::viewer::chord_of(*key, *modifiers, platform) else {
                    return true;
                };
                let Some(&id) = km.lookup(&chord).first() else {
                    return true;
                };
                let host = registry
                    .get(id)
                    .is_some_and(|c| matches!(c.run, markise_engine::editor::command::Run::Host));
                if host {
                    out.push(id);
                }
                !host
            });
        });
        out
    }

    /// The keymap in effect (the document's, else the app's): shortcuts and menu chords.
    pub(crate) fn effective_keymap(&self) -> &markise_engine::editor::keymap::Keymap {
        match &self.doc {
            Some(d) => d.viewer.keymap(),
            None => &self.host_keymap,
        }
    }

    /// Test hook: `keyBinding` overrides used instead of the settings file's.
    pub fn set_key_bindings_override(&mut self, b: Option<Vec<(String, String)>>) {
        self.key_bindings_override = b;
    }

    /// Applies the settings file's `keyBinding` overrides to the app's and the open document's
    /// keymaps when they (or the document) changed; problems go to the log.
    fn apply_key_bindings(&mut self) {
        let cur = self
            .key_bindings_override
            .clone()
            .unwrap_or_else(|| self.themes.key_bindings());
        if self.host_bindings_applied.as_ref() != Some(&cur) {
            let platform = markise_engine::editor::keymap::Platform::current();
            let reg = markise_engine::editor::command::Registry::for_format(&markise_md::MarkdownFormat::default());
            let mut km = markise_engine::editor::keymap::Keymap::new(&reg, platform);
            let _ = km.apply_overrides(&reg, &cur, platform);
            self.host_keymap = km;
            self.host_bindings_applied = Some(cur.clone());
        }
        let Some(d) = self.doc.as_mut() else { return };
        if d.key_bindings_applied.as_ref() == Some(&cur) {
            return;
        }
        for p in d.viewer.set_key_bindings(&cur) {
            eprintln!("markise: {p}");
        }
        d.key_bindings_applied = Some(cur);
    }

    /// Runs registry command `id` on the document (menus; tests), in the pane that has the
    /// keyboard focus: the source editor (full Source mode, or its pane of Side by Side) runs
    /// its own commands — format and block commands are not available there yet (M2d slice 2)
    /// —, otherwise the rendered view runs it on the session; both panes follow every change.
    pub fn run_command(&mut self, ctx: &Context, id: &str) -> bool {
        let source = self.source_focused();
        let Some(d) = self.doc.as_mut() else { return false };
        if source {
            if !markise_engine::editor::source::source_command_available(id) {
                return false;
            }
            let vh = d.source_ui.rect().map_or(600.0, |r| r.height());
            let sh = &mut self.parley.shaper;
            let ok = d
                .viewer
                .ed
                .source_execute(id, &markise_doc::Params::new(), sh, vh)
                .is_ok();
            if ok {
                d.viewer.ed.source_scroll_to_caret(vh, sh);
            }
            return ok;
        }
        d.viewer
            .run(ctx, &mut self.parley, id, &markise_doc::Params::new())
            .is_ok()
    }

    /// "Font & size": user overrides of body font, base size, line height and content width
    /// on top of the selected style; applied live and persisted.
    fn font_window(&mut self, ctx: &Context) {
        if !self.font_window {
            return;
        }
        let mut o = self.themes.overrides().clone();
        let before = o.clone();
        // the style's own values (shown while not overridden)
        let defaults = self.font_defaults();
        let open = crate::dialog::window(
            ctx,
            "markise-font-window",
            "Font & size",
            crate::dialog::Width::Medium,
            |ui, look| {
                crate::prefs::font_controls(ui, &mut o, &defaults);
                crate::dialog::footer(ui, |ui| {
                    let done = crate::dialog::primary(ui, look, "Done").clicked();
                    if ui
                        .add_enabled_ui(!o.is_empty(), |ui| {
                            crate::dialog::secondary(ui, look, "Use the Style’s Values")
                        })
                        .inner
                        .clicked()
                    {
                        o = Overrides::default();
                    }
                    done
                })
            },
        );
        if o != before {
            self.themes.set_overrides(o);
        }
        if !open {
            self.font_window = false;
        }
    }

    /// The import report of the active (or just imported) theme: coverage, unsupported
    /// features, fonts.
    fn theme_report_window(&mut self, ctx: &Context) {
        if !self.theme_report {
            return;
        }
        let installed = self.installed.as_ref();
        let current = self.themes.current_import().cloned();
        let fonts = self.themes.last_fonts.clone();
        let import_error = self.themes.import_error().map(str::to_string);
        let theme_name = self.theme.name.clone();
        let theme = &self.theme;
        let skipped_content = markise_layout::block::undrawable_generated(theme, &mut self.parley.shaper);
        let open = crate::dialog::window(
            ctx,
            "markise-theme-report",
            "Theme report",
            crate::dialog::Width::Medium,
            |ui, look| {
                egui::ScrollArea::vertical()
                    .max_height(380.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.style_mut().interaction.selectable_labels = true;
                        if let Some(done) = installed {
                            ui.label(
                                RichText::new(format!(
                                    "Imported “{}”",
                                    done.css.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
                                ))
                                .strong(),
                            );
                            ui.label(format!(
                                "{} file{} copied to the theme folder{}.",
                                done.copied,
                                if done.copied == 1 { "" } else { "s" },
                                if done.replaced {
                                    " (replaced the previous version)"
                                } else {
                                    ""
                                }
                            ));
                            for (p, why) in done.skipped.iter().take(8) {
                                ui.weak(format!(
                                    "not copied: {} — {why}",
                                    p.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
                                ));
                            }
                            ui.separator();
                            report_ui(ui, &done.import);
                        } else if let Some(r) = &current {
                            ui.label(RichText::new(&theme_name).strong());
                            report_ui(ui, r);
                        } else if let Some(e) = import_error {
                            ui.colored_label(egui::Color32::from_rgb(0xc0, 0x39, 0x2b), e);
                        } else {
                            ui.label(format!("{theme_name}: a native Markise theme (no CSS import)."));
                        }
                        if !skipped_content.is_empty() {
                            ui.separator();
                            ui.label(RichText::new("Generated content not drawn").strong());
                            ui.weak("no glyph in the theme's fonts (or an emoji, which egui cannot draw in color):");
                            for (at, text) in &skipped_content {
                                ui.label(format!("{at}: “{text}”"));
                            }
                        }
                        if let Some(f) = fonts {
                            ui.separator();
                            ui.label(RichText::new("Fonts").strong());
                            for (role, used) in &f.chosen {
                                ui.label(format!(
                                    "{role}: {}",
                                    if used.is_empty() {
                                        "default".to_string()
                                    } else {
                                        used.join(", ")
                                    }
                                ));
                            }
                            if !f.missing.is_empty() {
                                ui.weak(format!("not installed: {}", f.missing.join(", ")));
                            }
                        }
                    });
                crate::dialog::footer(ui, |ui| crate::dialog::primary(ui, look, "Close").clicked())
            },
        );
        if !open {
            self.theme_report = false;
            self.installed = None;
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("markise-status").show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(l) = &self.load {
                    ui.spinner();
                    ui.label(format!(
                        "Loading {}…",
                        l.path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
                    ));
                } else if let Some(p) = self.progressive_waiting.as_ref().or(self.progressive.as_ref()) {
                    // progressive open (issue #126): only here, never above the document
                    ui.spinner();
                    let name = p.path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
                    ui.label(match (p.shown.is_some(), p.save.is_some()) {
                        (false, _) => format!("Loading {name}…"),
                        (true, false) => "Loading the rest of the file…".to_string(),
                        (true, true) => "Loading the rest of the file… (saving when done)".to_string(),
                    });
                }
                if self.saving.is_some() {
                    ui.label("Saving…");
                }
                self.export.status(ui);
                let z = self.themes.zoom();
                let noted = self.zoom_note_until.is_some_and(|t| t > Instant::now());
                if (z - 1.0).abs() > 1e-4 || noted {
                    ui.weak(format!("Zoom {:.0} %", z * 100.0));
                    if let Some(t) = self.zoom_note_until.filter(|_| noted) {
                        ui.ctx()
                            .request_repaint_after(t.saturating_duration_since(Instant::now()));
                    }
                }
                if let Some(d) = &self.doc {
                    let m = d.viewer.model();
                    ui.weak(format!(
                        "{} · {} KB · {} blocks",
                        match self.view_mode() {
                            ViewMode::Source => "Source",
                            ViewMode::SideBySide => "Side by Side",
                            ViewMode::Rendered => "Preview",
                        },
                        d.viewer.ed.session.text().len() / 1024,
                        m.items.len()
                    ));
                }
                self.word_count_label(ui);
                self.comment_view_switch(ui);
                self.package_status_item(ui);
                self.practice_status_item(ui);
                self.read_mode_status_item(ui);
                self.section_status_item(ui);
            });
        });
    }

    /// The status bar's current section, with where the dialect came from on hover (ADR 0026).
    fn section_status_item(&mut self, ui: &mut egui::Ui) {
        let Some(d) = self.doc.as_mut() else { return };
        let partial = d.partial;
        if let Some((name, about)) = d.viewer.section_status(partial) {
            ui.weak(name).on_hover_text(about);
        }
    }

    /// The status bar's review-view switch (issue #88): the current view, a click picks
    /// another. Shown while a document is open and CriticMarkup is on.
    fn comment_view_switch(&mut self, ui: &mut egui::Ui) {
        use markise_engine::settings::CommentView;
        if self.doc.is_none() || !self.critic_markup() {
            return;
        }
        let cur = self.comment_view();
        let label = match cur {
            CommentView::Final | CommentView::Original => format!("{} · read-only", cur.label()),
            _ => cur.label().to_string(),
        };
        let mut picked = None;
        let r = ui.menu_button(egui::RichText::new(label).weak(), |ui| {
            for v in CommentView::ALL {
                if ui.radio(v == cur, v.label()).clicked() {
                    picked = Some(v);
                    ui.close();
                }
            }
        });
        r.response
            .on_hover_text("How comments and suggestions are shown (View → Comments)");
        if let Some(v) = picked {
            self.set_comment_view(v);
        }
    }

    /// The status bar's word count (issue #53): click cycles words / characters / characters
    /// without spaces.
    fn word_count_label(&mut self, ui: &mut egui::Ui) {
        let show = self.themes.show_word_count();
        let Some(d) = self.doc.as_mut().filter(|_| show) else {
            self.word_count = None;
            return;
        };
        if d.partial {
            // progressive open (issue #126): counted once the whole document is in (the rest
            // loading is shown instead)
            return;
        }
        if self.word_count.as_ref().is_none_or(|(id, _)| *id != d.id) {
            self.word_count = Some((d.id, Default::default()));
        }
        let Some((_, wc)) = self.word_count.as_mut() else {
            return;
        };
        if self.side_by_side {
            let ctx = ui.ctx();
            if d.source_ui.has_focus(ctx) {
                self.word_count_source_pane = true;
            } else if d.viewer.surface_id().is_some_and(|id| ctx.memory(|m| m.has_focus(id))) {
                self.word_count_source_pane = false;
            }
        }
        let source_pane = self.source_visible || (self.side_by_side && self.word_count_source_pane);
        let ed = &mut d.viewer.ed;
        let sel = match ed.source.as_ref() {
            Some(p) if source_pane => p.sel.primary().range(),
            _ => ed.session.selection().primary().range(),
        };
        let was_settled = wc.settled();
        let shown = wc.update(ui.ctx(), &mut ed.session, sel);
        let mode = self.themes.count_mode();
        if !was_settled && wc.settled() {
            // MARKISE_TIMING: when a count arrives (issue #132 measurements)
            self.timing.log(&format!(
                "word count settled: {}",
                crate::word_count::label(&shown, mode)
            ));
        }
        let r = ui
            .add(
                egui::Label::new(egui::RichText::new(crate::word_count::label(&shown, mode)).weak())
                    .sense(egui::Sense::click()),
            )
            .on_hover_text(crate::word_count::tooltip(&shown));
        if r.clicked() {
            self.themes.set_count_mode(mode.next());
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let t = self.theme.clone();
        egui::Panel::left("markise-sidebar")
            .resizable(true)
            .default_size(272.0)
            .frame(egui::Frame::new().fill(color(t.chrome.sidebar_bg)))
            .show(ui, |ui| {
                let look = crate::sidebar::SideLook::new(&t);
                // the activity bar at the left edge, the chosen view beside it
                let full = ui.available_rect_before_wrap();
                let bar =
                    egui::Rect::from_min_size(full.min, egui::vec2(crate::sidebar::ACTIVITY_BAR_W, full.height()));
                crate::sidebar::activity_bar(ui, bar, &mut self.tab, &look);
                let content = egui::Rect::from_min_max(
                    egui::pos2(bar.right() + 8.0, full.top() + 8.0),
                    egui::pos2((full.right() - 8.0).max(bar.right() + 8.0), full.bottom() - 8.0),
                );
                ui.advance_cursor_after_rect(full);
                let ui = &mut ui.new_child(egui::UiBuilder::new().id_salt("markise-sidebar-view").max_rect(content));
                match self.tab {
                    Tab::Files => {
                        let current = self.document_path().map(Path::to_path_buf);
                        let mut actions = Vec::new();
                        if self.themes.show_recent() {
                            let (open, hide) =
                                crate::sidebar::recent_section(ui, &mut self.side, current.as_deref(), &look);
                            actions.extend(open);
                            if hide {
                                self.themes.set_show_recent(false);
                            }
                        }
                        if let (Some(tree), Some(wake)) = (self.tree.as_mut(), self.wake.as_ref()) {
                            actions.extend(tree.show(ui, current.as_deref(), wake, &look, self.files.rename.as_mut()));
                        } else {
                            ui.weak("No folder open");
                            if ui.button("Open Folder…").clicked() {
                                self.open_folder_dialog();
                            }
                        }
                        for a in actions {
                            self.tree_action(ui.ctx(), a);
                        }
                        if self.tree.is_none() && self.files.rename.is_some() {
                            self.tree_action(ui.ctx(), TreeAction::EndRename(EditEnd::CommitOrCancel));
                        }
                    }
                    Tab::Comments => {
                        if self.files.rename.is_some() {
                            self.tree_action(ui.ctx(), TreeAction::EndRename(EditEnd::CommitOrCancel));
                        }
                        self.comments_panel(ui, &look);
                    }
                    Tab::Tags => {
                        if self.files.rename.is_some() {
                            self.tree_action(ui.ctx(), TreeAction::EndRename(EditEnd::CommitOrCancel));
                        }
                        self.tags_panel(ui, &look);
                    }
                    Tab::Backlinks => {
                        if self.files.rename.is_some() {
                            self.tree_action(ui.ctx(), TreeAction::EndRename(EditEnd::CommitOrCancel));
                        }
                        self.backlinks_panel(ui, &look);
                    }
                    Tab::Outline => {
                        // switched away from the Files tab while a name was being edited:
                        // like a click elsewhere
                        if self.files.rename.is_some() {
                            self.tree_action(ui.ctx(), TreeAction::EndRename(EditEnd::CommitOrCancel));
                        }
                        let editable = self.section_edit_allowed();
                        if let Some(d) = &mut self.doc {
                            let jump = if d.viewer.ed.view.sections_on() {
                                let rows = d.viewer.outline_rows();
                                let view = &d.viewer.ed.view;
                                let anchor = view.anchor().0;
                                let at = view.model().item_start(anchor.min(view.len().saturating_sub(1)));
                                let cur = view.outline_row_of(
                                    view.doc().section_at(at).index,
                                    view.model().current_heading(anchor),
                                    rows.as_deref(),
                                );
                                let out = section_outline(
                                    ui,
                                    OutlineDoc {
                                        ed: &d.viewer.ed,
                                        id: d.id,
                                        only: rows.as_deref(),
                                        current: cur,
                                        partial: d.partial,
                                        editable,
                                    },
                                    &look,
                                    &mut self.section_panel,
                                );
                                let origin = (d.id, d.viewer.ed.session.revision().counter);
                                self.block_library.request_section(out.act, Some(origin));
                                match out.clicked {
                                    Some(markise_layout::OutlineRow::Section(k)) => d.viewer.ed.view.ensure_section(k),
                                    Some(
                                        markise_layout::OutlineRow::Title(k) | markise_layout::OutlineRow::Heading(k),
                                    ) => d.viewer.ed.view.ensure_heading(k),
                                    None => None,
                                }
                            } else {
                                let clicked = {
                                    let model = d.viewer.model().clone();
                                    let cur = model.current_heading(d.viewer.ed.view.anchor().0);
                                    let rows = d.viewer.outline_rows();
                                    outline(ui, &model.outline, rows.as_deref(), cur, &look, d.partial)
                                };
                                // a paged model materializes the heading's page first
                                clicked.and_then(|k| d.viewer.ed.view.ensure_heading(k))
                            };
                            if let Some(item) = jump {
                                let model = d.viewer.model().clone();
                                d.viewer.ed.view.scroll_to_item(item);
                                // Side by Side: the source pane follows the rendered pane
                                self.sbs.sync_source = true;
                                if self.source_visible
                                    && let Some(p) = d.viewer.ed.source.as_ref()
                                {
                                    // owner decision (spec 02 §12.1.1): outline clicks scroll
                                    // the source to the heading's line
                                    let text = d.viewer.ed.session.text();
                                    let line = p.view.line_of(text, model.item_start(item));
                                    let y = p.view.y_of_line(text, line as f32);
                                    d.source_ui.scroll_to_px(y);
                                }
                            }
                        } else {
                            ui.weak("No document");
                        }
                    }
                }
            });
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        let t = self.focus_theme(self.theme.clone());
        // formatting toolbar (spec 04 §3.2): its drop-down keys are taken before the document
        // surface sees them; the bar itself is drawn on top afterwards
        let toolbar = self.toolbar_visible().then(|| self.toolbar_model(!self.side_by_side));
        let mut tool_cmd = None;
        match &toolbar {
            Some(m) => tool_cmd = self.toolbar.pre_input(ctx, m),
            None => self.toolbar.close(),
        }
        if let Some(id) = tool_cmd.take() {
            self.menu_command(ctx, id, crate::menu::Trigger::Click);
            ctx.request_repaint();
        }
        let mut tool_area = None;
        let at_bottom = self.toolbar_at_bottom();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(color(t.page_bg)))
            .show(ui, |ui| {
                self.banner_ui(ui, &t);
                // (what a document hides is not known until it is known: a frame or two with no source)
                let veiled = self.doc.as_ref().is_some_and(|d| d.viewer.ed.view.blocks_veiled());
                if self.side_by_side && self.doc.is_some() && !veiled {
                    tool_area = self.side_by_side_ui(ui, &t);
                    return;
                }
                tool_area = Some(ui.available_rect_before_wrap());
                // the document (or source) area: the strip for the formatting toolbar is kept
                // free above or below it, so the bar never covers text; one child UI in every
                // placement keeps the surface's widget id (and its focus) stable
                let mut body_rect = ui.available_rect_before_wrap();
                if toolbar.is_some() && self.doc.is_some() && !self.source_visible {
                    let room = (body_rect.height() - crate::toolbar::RESERVED_H).max(0.0);
                    if at_bottom {
                        body_rect.max.y = body_rect.min.y + room;
                    } else {
                        body_rect.min.y = body_rect.max.y - room;
                    }
                }
                if self.source_visible {
                    body_rect = self.focus_source_rect(body_rect);
                }
                let mut body = ui.new_child(egui::UiBuilder::new().max_rect(body_rect).id_salt("markise-doc-area"));
                let ui = &mut body;
                if self.source_visible
                    && let Some(d) = self.doc.as_mut()
                    && d.viewer.ed.source.is_some()
                {
                    d.viewer.set_font_generation(self.font_gen);
                    let prefs = self.themes.source_prefs();
                    let out = d
                        .source_ui
                        .show(ui, &mut d.viewer, &t, &mut self.parley, &prefs, true);
                    if let Some(ms) = out.input_ms {
                        self.source_input_ms.push(ms);
                        self.timing.log(&format!("keystroke handle+layout+paint={ms:.2}ms (source)"));
                    }
                    if self.timing.open_started.as_ref().is_some_and(|o| o.2 == d.path)
                        && let Some((start, bytes, _)) = self.timing.open_started.take()
                    {
                        self.timing.log(&format!(
                            "first-document-frame bytes={bytes} open_to_frame={:.1}ms laid_out={} rss_mb={} (source)",
                            start.elapsed().as_secs_f64() * 1e3,
                            out.laid_out,
                            rss_mb()
                        ));
                    }
                    return;
                }
                match &mut self.doc {
                    Some(d) => {
                        d.viewer.set_font_generation(self.font_gen);
                        let gutter = d.viewer.comment_gutter();
                        let mut out = d.viewer.show(ui, &mut self.images, &t, &mut self.parley, true);
                        self.full_view_request = out.open_view.take();
                        self.block_form.request(out.open_block_form.take());
                        self.block_form.request_switch(out.switch_block_view.take());
                        self.block_library.request(out.open_block_library.take());
                        let origin = (d.id, d.viewer.ed.session.revision().counter);
                        self.block_library.request_move(out.move_block.take(), Some(origin));
                        self.block_library.request_delete(out.delete_block.take(), Some(origin));
                        self.block_library.request_section(out.section_act.take(), Some(origin));
                        self.image_edit.request(out.replace_image.take(), out.edit_image.take(), Some(origin));
                        if let Some(n) = d.viewer.take_notice() {
                            self.banner = Some(Banner::Info(n));
                        }
                        // a shortcut or context menu item of a command that asks first
                        if let Some(id) = d.viewer.take_app_command() {
                            self.pending_command = Some(id);
                        }
                        if d.viewer.comment_gutter() != gutter {
                            // MARKISE_TIMING: when the comment gutter appears or goes (issue
                            // #138 measurements)
                            let on = if gutter { "hidden" } else { "shown" };
                            self.timing.log(&format!("comment gutter {on}"));
                        }
                        if out.edited {
                            d.sync();
                        }
                        if let Some(ms) = out.input_ms {
                            self.timing.log(&format!("keystroke handle+layout+paint={ms:.2}ms"));
                        }
                        // lazy fallback fonts: loaded (on the worker) only when the document
                        // first needs a glyph the primary fonts lack; the affected items are
                        // laid out again when they arrive (font generation bump)
                        if d.viewer.ed.view.missing_glyphs() && !self.themes.fallback_requested() {
                            self.themes.request_fallback();
                            ctx.request_repaint();
                        }
                        // the frame that shows the opened document (not the previous one, still
                        // shown while the load runs)
                        let opened_shown = self.timing.open_started.as_ref().is_some_and(|o| o.2 == d.path);
                        if let Some(link) = out.link {
                            self.open_link(ctx, &link);
                        }
                        if let Some((id, at)) = out.review {
                            self.run_review(ctx, id, at);
                        }
                        if opened_shown
                            && let Some((start, bytes, _)) = self.timing.open_started.take()
                        {
                            self.timing.log(&format!(
                                "first-document-frame bytes={bytes} open_to_frame={:.1}ms painted={} laid_out={} rss_mb={}",
                                start.elapsed().as_secs_f64() * 1e3,
                                out.painted,
                                out.laid_out,
                                rss_mb()
                            ));
                            self.timing.idle_from = Some((Instant::now(), self.timing.frames));
                        }
                    }
                    None => {
                        tool_area = None;
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                // plain-text shortcuts: egui's default fonts lack ⇧
                                RichText::new(if self.menu_platform == markise_engine::editor::keymap::Platform::Mac {
                                    "New document (Cmd+N), open a Markdown file (Cmd+O) or a folder (Shift+Cmd+O)"
                                } else {
                                    "New document (Ctrl+N), open a Markdown file (Ctrl+O) or a folder (Ctrl+Shift+O)"
                                })
                                    .color(color(t.meta_text))
                                    .size(16.0),
                            );
                        });
                    }
                }
            });
        if let (Some(m), Some(area)) = (&toolbar, tool_area) {
            let look = crate::toolbar::Look::new(&t);
            tool_cmd = self.toolbar.show(ui, area, m, &look, at_bottom);
        }
        if let Some(id) = tool_cmd {
            // exactly like the menu item (and its shortcut)
            self.menu_command(ctx, id, crate::menu::Trigger::Click);
            ctx.request_repaint();
        }
    }

    /// Side by Side panes (spec 04 §3.3; the rendered pane is read-only in this version).
    /// Returns the rendered pane's rectangle.
    fn side_by_side_ui(&mut self, ui: &mut egui::Ui, t: &Theme) -> Option<egui::Rect> {
        let ctx = ui.ctx().clone();
        let split = self.side_by_side_split();
        let show_toolbar = self.toolbar_visible();
        let at_bottom = self.toolbar_at_bottom();
        let prefs = self.themes.source_prefs();
        if self.doc.as_ref().is_some_and(|d| d.viewer.ed.source.is_none()) {
            // a new or reloaded document: the editor starts at the rendered position
            self.open_source_pane();
            self.sbs.sync_source = true;
        }
        let doc = self.doc.as_mut()?;
        doc.viewer.set_font_generation(self.font_gen);
        let out = self.sbs.show(
            ui,
            &mut doc.source_ui,
            &mut doc.viewer,
            crate::side_by_side::Frame {
                split,
                images: &mut self.images,
                theme: t,
                parley: &mut self.parley,
                prefs: &prefs,
                editable: true,
                top_reserve: if show_toolbar && !at_bottom {
                    crate::toolbar::RESERVED_H
                } else {
                    0.0
                },
                bottom_reserve: if show_toolbar && at_bottom {
                    crate::toolbar::RESERVED_H
                } else {
                    0.0
                },
            },
        );
        if let Some(ms) = out.input_ms {
            self.source_input_ms.push(ms);
        }
        if doc.viewer.ed.view.missing_glyphs() && !self.themes.fallback_requested() {
            self.themes.request_fallback();
            ctx.request_repaint();
        }
        if let Some(v) = out.split {
            self.themes.set_side_by_side_split(v);
        }
        self.full_view_request = out.open_view;
        self.block_form.request(out.open_block_form);
        self.block_form.request_switch(out.switch_block_view);
        self.block_library.request(out.open_block_library);
        let origin = self.block_edit_origin();
        self.block_library.request_move(out.move_block, origin);
        self.block_library.request_delete(out.delete_block, origin);
        self.block_library.request_section(out.section_act, origin);
        self.image_edit.request(out.replace_image, out.edit_image, origin);
        if let Some(link) = out.link {
            self.open_link(&ctx, &link);
        }
        out.right
    }

    fn banner_ui(&mut self, ui: &mut egui::Ui, t: &Theme) {
        // a notice with Undo is for what was just done: anything after that ends it
        if let Some(Banner::Undo { origin, until, .. }) = &self.banner {
            let left = until - ui.input(|i| i.time);
            if self.block_edit_origin() != Some(*origin) || left <= 0.0 {
                self.banner = None;
            } else {
                ui.ctx().request_repaint_after_secs(left as f32);
            }
        }
        let Some(b) = &self.banner else { return };
        enum Act {
            Undo,
            Dismiss,
            Reload,
            Keep,
            Overwrite,
            ReloadDiscard,
        }
        let mut act = None;
        egui::Frame::new()
            .fill(color(t.chrome.active_bg))
            .inner_margin(6.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| match b {
                    Banner::Error(e) => {
                        ui.colored_label(color(t.alert[4]), e);
                        if ui.button("Dismiss").clicked() {
                            act = Some(Act::Dismiss);
                        }
                    }
                    Banner::Info(m) => {
                        ui.label(m);
                        if ui.button("Dismiss").clicked() {
                            act = Some(Act::Dismiss);
                        }
                    }
                    Banner::Undo { text, .. } => {
                        ui.label(text);
                        if ui.button("Undo").clicked() {
                            act = Some(Act::Undo);
                        }
                        if ui.button("Dismiss").clicked() {
                            act = Some(Act::Dismiss);
                        }
                    }
                    Banner::Conflict(_) => {
                        ui.label("The file changed on disk and you have unsaved edits.");
                        if ui.button("Reload from disk").clicked() {
                            act = Some(Act::Reload);
                        }
                        if ui.button("Keep my edits").clicked() {
                            act = Some(Act::Keep);
                        }
                    }
                    Banner::SaveConflict { .. } => {
                        ui.label("Not saved: the file was changed on disk by another program.");
                        if ui.button("Overwrite").clicked() {
                            act = Some(Act::Overwrite);
                        }
                        if ui.button("Reload from disk (discard my edits)").clicked() {
                            act = Some(Act::ReloadDiscard);
                        }
                        if ui.button("Cancel").clicked() {
                            act = Some(Act::Dismiss);
                        }
                    }
                });
            });
        match act {
            Some(Act::Undo) => {
                self.banner = None;
                let ctx = ui.ctx().clone();
                self.run_command(&ctx, "edit.undo");
                self.remember_block_views();
            }
            Some(Act::Dismiss) | Some(Act::Keep) => self.banner = None,
            Some(Act::Reload) => {
                if let Some(Banner::Conflict(loaded)) = self.banner.take() {
                    self.accept_reload(*loaded);
                }
            }
            Some(Act::Overwrite) => {
                self.resolve_save_conflict_overwrite();
            }
            Some(Act::ReloadDiscard) => {
                self.banner = None;
                if let Some(p) = self.doc.as_ref().and_then(|d| d.file()).map(Path::to_path_buf) {
                    self.start_load(p, LoadReason::AcceptReload);
                }
            }
            None => {}
        }
    }

    /// "Reload from disk" in the conflict banner (tests).
    pub fn resolve_conflict_reload(&mut self) {
        if let Some(Banner::Conflict(loaded)) = self.banner.take() {
            self.accept_reload(*loaded);
        }
    }

    /// "Replace" in the replace-theme question (tests).
    pub fn confirm_replace_theme(&mut self) {
        if let Some(Ask::ReplaceTheme { src, .. }) = self.ask.take() {
            self.themes.install_replacing(src);
        }
    }

    /// "Overwrite" in the save-conflict banner (tests).
    pub fn resolve_save_conflict_overwrite(&mut self) {
        if let Some(Banner::SaveConflict { found, target }) = self.banner.take() {
            // the version the user saw in the conflict, at the file that conflicted
            self.start_save(SaveRequest {
                expect: Some(found.map_or(Expect::Missing, Expect::Version)),
                target,
                then: Then::Nothing,
            });
        }
    }

    fn after_frame(&mut self, ctx: &Context) {
        if !self.timing.enabled {
            return;
        }
        if std::env::var_os("MARKISE_REPAINT_DEBUG").is_some() {
            let ev = ctx.input(|i| i.events.len());
            self.timing.log(&format!(
                "frame={} events={ev} causes={:?}",
                self.timing.frames,
                ctx.repaint_causes()
            ));
        }
        if !self.timing.first_frame_logged {
            self.timing.first_frame_logged = true;
            self.timing.log(&format!("first-frame-built rss_mb={}", rss_mb()));
            if self.pending_open.is_empty() && self.load.is_none() && self.doc.is_none() {
                self.timing.idle_from = Some((Instant::now(), self.timing.frames));
            }
        }
        if let (Some(secs), Some((since, frames))) = (self.timing.exit_after_idle, self.timing.idle_from) {
            let idle = since.elapsed().as_secs_f32();
            // frames in the first 0.5 s are the window settling and not counted
            if self.timing.frames > frames && idle > 0.5 {
                let had_input = ctx.input(|i| !i.events.is_empty() || i.pointer.is_moving());
                if had_input {
                    self.timing.idle_input_frames += 1;
                } else {
                    self.timing.idle_unprompted_frames += 1;
                }
            }
            if idle + 0.03 >= secs {
                self.timing.log(&format!(
                    "idle-window secs={idle:.2} frames_total={} counted_after_0.5s: with_input={} unprompted={} (incl. the 1 scheduled exit wake-up) rss_mb={}",
                    self.timing.frames - frames,
                    self.timing.idle_input_frames,
                    self.timing.idle_unprompted_frames,
                    rss_mb()
                ));
                self.timing.exit_after_idle = None;
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_secs_f32(secs - idle));
            }
        }
    }
}

/// The physical source line at the rendered view's vertical middle (spec 02 §12.1 position
/// mapping on entering source mode): the block there, plus the share of its source lines above
/// the middle when the block is tall.
fn rendered_middle_line(viewer: &DocViewer) -> f32 {
    let Some(pane) = viewer.ed.source.as_ref() else {
        return 0.0;
    };
    let v = &viewer.ed.view;
    if v.is_empty() {
        return 0.0;
    }
    let vh = viewer.surface_rect().map_or(600.0, |r| r.height());
    let y = v.scroll_y() + vh as f64 * 0.5;
    let i = v.item_at_y(y);
    let h = v.height(i).max(1.0);
    let f = ((y - v.item_y(i)) as f32 / h).clamp(0.0, 1.0);
    let text = viewer.ed.session.text();
    let r = crate::side_by_side::item_source_range(viewer.model(), i);
    let l0 = pane.view.line_of(text, r.start);
    let l1 = pane.view.line_of(text, r.end.saturating_sub(1).max(r.start));
    let n = l1.saturating_sub(l0) + 1;
    let extra = if h > 20.0 { (f * (n - 1) as f32).floor() } else { 0.0 };
    l0 as f32 + extra
}

/// Leaving source mode (spec 02 §12.1): the block holding the source line at the source
/// view's vertical middle is centred in the rendered view (`vh`: the source viewport height).
fn source_middle_to_rendered(viewer: &mut DocViewer, vh: f32) {
    let Some(pane) = viewer.ed.source.as_ref() else { return };
    let text = viewer.ed.session.text();
    let line = pane.view.line_at_y(pane.view.scroll_y() + vh as f64 * 0.5);
    let off = pane.view.line_start(text, line.floor().max(0.0) as usize);
    // a paged model materializes the page of the line, and of the block it maps to past
    // hidden source, first
    let mut at = off;
    let item = loop {
        viewer.ed.view.ensure_offset(at);
        let model = viewer.model();
        if model.items.is_empty() {
            return;
        }
        let mut item = model.item_at_offset(off);
        while item + 1 < model.items.len() && matches!(model.items[item].kind, markise_layout::ItemKind::Hidden) {
            item += 1;
        }
        if !model.is_page(item) || model.item_start(item) == at {
            break item;
        }
        at = model.item_start(item);
    };
    let rvh = viewer.surface_rect().map_or(vh, |r| r.height());
    let v = &mut viewer.ed.view;
    v.scroll_to_item(item);
    let h = v.height(item);
    v.scroll_by(h * 0.5 - rvh * 0.5);
}

/// Back to the rendered view: the caret goes where the source caret was (the rendered view
/// moves it to its nearest caret stop) and the source pane is dropped.
fn leave_source_pane(viewer: &mut DocViewer) {
    if let Some(p) = viewer.ed.source.as_ref() {
        let caret = markise_doc::Selection::caret_at(p.sel.primary().focus);
        viewer.ed.session.set_selection(caret);
    }
    viewer.ed.close_source();
    // the source editor that had the keyboard focus is gone: typing continues in the document
    viewer.request_refocus();
}

/// Sets egui's theme preference for the appearance and returns whether the result is dark.
fn appearance_dark(ctx: &Context, a: Appearance) -> bool {
    let pref = match a {
        Appearance::System => ThemePreference::System,
        Appearance::Light => ThemePreference::Light,
        Appearance::Dark => ThemePreference::Dark,
    };
    if ctx.options(|o| o.theme_preference) != pref {
        ctx.set_theme(pref);
    }
    ctx.theme() == egui::Theme::Dark
}

/// The import report summary (spec 03 §2.4 step 4).
fn report_ui(ui: &mut egui::Ui, r: &markise_theme::ImportResult) {
    let rep = &r.report;
    ui.label(format!(
        "Coverage {:.1}% — {} of {} declarations on modelled elements applied, {} deliberately ignored",
        rep.coverage() * 100.0,
        rep.applied,
        rep.content_declarations,
        rep.ignored
    ));
    ui.label(format!(
        "{} rules, {} selectors ({} matched) · {}",
        rep.rules,
        rep.selectors,
        rep.selectors_matched,
        match (rep.scheme_aware, r.theme.dark) {
            (true, _) => "light and dark variants (prefers-color-scheme)",
            (false, true) => "dark theme",
            (false, false) => "light theme",
        }
    ));
    if rep.font_faces > 0 {
        ui.weak(format!(
            "{} @font-face rule{}: font files are not loaded yet (installed fonts with the same family name are used)",
            rep.font_faces,
            if rep.font_faces == 1 { "" } else { "s" }
        ));
    }
    let list = |ui: &mut egui::Ui, title: &str, items: &[markise_theme::Issue]| {
        if items.is_empty() {
            return;
        }
        ui.label(RichText::new(title).strong());
        for i in items.iter().take(8) {
            let at = i.locations.first().map(|l| rep.describe(*l)).unwrap_or_default();
            ui.label(format!("{}× {}  {at}", i.count, i.name));
        }
        if items.len() > 8 {
            ui.weak(format!("… and {} more", items.len() - 8));
        }
    };
    list(ui, "Unsupported properties", &rep.unsupported_properties);
    list(ui, "Unsupported values", &rep.unsupported_values);
    list(ui, "Unsupported selectors", &rep.unsupported_selectors);
    list(ui, "Skipped at-rules", &rep.unsupported_at_rules);
    for w in rep.warnings.iter().take(8) {
        ui.colored_label(egui::Color32::from_rgb(0xb0, 0x7a, 0x12), w);
    }
}

/// egui visuals following the theme's chrome (spec 03 §2.2: colors only).
fn visuals_for(t: &Theme, tuning: crate::text_look::TextTuning, ppp: f32) -> egui::Visuals {
    let mut v = if t.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let chrome = &t.chrome;
    v.panel_fill = color(chrome.sidebar_bg);
    v.extreme_bg_color = color(t.page_bg);
    v.hyperlink_color = color(t.link);
    v.selection.bg_fill = color(chrome.selection_bg);
    if let Some(c) = t.selection_text {
        v.selection.stroke.color = color(c);
    }
    v.widgets.noninteractive.fg_stroke.color = color(chrome.control_text);
    v.widgets.inactive.fg_stroke.color = color(chrome.control_text);
    v.widgets.hovered.weak_bg_fill = color(chrome.active_bg);
    v.widgets.active.weak_bg_fill = color(chrome.active_bg);
    tuning.apply(&mut v.text_options, t.dark, ppp);
    v
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b
        || std::fs::canonicalize(a)
            .ok()
            .zip(std::fs::canonicalize(b).ok())
            .is_some_and(|(x, y)| x == y)
}

/// Resident memory of this process in MB (0 if unavailable).
pub fn rss_mb() -> usize {
    memory_stats::memory_stats().map_or(0, |m| m.physical_mem / (1024 * 1024))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_check_after_our_own_save_reads_but_does_not_parse() {
        // issue #29: the watcher event of our own save costs one read on the loader (no second
        // parsed document); a later external change is still loaded. The watcher event itself
        // is simulated (`request_reload`): file-system event delivery is not deterministic.
        use markise_engine::load::Stage;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.md");
        std::fs::write(&path, "v0\n").unwrap();
        let (reads, parses) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (r2, p2) = (reads.clone(), parses.clone());
        let hook: StageHook = Arc::new(move |st, _| match st {
            Stage::Read => drop(r2.fetch_add(1, Ordering::SeqCst)),
            Stage::Parse => drop(p2.fetch_add(1, Ordering::SeqCst)),
            Stage::Model => {}
        });
        let mut app = MarkiseApp::new(AppOptions {
            load_hook: Some(hook),
            ..Default::default()
        });
        app.wake = Some(Arc::new(|| {}));
        app.install_doc(
            markise_engine::load::load_file(&path, Default::default()).unwrap(),
            false,
        );
        let wait = |app: &mut MarkiseApp| {
            let start = Instant::now();
            while app.saving.is_some() || app.load.is_some() {
                assert!(start.elapsed() < Duration::from_secs(10), "background job hangs");
                app.poll_save();
                app.poll_loading();
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        app.doc.as_mut().unwrap().viewer.ed.session.insert_text("v1 ").unwrap();
        assert!(app.is_dirty());
        app.save();
        wait(&mut app);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "v1 v0\n");
        assert!(!app.is_dirty());
        let doc = app.doc.as_ref().unwrap();
        // the identity the save worker returned is the one the UI computes for the text
        assert_eq!(doc.saved_fp, Some(text_fp(doc.viewer.doc().text())));
        let disk = doc.disk;
        // the watcher's event for our own write
        app.request_reload();
        wait(&mut app);
        assert_eq!((reads.load(Ordering::SeqCst), parses.load(Ordering::SeqCst)), (1, 0));
        assert!(!app.is_dirty());
        assert!(app.banner.is_none());
        assert_eq!(app.doc.as_ref().unwrap().disk, disk);
        // an external write right after our save, with the same length: loaded in full
        std::fs::write(&path, "ext 1\n").unwrap();
        app.request_reload();
        wait(&mut app);
        assert_eq!((reads.load(Ordering::SeqCst), parses.load(Ordering::SeqCst)), (2, 1));
        assert_eq!(app.document_text().unwrap(), "ext 1\n");
        assert!(!app.is_dirty());
        let doc = app.doc.as_ref().unwrap();
        assert_eq!(doc.saved_fp, Some(text_fp("ext 1\n")));
        // editing back to the reloaded text reads clean (identity from the loader)
        app.doc.as_mut().unwrap().viewer.ed.session.insert_text("x").unwrap();
        assert!(app.is_dirty());
        assert!(app.doc.as_mut().unwrap().viewer.ed.session.undo());
        assert!(!app.is_dirty());
    }

    #[test]
    fn links_only_open_web_schemes_without_asking() {
        let base = Path::new("/docs");
        assert_eq!(
            classify_link("https://example.com/x", Some(base)),
            LinkAction::Open("https://example.com/x".into())
        );
        assert_eq!(
            classify_link("HTTP://a", Some(base)),
            LinkAction::Open("HTTP://a".into())
        );
        assert_eq!(
            classify_link("mailto:a@b.c", Some(base)),
            LinkAction::Open("mailto:a@b.c".into())
        );
        for t in [
            "vscode://file/x",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "smb://host/share",
        ] {
            assert_eq!(classify_link(t, Some(base)), LinkAction::Confirm(t.into()), "{t}");
        }
        assert_eq!(classify_link("#intro", Some(base)), LinkAction::Anchor("#intro".into()));
        assert_eq!(
            classify_link("other.md#sec", Some(base)),
            LinkAction::LocalDoc(PathBuf::from("/docs/other.md"))
        );
        assert_eq!(
            classify_link("tool.sh", Some(base)),
            LinkAction::LocalOther(PathBuf::from("/docs/tool.sh"))
        );
        // a Windows drive letter is a path, not a scheme
        assert!(matches!(classify_link("C:/x/readme.md", None), LinkAction::LocalDoc(_)));
    }
}

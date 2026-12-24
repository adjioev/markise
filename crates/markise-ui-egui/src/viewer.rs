//! The document surface: paints the visible items of the editor's [`View`], handles wheel /
//! keyboard / scrollbar scrolling, link clicks, the front-matter toggle and — when the
//! surface has keyboard focus — live-preview editing (ADR 0006 M2b): a blinking caret,
//! click / drag / shift-click / double- and triple-click selection, keyboard commands routed
//! through the engine keymap and command registry, typing, and marker reveal at the caret.
//!
//! Repaint discipline (NFR-10): without keyboard focus this widget never schedules a repaint;
//! with focus, the caret blinks (a repaint every half second) for [`BLINK_FOR`] seconds after
//! the last input and then stays solid, so an idle window goes quiet again.

use std::sync::Arc;
use std::time::Instant;

use egui::{
    Color32, CornerRadius, CursorIcon, Event, EventFilter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
    pos2, vec2,
};
use markise_doc::{ContainerKind, DocPos, DocumentFormat, FormatDoc, Params, Selection, planners};
use markise_engine::editor::keymap::{Chord, Keymap, Platform};
use markise_engine::editor::{EditorSession, EditorView, ImePhase, TxKind};
use markise_layout::block::{BlockLayout, Prim, color};
use markise_layout::text::ParleyBlock;
use markise_layout::{DocModel, TextShaper, View};
use markise_theme::Theme;

use crate::images::TextureStore;
use crate::smooth_scroll::{self, SmoothScroll};
use crate::text_paint::ParleyText;

mod access;
mod block_move;
mod block_tools;
mod card_edit;
mod code_tools;
mod comment_place;
mod comment_presence;
mod folding;
mod practice_tools;
mod scrollbar;
mod sections;
mod site_board;
pub use block_move::BlockDragShown;
pub use code_tools::{LangEdit, LangItem, ShownTools, lang_matches};
pub use folding::FoldToggle;
pub use sections::SectionAct;
pub use site_board::{HelperSource, SiteBoard, system_web_helpers};

const SCROLLBAR_W: f32 = 10.0;
/// Caret blink half-period (seconds).
const BLINK_HALF: f64 = 0.53;
/// The caret stops blinking (stays solid) this long after the last input (NFR-10).
pub const BLINK_FOR: f64 = 10.0;

/// What happened in the viewer this frame.
#[derive(Default, Debug)]
pub struct ViewerOutput {
    /// A fold toggle was clicked (issue #291).
    pub fold_toggled: bool,
    /// A link was opened (Cmd/Ctrl+click; target as written; `#anchor` targets are handled
    /// internally).
    pub link: Option<String>,
    /// Items painted this frame.
    pub painted: usize,
    /// Items laid out (cache misses) this frame.
    pub laid_out: usize,
    /// The document text or selection changed through input this frame.
    pub edited: bool,
    /// Keystroke processing time this frame (input → laid out and painted), when there was
    /// keyboard input (`MARKISE_TIMING`).
    pub input_ms: Option<f64>,
    /// A review command chosen in the document's context menu or the hover bar of a
    /// suggestion (ADR 0012): command id and the source offset it acts at (`None`: at the
    /// selection).
    pub review: Option<(&'static str, Option<usize>)>,
    /// Wheel / trackpad scrolling moved the document this frame (smooth scrolling included).
    pub wheel_scrolled: bool,
    /// Open this in the full-window view (its expand button or a double click).
    pub open_view: Option<ViewTarget>,
    /// Open the form of the block at this offset (the button on its card).
    pub open_block_form: Option<usize>,
    /// Switch the view of the block with this opener (the button on its card).
    pub switch_block_view: Option<usize>,
    /// Open the block library: `/` on a free line, and what was typed right after it.
    pub open_block_library: Option<String>,
    /// A block was dropped: its opener and the line it goes to.
    pub move_block: Option<(usize, usize)>,
    /// A block's delete button was pressed: its opener.
    pub delete_block: Option<usize>,
    /// A control on a section's divider was pressed (ADR 0026).
    pub section_act: Option<SectionAct>,
    /// An image's Replace… button was pressed: its source in the document.
    pub replace_image: Option<std::ops::Range<usize>>,
    /// An image's Edit… button was pressed: its source in the document.
    pub edit_image: Option<std::ops::Range<usize>>,
}

/// What the full-window view can show (issue #174).
#[derive(Clone, Debug)]
pub enum ViewTarget {
    /// A rendered diagram (the renderer's shared scene, always `Ok`).
    Diagram(markise_blocks::diagram::DiagramResult),
    /// A loaded image: its resolved source and natural size in pixels.
    Image { src: String, size: [u32; 2] },
}

/// The suggestion under the pointer and its floating Accept / Reject bar (ADR 0012).
#[derive(Clone, Debug)]
struct HoverBar {
    mark: markise_doc::review::ReviewMark,
    /// The document revision the mark was found in: on any other revision the bar is hidden.
    counter: u64,
    /// Where the bar sits (screen, top left), fixed while the same mark is hovered.
    anchor: Pos2,
    /// The bar's rectangle at the last frame (the pointer may move onto it).
    rect: Option<Rect>,
}

/// A review comment shown in the visible part of the document (last frame), screen
/// coordinates and absolute source offsets (ADR 0012).
#[derive(Clone, Debug)]
pub struct ShownComment {
    /// The bubble glyph (revealed: the first row of the raw text).
    pub glyph: Rect,
    /// The whole mark and its text.
    pub source: std::ops::Range<usize>,
    pub content: std::ops::Range<usize>,
    pub text: Arc<str>,
    pub revealed: bool,
    /// Its card (margin card or open popover), when one was drawn.
    pub card: Option<Rect>,
}

/// The bubbles-mode popover (ADR 0012).
#[derive(Clone, Copy, Debug)]
struct Popover {
    /// Source start of the comment it shows.
    key: usize,
    /// When the pointer came onto the glyph (egui time).
    since: f64,
    /// Clicked: stays until Esc or another comment.
    pinned: bool,
}

/// The pointer must rest on a bubble this long before its popover opens.
pub const POPOVER_DELAY: f64 = 0.15;

/// Commands of the document's context menu (ADR 0012), `None`: separator.
pub const CONTEXT_COMMANDS: &[Option<&str>] = &[
    Some("review.addComment"),
    None,
    Some("review.accept"),
    Some("review.reject"),
    Some("review.deleteComment"),
    None,
    Some("review.acceptAll"),
    Some("review.rejectAll"),
];

/// Commands that ask for input in an app dialog before they run (issue #164): their shortcut
/// and context menu item hand them to the app ([`DocViewer::take_app_command`]).
pub const ASKING_COMMANDS: &[&str] = &["table.insert"];

/// Commands that act on the whole document: unavailable while it holds only the first part of
/// its file (progressive open, issue #126; they would leave the rest unchanged).
pub const WHOLE_DOCUMENT_COMMANDS: &[&str] = &["review.acceptAll", "review.rejectAll"];

/// Selection granularity of a pointer drag (single, double, triple click).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    Char,
    Word,
    Block,
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    /// The range of the initial click at its unit (word / block); a caret for chars.
    anchor: (DocPos, DocPos),
    unit: Unit,
}

pub(crate) type FindMatches = (u64, Arc<Vec<std::ops::Range<usize>>>, Option<usize>);

pub struct DocViewer {
    pub(crate) find_rects: Vec<Rect>,
    /// Spelling of the rendered view and of the Source Mode pane (ADR 0028).
    pub(crate) spelling: crate::spelling::Spelling,
    pub(crate) source_spelling: crate::spelling::Spelling,
    pub(crate) find_matches: Option<FindMatches>,
    pub(crate) find_reveal: bool,
    /// The editing session and its view.
    pub ed: EditorView,
    /// Font generation the view was last told about.
    font_gen: u64,
    keymap: Keymap,
    platform: Platform,
    /// egui time of the last caret activity (blink phase, blink timeout).
    blink_from: f64,
    /// Ask the platform to end its IME composition (we cancelled ours: focus loss).
    ime_interrupt: bool,
    drag: Option<Drag>,
    /// A press on a task checkbox waiting for its release: its item by source position
    /// (start, ordinal among items starting there: indices shift when a paged model
    /// materializes pages between frames), the list item ordinal and the document's change
    /// count at the press (a press held while the document changed is cancelled).
    task_press: Option<((usize, usize), u16, u64)>,
    /// Last primary press: time, position, click count.
    last_press: Option<(f64, Pos2, u32)>,
    /// Visible items of the last frame (index, top relative to the surface), for hit tests.
    /// (Kept by source position, [`DocViewer::item_key`]: a paged model may materialize pages
    /// between frames, which shifts item indices; [`DocViewer::shown`] resolves them.)
    /// Keys are handled before the pointer: positions are mapped through the edits since the
    /// frame ([`EditorView::map_recent`]; an item whose text an edit changed is not hit).
    last_visible: Vec<((usize, usize), f32)>,
    /// Column left edge of the last frame (screen x).
    last_left: f32,
    /// Paged models: the document height when the scrollbar drag started (the scrollbar's
    /// scale is frozen during a drag while page estimates refine, issue #125).
    drag_total: Option<f64>,
    /// Surface top of the last frame (screen y).
    last_top: f32,
    /// Text to put on the clipboard after this frame's input handling.
    pending_copy: Option<String>,
    /// Widget id and screen rectangle of the surface at the last frame.
    last_surface: Option<(egui::Id, Rect)>,
    /// Take the keyboard focus on the next frame (the surface came back after a view mode
    /// whose widgets held it, e.g. the source editor).
    refocus: bool,
    /// The second press of a double click that opens this view, at this point (screen).
    view_press: Option<(ViewTarget, Pos2)>,
    /// Screen rectangle of the caret at the last frame it was drawn (popups anchor to it).
    pub caret_screen: Option<Rect>,
    /// The hovered suggestion's action bar.
    hover: Option<HoverBar>,
    /// Last suggestion lookup under the pointer: (revision counter, offset, result).
    hover_cache: Option<(u64, usize, Option<markise_doc::review::ReviewMark>)>,
    /// Pointer position and revision counter of the last hover lookup.
    hover_key: Option<(Pos2, u64)>,
    /// How comments are shown (setting `markdown.commentDisplay`).
    comment_display: markise_engine::settings::CommentDisplay,
    /// How review marks are shown (setting `markdown.commentView`, issue #88).
    comment_view: markise_engine::settings::CommentView,
    /// Comments of the visible items at the last frame, with their cards.
    comments: Vec<ShownComment>,
    popover: Option<Popover>,
    /// A message for the app to show (a refused Add Comment shortcut, issue #90).
    notice: Option<String>,
    /// A command the app runs like its menu item (taken once): one that asks first, e.g.
    /// Insert Table… opens its size dialog (issue #164).
    app_command: Option<&'static str>,
    /// Text the block library gave back, to be typed at the caret on the next frame.
    typed_for_library: Option<String>,
    /// A block being dragged by its handle.
    block_drag: Option<block_move::BlockDrag>,
    /// The handle shown in the last frame, and what of it takes a press.
    block_handle: Option<(usize, Rect)>,
    /// The delete button shown in the last frame: a press there places no caret.
    block_delete_button: Option<Rect>,
    /// Where metadata blocks' switches are: a press on one is no press on the text.
    section_buttons: Vec<Rect>,
    /// The pointer is on that handle: it says so with its own cursor.
    pointer_on_block_handle: bool,
    /// The comment whose text is being edited in its card (issue #87).
    card_edit: Option<card_edit::CardEdit>,
    /// The bubble popover editor's size at its last frame (placement).
    card_edit_size: Option<Vec2>,
    /// The surface accepts edits (the last `show`).
    editable: bool,
    /// Debounced "the document has comments" (the comment gutter, issue #91).
    comment_presence: comment_presence::CommentPresence,
    /// The comment gutter was reserved at the last frame.
    gutter: bool,
    /// Copy button and language field of fenced code blocks (issue #76).
    code: code_tools::CodeTools,
    /// The document's block package, when it has one in use: its blocks get a button.
    block_index: Option<std::sync::Arc<markise_package::PackageIndex>>,
    block_icons: std::sync::Arc<block_tools::IconBoard>,
    /// What draws blocks with no view, for a package in use (ADR 0023).
    block_site: block_tools::SiteSlot,
    block_fields: Option<std::sync::Arc<markise_engine::block_view::PackageViews>>,
    /// The document's change count its language was last read at.
    site_read_at: u64,
    /// The document's dialect and whether it has sections (ADR 0026).
    section_dialect: Option<markise_engine::sections::Dialect>,
    /// When that was read: the document's change counter and the package.
    section_dialect_read_at: Option<(u64, usize)>,
    /// The status bar's words, for this state of the document and this section.
    section_status: Option<sections::SectionStatus>,
    /// What package text is shown in, and the change of the document it was read at.
    block_language: String,
    block_language_read_at: u64,
    /// The pointer is on a block's control or its first row, this frame: not text.
    pointer_on_block_control: bool,
    /// The fold toggles drawn in the last frame ([`folding`]).
    fold_toggles: Vec<folding::FoldToggle>,
    /// [`Self::outline_rows`], and what they were read for.
    practice_outline: Option<PracticeOutline>,
    /// The keyboard went to the answer at the caret, and not the pointer.
    practice_ring: bool,
    /// A press on the scrollbar (issue #123).
    thumb_drag: scrollbar::ThumbDrag,
    /// Wheel / trackpad smoothing (issue #86).
    smooth: SmoothScroll,
    /// The document holds only the first part of its file (progressive open, issue #126):
    /// [`WHOLE_DOCUMENT_COMMANDS`] are unavailable.
    pub partial: bool,
    /// What the last frame exposed to accessibility clients (ADR 0005 §4.5).
    access: access::AccessState,
    /// Focus mode's typewriter scrolling and dimming (issue #290), set by the app per frame.
    pub focus_look: FocusLook,
}

/// How focus mode shows the document (issue #290).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusLook {
    /// The caret's line stays in the middle of the view when it moves by keyboard or typing.
    pub typewriter: bool,
    /// Every block but the caret's is dimmed.
    pub dim_others: bool,
}

/// How much of the page colour covers a dimmed block (focus mode).
pub const DIM_ALPHA: f32 = 0.6;

impl DocViewer {
    pub fn new(
        format: Arc<dyn DocumentFormat>,
        doc: Arc<dyn FormatDoc>,
        model: Arc<DocModel>,
        theme: &Theme,
        path: Option<std::path::PathBuf>,
    ) -> Self {
        let session = EditorSession::from_doc(
            format,
            doc.clone(),
            Default::default(),
            Box::new(markise_engine::editor::SystemClock),
        );
        let view = View::new(doc, model, theme.clone(), 600.0, 1.0);
        let ed = EditorView::new(session, view, path);
        let platform = Platform::current();
        let keymap = Keymap::new(&ed.registry, platform);
        DocViewer {
            ed,
            font_gen: 0,
            keymap,
            platform,
            blink_from: 0.0,
            drag: None,
            task_press: None,
            last_press: None,
            last_visible: Vec::new(),
            find_rects: Vec::new(),
            spelling: Default::default(),
            source_spelling: Default::default(),
            find_matches: None,
            find_reveal: false,
            last_left: 0.0,
            drag_total: None,
            last_top: 0.0,
            pending_copy: None,
            last_surface: None,
            refocus: false,
            block_index: None,
            block_icons: Default::default(),
            block_site: Default::default(),
            block_fields: None,
            site_read_at: u64::MAX,
            section_dialect: None,
            section_dialect_read_at: None,
            section_status: None,
            block_language: String::new(),
            block_language_read_at: u64::MAX,
            pointer_on_block_control: false,
            fold_toggles: Vec::new(),
            practice_outline: None,
            practice_ring: false,
            view_press: None,
            caret_screen: None,
            ime_interrupt: false,
            hover: None,
            hover_cache: None,
            hover_key: None,
            comment_display: Default::default(),
            comments: Vec::new(),
            popover: None,
            card_edit: None,
            notice: None,
            app_command: None,
            typed_for_library: None,
            block_drag: None,
            block_handle: None,
            block_delete_button: None,
            section_buttons: Vec::new(),
            pointer_on_block_handle: false,
            comment_view: Default::default(),
            card_edit_size: None,
            editable: false,
            comment_presence: Default::default(),
            gutter: false,
            code: Default::default(),
            thumb_drag: Default::default(),
            smooth: Default::default(),
            partial: false,
            access: Default::default(),
            focus_look: FocusLook::default(),
        }
    }

    /// Turns spell checking on with `speller` or off (`None`) in both views (ADR 0028).
    pub fn set_speller(&mut self, speller: Option<markise_spell::Speller>) {
        if speller.is_some() != self.spelling.is_on() {
            self.spelling.set_speller(speller.clone());
            self.source_spelling.set_speller(speller);
        }
    }

    /// Words the rendered view flagged in its last frame (ADR 0028).
    pub fn flagged_words(&self) -> &[crate::spelling::Flagged] {
        self.spelling.shown()
    }

    /// The spelling state of the rendered view (`source`: of the Source Mode pane).
    pub fn spelling(&self, source: bool) -> &crate::spelling::Spelling {
        if source { &self.source_spelling } else { &self.spelling }
    }

    /// Search highlight rectangles painted by the last rendered frame (screen coordinates).
    pub fn search_highlights(&self) -> &[Rect] {
        &self.find_rects
    }

    /// A viewer of a parsed Markdown document (tests, tools).
    pub fn from_markdown(doc: Arc<markise_md::Document>, model: Arc<DocModel>, theme: &Theme) -> Self {
        Self::new(Arc::new(markise_md::MarkdownFormat::default()), doc, model, theme, None)
    }

    /// The surface's widget id at the last frame (it holds the keyboard focus while editing).
    pub fn surface_id(&self) -> Option<egui::Id> {
        self.last_surface.map(|(id, _)| id)
    }

    /// Asks the surface to take the keyboard focus on its next frame (after leaving Source or
    /// Side by Side, whose editor had it), so typing continues without a click.
    pub fn request_refocus(&mut self) {
        self.refocus = true;
    }

    /// The surface's screen rectangle at the last frame (document painting is clipped to it).
    pub fn surface_rect(&self) -> Option<Rect> {
        self.last_surface.map(|(_, r)| r)
    }

    /// The shared view (layout, scrolling).
    pub fn view(&mut self) -> &mut View {
        &mut self.ed.view
    }

    pub fn model(&self) -> &Arc<DocModel> {
        self.ed.view.model()
    }

    /// The document shown (the session's current document).
    pub fn doc(&self) -> &Arc<dyn FormatDoc> {
        self.ed.session.doc_arc()
    }

    /// Rebuilds the keymap from the registry defaults plus `keyBinding` overrides (label or
    /// id → accelerator); returns the problems found (unknown names, conflicts).
    pub fn set_key_bindings(&mut self, entries: &[(String, String)]) -> Vec<String> {
        let mut km = Keymap::new(&self.ed.registry, self.platform);
        let problems = km.apply_overrides(&self.ed.registry, entries, self.platform);
        self.keymap = km;
        problems
    }

    /// The keymap in use (menus show its chords).
    pub fn keymap(&self) -> &Keymap {
        &self.keymap
    }

    pub fn platform(&self) -> Platform {
        self.platform
    }

    /// Replaces the document and its model without history (a new document).
    pub fn set_document(&mut self, doc: Arc<dyn FormatDoc>, model: Arc<DocModel>) {
        let format = self.ed.session.format().clone();
        let session = EditorSession::from_doc(
            format,
            doc.clone(),
            Default::default(),
            Box::new(markise_engine::editor::SystemClock),
        );
        let path = self.ed.path().map(|p| p.to_path_buf());
        let mut view = std::mem::replace(
            &mut self.ed.view,
            View::new(doc.clone(), model.clone(), Theme::light(), 600.0, 1.0),
        );
        view.set_model(doc, model);
        self.ed = EditorView::new(session, view, path);
        self.code = Default::default();
        // a new document: no card edit of the old one carries over
        self.card_edit = None;
    }

    /// Installs `doc`/`model` as one undoable transaction `label` (reload from disk, a
    /// source-mode edit; `join`: append to the previous transaction of that label).
    pub fn install(
        &mut self,
        doc: Arc<dyn FormatDoc>,
        model: Arc<DocModel>,
        label: &'static str,
        join: bool,
    ) -> Result<(), markise_engine::editor::EditError> {
        self.ed.release();
        // the source pane's selection follows the replacement's diff (its live marks)
        let r = self
            .ed
            .session
            .replace_doc(doc.clone(), label, markise_engine::editor::TxKind::Bulk, join);
        let _ = self.ed.session.take_change();
        let _ = self.ed.session.take_steps();
        self.ed.note_replaced();
        self.ed.view.set_model(doc, model);
        self.ed.practice_document_replaced();
        let caret = self.ed.session.selection().clone();
        let len = self.ed.session.text().len();
        if caret.primary().end().offset > len {
            self.ed.session.set_selection(Selection::caret(len));
        }
        // the source pane shows the new text; its selection is mapped through the diff and
        // snapped to caret positions
        if let Some(p) = self.ed.source.as_mut() {
            p.view.rebuild(self.ed.session.text());
        }
        self.ed.source_load_selection();
        // a card edit stays only on its own unchanged comment (Codex review of #158)
        self.revalidate_card_edit();
        r
    }

    /// Progressive open (issue #126): installs the whole document of the file whose first
    /// `cut` bytes this viewer shows, carrying the edits made meanwhile over
    /// ([`EditorView::continue_with`]); the content on screen does not move.
    pub fn continue_with(
        &mut self,
        doc: Arc<dyn FormatDoc>,
        model: Arc<DocModel>,
        cut: usize,
    ) -> Result<markise_engine::editor::Continued, String> {
        let r = self.ed.continue_with(doc, model, cut);
        self.revalidate_card_edit();
        r
    }

    /// Font generation the view was last told about.
    pub fn font_generation(&self) -> u64 {
        self.font_gen
    }

    pub fn set_font_generation(&mut self, g: u64) {
        if g != self.font_gen {
            self.font_gen = g;
            self.ed.view.set_font_generation(g);
        }
    }

    /// Scrolls so that heading `anchor` (`#slug`) is at the top.
    /// Screen centre of the first visible link whose target is `target` (last frame's
    /// geometry; tests click it).
    pub fn link_center(&self, target: &str) -> Option<Pos2> {
        for &(idx, y) in &self.shown() {
            let Some(l) = self.ed.view.cache_peek(idx) else {
                continue;
            };
            for hit in l.links.iter().filter(|h| h.target == target) {
                let Some(markise_layout::Prim::Text { pos, text, .. }) = l.prims.get(hit.prim) else {
                    continue;
                };
                if let Some(sp) = text.ink_spans(&hit.range).first() {
                    let x = self.last_left + pos.x + (sp.x0 + sp.x1) * 0.5;
                    let yy = self.last_top + y + pos.y + sp.baseline - sp.ascent * 0.4;
                    return Some(pos2(x, yy));
                }
            }
        }
        None
    }

    /// Scrolls the caret into view on the next frame (benches, like a find match).
    pub fn find_reveal_for_bench(&mut self) {
        self.find_reveal = true;
    }

    pub fn scroll_to_anchor(&mut self, anchor: &str) -> bool {
        let a = anchor.trim_start_matches('#');
        let k = self.model().outline.iter().position(|o| o.anchor == a);
        // a paged model materializes the heading's page first
        if let Some(i) = k.and_then(|k| self.ed.view.ensure_heading(k)) {
            self.ed.view.scroll_to_item(i);
            true
        } else {
            false
        }
    }

    /// Command `id` can run now (registry enablement; [`WHOLE_DOCUMENT_COMMANDS`] not while
    /// the document is partial).
    pub fn command_enabled(&self, id: &str) -> bool {
        !(self.partial && WHOLE_DOCUMENT_COMMANDS.contains(&id))
            && !((self.review_preview() || self.ed.read_mode()) && self.mutates(id))
            && self.ed.registry.enabled(&self.ed.session, id).is_ok()
    }

    /// A command for the app to run like its menu item (shortcut or context menu of a
    /// command that opens a dialog first, [`ASKING_COMMANDS`]); taken once.
    pub fn take_app_command(&mut self) -> Option<&'static str> {
        self.app_command.take()
    }

    /// A message from the last frames for the app to show (taken once).
    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    /// After Add Comment ran (shortcut, menu, toolbar, context menu): the new comment opens
    /// in its card (issue #87); refused when it ran (a check enablement does not make, Codex
    /// review of #161), the reason becomes a notice instead of nothing happening.
    fn after_add_comment_result(&mut self, r: &Result<(), markise_engine::editor::command::CommandError>) {
        use markise_engine::editor::command::CommandError;
        match r {
            Ok(()) => self.after_add_comment(),
            Err(CommandError::Plan(markise_doc::PlanError::NotApplicable(why))) => {
                self.notice = Some(format!("Cannot add a comment here: {why}."));
            }
            Err(CommandError::Disabled(_)) => self.notice = Some(self.add_comment_refusal()),
            Err(e) => self.notice = Some(format!("Cannot add a comment here: {e}.")),
        }
    }

    /// Why Add Comment cannot run at the selection (the planner's reason).
    fn add_comment_refusal(&self) -> String {
        if self.review_preview() {
            return "The document is read-only while comments show as No Markup or Original.".into();
        }
        let req = self.ed.session.request(Params::new());
        let why = match self.ed.session.doc().plan(planners::REVIEW_ADD_COMMENT, &req) {
            Err(markise_doc::PlanError::NotApplicable(r)) => r.to_string(),
            Err(e) => e.to_string(),
            Ok(_) => "not available here".into(),
        };
        format!("Cannot add a comment here: {why}.")
    }

    /// Command `id` changes the document.
    fn mutates(&self, id: &str) -> bool {
        self.ed
            .registry
            .get(id)
            .is_some_and(|c| matches!(c.desc.effect, markise_doc::Effect::Mutates { .. }))
    }

    /// Runs command `id` through the editor (menus, tests). `page`: viewport height.
    pub fn run(
        &mut self,
        ctx: &egui::Context,
        parley: &mut ParleyText,
        id: &str,
        params: &Params,
    ) -> Result<(), markise_engine::editor::command::CommandError> {
        if self.partial && WHOLE_DOCUMENT_COMMANDS.contains(&id) {
            return Err(markise_engine::editor::command::CommandError::Disabled(
                "available once the whole file has loaded",
            ));
        }
        if self.review_preview() && self.mutates(id) {
            return Err(markise_engine::editor::command::CommandError::Disabled(
                "read-only while comments show as No Markup or Original",
            ));
        }
        // an open card edit is saved before another command acts on the document; refused,
        // the command does not run (the draft stays)
        if self.commit_card_edit().is_err() {
            return Err(markise_engine::editor::command::CommandError::Disabled(
                "the comment being edited could not be saved",
            ));
        }
        let images = markise_layout::block::NoImages;
        let r = with_shaper(parley, |sh| self.ed.execute(id, params, sh, &images, 600.0));
        self.ed.refresh_focus();
        self.blink_from = ctx.input(|i| i.time);
        self.after_command(id, &r);
        r
    }

    /// What follows a command's run: Add Comment opens the card, a new empty code block its
    /// language field.
    fn after_command(&mut self, id: &str, r: &Result<(), markise_engine::editor::command::CommandError>) {
        match id {
            "review.addComment" => self.after_add_comment_result(r),
            "block.codeFence" if r.is_ok() => self.open_lang_of_empty_fence(),
            _ => {}
        }
    }

    /// `parley`: lay out and paint document text with the parley backend instead of epaint
    /// (developer switch, ADR 0005 T2). `editable`: edits are accepted (otherwise caret and
    /// selection still work).
    pub fn show(
        &mut self,
        ui: &mut Ui,
        images: &mut TextureStore,
        theme: &Theme,
        parley: &mut ParleyText,
        editable: bool,
    ) -> ViewerOutput {
        let mut out = ViewerOutput::default();
        // No Markup / Original (issue #88): a read-only preview
        let editable = editable && !self.review_preview() && !self.ed.read_mode();
        self.editable = editable;
        if !editable {
            // a read-only surface (Side by Side's rendered pane) edits no comment (refused: the
            // draft stays pending, the document unsaved)
            let _ = self.commit_card_edit();
        }
        let rect = ui.available_rect_before_wrap();
        let id = ui.scope_id().with("markise-viewer");
        let page_rect = Rect::from_min_max(rect.min, pos2(rect.right() - SCROLLBAR_W, rect.bottom()));
        // (before the surface widget: egui would apply its scroll requests to scroll areas)
        let access_requests = self.take_access_requests(ui, id);
        let resp = ui.interact(page_rect, id, Sense::click_and_drag());
        self.last_surface = Some((id, rect));
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, color(theme.page_bg));
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        let started = Instant::now();

        let ppp = ctx.pixels_per_point();
        let mut content_w = rect.width() - SCROLLBAR_W;
        // margin mode with comments in the document: a comment gutter is reserved at the right
        // and the column lays out in the rest (owner decision on #91), unless the window is
        // too narrow for it (then bubbles). "Has comments" is tracked incrementally, reading
        // the text in place (beyond a first step, on a scanner thread, issue #138) and only
        // after review-relevant edits (comment_presence); a gutter change waits for a frame
        // without pointer presses so clicks are hit-tested against one geometry (Codex review
        // of #94).
        // (margin cards only with all markup shown; Simple shows glyphs only, issue #88)
        let margin_mode = self.comment_display == markise_engine::settings::CommentDisplay::Margin
            && self.comment_view == markise_engine::settings::CommentView::All;
        let has = margin_mode && {
            let (has, more) = self.comment_presence.poll(&mut self.ed.session, now, &ctx);
            match more {
                Some(w) if w > 0.0 => ctx.request_repaint_after(std::time::Duration::from_secs_f64(w)),
                Some(_) => ctx.request_repaint(),
                None => {}
            }
            has
        };
        let want = comment_place::reserve_gutter(margin_mode, has, content_w);
        if want != self.gutter {
            let busy = self.drag.is_some()
                || ui.input(|i| i.pointer.any_pressed() || i.pointer.any_released() || i.pointer.any_down());
            if comment_place::gutter_change_allowed(busy) {
                self.gutter = want;
            } else {
                ctx.request_repaint();
            }
        }
        if self.gutter {
            content_w -= comment_place::GUTTER_W;
        }
        // a section's frame stands around the column, inside what the column would have had
        self.follow_section_dialect();
        let inset = self.ed.view.section_frame_inset(theme);
        let col_w = (content_w - 2.0 * theme.column_padding_x)
            .min(theme.column_max_width)
            .max(120.0 + 2.0 * inset)
            - 2.0 * inset;
        let mut left = rect.left() + ((content_w - col_w) * 0.5).max(4.0);
        let snap = smooth_scroll::snap_enabled();
        if snap {
            // the column edge on a device pixel (issue #86)
            left = smooth_scroll::round_to_pixel(left, ppp);
        }
        self.ed.view.set_params(col_w, theme, ppp);
        let vh = rect.height();

        // (a click on a comment's bubble or card opens its card editor, which takes the focus)
        let press_on_comment = ui
            .input(|i| i.pointer.press_origin())
            .is_some_and(|p| self.comment_at(p).is_some() || self.on_edited_card(p));
        if ((resp.clicked() || resp.drag_started()) && !press_on_comment) || std::mem::take(&mut self.refocus) {
            resp.request_focus();
        }
        let focused = resp.has_focus();
        if !focused && self.ed.session.ime_cancel() {
            // focus loss (also a mode or document switch) cancels the composition (ADR 0005 §4.4)
            self.ime_interrupt = true;
        }
        if focused {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: false,
                    },
                )
            });
        }

        // ---- input: wheel / trackpad (smooth scrolling, issue #86)
        {
            let hovered = resp.hovered() || ui.rect_contains_pointer(rect);
            smooth_scroll::register_pane(&ctx, page_rect, ui.layer_id());
            let line = theme.line_px() * smooth_scroll::LINES_PER_NOTCH;
            // a programmatic scroll since the last frame (outline, anchor, find, Side by Side
            // sync, edits) drops pending motion
            self.smooth.follow(self.ed.view.source_anchor(), false);
            let d = smooth_scroll::take_delta(ui, &mut self.smooth, hovered, line, vh);
            if d.y != 0.0 {
                self.ed.view.scroll_by(-d.y);
                out.wheel_scrolled = true;
            }
            self.smooth.follow(self.ed.view.source_anchor(), true);
        }
        // ---- input: keyboard scrolling, only when no widget has focus
        if !focused && ui.memory(|m| m.focused().is_none()) {
            let (pd, pu, down, up, home, end, space) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::PageDown),
                    i.key_pressed(egui::Key::PageUp),
                    i.key_pressed(egui::Key::ArrowDown),
                    i.key_pressed(egui::Key::ArrowUp),
                    i.key_pressed(egui::Key::Home),
                    i.key_pressed(egui::Key::End),
                    i.key_pressed(egui::Key::Space) && !i.modifiers.any(),
                )
            });
            if pd || space {
                self.ed.view.scroll_by(vh * 0.9);
            }
            if pu {
                self.ed.view.scroll_by(-vh * 0.9);
            }
            if down {
                self.ed.view.scroll_by(theme.line_px() * 2.0);
            }
            if up {
                self.ed.view.scroll_by(-theme.line_px() * 2.0);
            }
            if home {
                self.ed.view.scroll_to_y(0.0);
            }
            if end {
                self.ed.view.scroll_to_y(f64::MAX);
            }
        }
        // ---- input: scrollbar
        let bar = Rect::from_min_max(pos2(rect.right() - SCROLLBAR_W, rect.top()), rect.right_bottom());
        let bar_resp = ui.interact(bar, id.with("bar"), Sense::click_and_drag());
        let mut total = self.ed.view.total_height().max(1.0);
        let paged = self.ed.view.model().is_paged();
        if paged && bar_resp.dragged() {
            total = *self.drag_total.get_or_insert(total);
        } else {
            self.drag_total = None;
        }
        if (bar_resp.dragged() || bar_resp.clicked())
            && let Some(p) = bar_resp.interact_pointer_pos()
        {
            self.smooth.stop();
            let press = ui.input(|i| i.pointer.press_origin()).map_or(p.y, |o| o.y);
            let y = self.ed.view.scroll_y();
            match self
                .thumb_drag
                .target(press - rect.top(), p.y - rect.top(), vh, total, y)
            {
                scrollbar::Target::Y(y) => self.ed.view.scroll_to_y(y),
                scrollbar::Target::End => self.ed.view.scroll_to_y(f64::MAX),
            }
        }
        if !bar_resp.dragged() {
            self.thumb_drag.release();
        }

        // ---- input: accessibility actions (a screen reader moving the caret, scrolling)
        let mut follow = self.access_actions(&access_requests, vh, editable, parley, &*images);
        if follow {
            out.edited = true;
        }
        // ---- input: keyboard editing
        if focused {
            let events = ui.input(|i| i.events.clone());
            let mut ran = false;
            with_shaper(parley, |sh| {
                if let Some(t) = self.typed_for_library.take()
                    && editable
                {
                    ran |= self.exec("edit.insertText", &Params::text("text", t), sh, &*images, vh);
                }
                for e in events {
                    // the library opens next frame: what was typed after `/` is its query
                    if let Some(query) = &mut out.open_block_library {
                        if let Event::Text(t) = &e {
                            query.push_str(t);
                        }
                        continue;
                    }
                    if self.ime_takes(&e, editable) {
                        continue;
                    }
                    if editable && self.opens_block_library(&e) {
                        out.open_block_library = Some(String::new());
                        continue;
                    }
                    ran |= self.handle_event(e, sh, &*images, editable, vh);
                }
            });
            let saw_ime = ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Ime(_))));
            self.ed.session.ime_end_frame(saw_ime);
            if let Some(t) = self.pending_copy.take() {
                ctx.copy_text(t);
            }
            if out.open_block_library.is_some() {
                ctx.request_repaint();
            }
            if ran {
                follow = true;
                out.edited = true;
            }
        }

        // ---- input: pointer (hit tests against the last frame's layout)
        let modifiers = ui.input(|i| i.modifiers);
        let on_delete = ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| {
            self.block_delete_button.is_some_and(|r| r.contains(p))
                || self.section_buttons.iter().any(|r| r.contains(p))
        });
        let pressed = ui.input(|i| i.pointer.primary_pressed()) && resp.hovered() && !on_delete;
        if ui.input(|i| i.pointer.any_pressed()) {
            // a pointer press after the IME cleared its preedit is the final cancel (ADR 0005 §4.4)
            self.ed.session.ime_pointer_press();
        }
        // a click on a task checkbox toggles it (spec 02 §9): the press neither places the caret
        // nor starts a selection; the toggle happens on release over the same box (a press
        // dragged off the box does nothing)
        let task = if pressed {
            ui.input(|i| i.pointer.interact_pos())
                .and_then(|p| self.task_box_at(p, rect.top()))
        } else {
            None
        };
        if let Some((i, ord)) = task {
            self.task_press = Some((self.item_key(i), ord, self.ed.changes()));
        }
        if let Some(t) = self.task_press
            && ui.input(|i| i.pointer.primary_released())
        {
            self.task_press = None;
            let over = ui
                .input(|i| i.pointer.interact_pos())
                .and_then(|p| self.task_box_at(p, rect.top()));
            // (a press held while the document changed is cancelled: it named the old text)
            if let Some((i, ord)) = over
                && editable
                && t.2 == self.ed.changes()
                && (self.item_key(i), ord) == (t.0, t.1)
                && self.toggle_task(i, ord)
            {
                out.edited = true;
            }
        }
        // a press on a comment's bubble or card opens the comment for editing in its card
        // (issue #87); a press inside the card being edited is the field's
        let on_edited = pressed
            && ui
                .input(|i| i.pointer.interact_pos())
                .is_some_and(|p| self.on_edited_card(p));
        let comment_press = if pressed && task.is_none() && !on_edited {
            ui.input(|i| i.pointer.interact_pos()).and_then(|p| self.comment_at(p))
        } else {
            None
        };
        if let Some(i) = comment_press {
            self.open_comment(i, true);
            out.edited = true;
            self.blink_from = now;
        }
        if pressed
            && task.is_none()
            && comment_press.is_none()
            && !on_edited
            && let Some(p) = ui.input(|i| i.pointer.interact_pos())
            && !self.on_toggle_or_link(p, rect.top(), modifiers)
        {
            let count = match self.last_press {
                Some((t, q, n)) if now - t < 0.45 && q.distance(p) < 5.0 => (n % 3) + 1,
                _ => 1,
            };
            self.last_press = Some((now, p, count));
            // the second press on a rendered diagram or a loaded image: its full-window view
            // opens on the release (the selection stays what the first click made it)
            let target = if count == 2 {
                self.view_target_at(p, rect.top(), &*images)
            } else {
                None
            };
            let on_target = target.is_some();
            if on_target {
                self.view_press = target.map(|d| (d, p));
                self.last_press = None;
            }
            with_shaper(parley, |sh| {
                if on_target {
                    return;
                }
                if let Some(pos) = self.hit_screen(p, rect.top(), sh, &*images) {
                    let unit = match count {
                        2 => Unit::Word,
                        3 => Unit::Block,
                        _ => Unit::Char,
                    };
                    let (a, b) = self.unit_range(pos, unit, sh, &*images);
                    // shift-click extends from the retained anchor, and a drag that follows
                    // keeps extending from it
                    let (sel, anchor) = if modifiers.shift && unit == Unit::Char {
                        let an = self.ed.session.selection().primary().anchor;
                        (Selection::single(an, pos), (an, an))
                    } else {
                        (Selection::single(a, b), (a, b))
                    };
                    // the reveal state is frozen while the pointer selects (ADR 0006 §2.4)
                    self.ed.reveal = false;
                    self.ed.set_selection(sel);
                    self.drag = Some(Drag { anchor, unit });
                }
            });
            out.edited = true;
            self.blink_from = now;
        }
        if self.view_press.is_some() && ui.input(|i| i.pointer.primary_released()) {
            let over = ui.input(|i| i.pointer.interact_pos());
            if let Some((d, at)) = self.view_press.take()
                && over.is_some_and(|p| p.distance(at) < 5.0)
            {
                out.open_view = Some(d);
            }
        }
        if let Some(d) = self.drag {
            let down = ui.input(|i| i.pointer.primary_down());
            if down {
                if let Some(p) = ui.input(|i| i.pointer.interact_pos())
                    && (resp.dragged() || resp.is_pointer_button_down_on())
                {
                    // auto-scroll when dragging past the edges
                    if p.y < rect.top() {
                        self.ed.view.scroll_by((p.y - rect.top()).max(-40.0));
                        ctx.request_repaint();
                    } else if p.y > rect.bottom() {
                        self.ed.view.scroll_by((p.y - rect.bottom()).min(40.0));
                        ctx.request_repaint();
                    }
                    with_shaper(parley, |sh| {
                        if let Some(pos) = self.hit_screen(p, rect.top(), sh, &*images) {
                            let (a, b) = self.unit_range(pos, d.unit, sh, &*images);
                            let (s0, s1) = d.anchor;
                            let sel = if pos.key() < s0.key() {
                                Selection::single(s1, a)
                            } else if d.unit == Unit::Char {
                                Selection::single(s0, pos)
                            } else {
                                Selection::single(s0, b)
                            };
                            if &sel != self.ed.session.selection() {
                                self.ed.set_selection(sel);
                                out.edited = true;
                            }
                        }
                    });
                }
            } else {
                self.drag = None;
                self.ed.reveal = true;
                out.edited = true;
            }
        }

        if self.ed.sync_composition() {
            self.blink_from = now;
            follow = true;
        }
        if self
            .ed
            .session
            .composition()
            .is_some_and(|c| c.phase == ImePhase::Ending)
        {
            // the frame after the IME cleared its preedit decides: commit or final cancel
            ctx.request_repaint();
        }
        if out.edited {
            self.ed.refresh_focus();
            self.blink_from = now;
        }
        if follow || std::mem::take(&mut self.find_reveal) {
            let typewriter = self.focus_look.typewriter;
            with_shaper(parley, |sh| {
                if typewriter {
                    self.ed.center_caret(vh, sh, &*images)
                } else {
                    self.ed.scroll_to_caret(vh, sh, &*images)
                }
            });
        }

        // keyboard scrolling, the scrollbar or a caret / find reveal in this frame took over
        self.smooth.follow(self.ed.view.source_anchor(), false);
        self.site_before_frame(&ctx);
        self.follow_section_dialect();
        // ---- layout of the viewport (+ half a screen of margin)
        let visible = {
            let view = &mut self.ed.view;
            let imgs: &TextureStore = images;
            parley.shaper.set_scale(ppp);
            view.frame(vh, vh * 0.5, &mut parley.shaper, imgs)
        };
        // (layout moves the anchor on once estimated heights become real)
        self.smooth.follow(self.ed.view.source_anchor(), true);
        // the available caret stops may have changed under the selection (a diagram or
        // formula became rendered, front matter collapsed): move it to the nearest stop
        // (not on a read-only surface without the focus: in Side by Side the session's selection
        // may be the source pane's, which need not sit on a rendered caret stop)
        let searching_selection = self.find_matches.as_ref().is_some_and(|(rev, matches, active)| {
            *rev == self.ed.session.revision().counter
                && active
                    .and_then(|i| matches.get(i))
                    .is_some_and(|r| *r == self.ed.session.selection().primary().range())
        });
        if !searching_selection
            && (focused || editable)
            && self.ed.session.composition().is_none()
            && with_shaper(parley, |sh| self.ed.fix_selection(sh, &*images))
        {
            self.ed.refresh_focus();
            ctx.request_repaint();
        }
        // pixel snap (issue #86): render at the scroll offset rounded to device pixels with item
        // origins on device pixels, so every line moves by whole pixels and neighbouring lines
        // never cross a pixel boundary on different frames; `tops` keep (unsnapped, snapped)
        // for things placed inside an item (the caret)
        let mut visible = visible;
        let scroll_y = self.ed.view.scroll_y();
        let mut tops = Vec::new();
        if snap {
            let shift = smooth_scroll::offset_shift(scroll_y, ppp);
            tops.reserve(visible.len());
            for v in &mut visible {
                let y = smooth_scroll::snap_top(v.y, shift, rect.top(), ppp);
                tops.push((v.y, y));
                v.y = y;
            }
        }
        if smooth_scroll::diag_enabled() {
            let mut f = smooth_scroll::frame_diag();
            f.scroll_y = scroll_y;
            f.total = self.ed.view.total_height();
        }
        out.painted = visible.len();
        out.laid_out = self.ed.view.laid_out.len();
        self.last_visible = visible.iter().map(|v| (self.item_key(v.idx), v.y)).collect();
        self.track_card_edit();
        self.ed.clear_recent_edits();
        self.last_left = left;
        self.last_top = rect.top();

        // ---- paint
        images.begin_frame();
        let mut requests = Vec::new();
        // a native block's ground and bar: one rectangle for all of its items, below all of them
        let bands = visible
            .iter()
            .map(|v| (pos2(left, rect.top() + v.y), v.layout.bands.as_slice()));
        for run in markise_layout::block::merged_bands(bands) {
            painter.rect(run.rect, run.radius, run.fill, run.stroke, egui::StrokeKind::Inside);
        }
        for v in &visible {
            let origin = pos2(left, rect.top() + v.y);
            paint_layout(&painter, ui, &v.layout, origin, images, &mut requests, parley);
        }
        for src in requests {
            images.request(&ctx, &src);
        }
        // (squiggles before focus-mode dimming: dimmed blocks dim their squiggles too)
        self.paint_spelling(&painter, &visible, pos2(left, rect.top()), parley, images);
        if self.focus_look.dim_others {
            self.dim_other_blocks(&painter, &visible, rect, theme);
        }
        // ---- code block tools (copy button, language field)
        {
            let imgs: &TextureStore = images;
            let mut sh = |f: &mut dyn FnMut(&mut dyn TextShaper, &dyn markise_layout::Images)| {
                with_shaper(parley, |s| f(s, imgs))
            };
            self.code_tools_ui(ui, &visible, rect, left, theme, focused, editable, &mut out, &mut sh);
            self.image_tools_ui(ui, &visible, rect, left, theme, imgs, &mut out);
            self.block_tools_ui(ui, &visible, rect, left, theme, &mut out);
            self.sections_ui(ui, &visible, rect, left, theme, &mut out);
            self.block_delete_ui(ui, &visible, rect, left, theme, &mut out);
            self.block_move_ui(ui, &visible, rect, left, theme, &mut out);
            self.fold_toggles_ui(ui, &visible, rect, left, theme, &mut out);
            self.practice_ui(ui, &visible, rect, left);
        }

        // ---- review comments: margin cards or bubble popovers (visible items only)
        self.comment_cards(ui, &visible, rect, left, col_w, theme);

        self.find_rects.clear();
        // Search rectangles use the same source-to-rendered mapping as selections and
        // touch only visible items. Hidden syntax has no invented rendered rectangle.
        if let Some((rev, matches, active)) = self.find_matches.clone()
            && rev == self.ed.session.revision().counter
        {
            let rects = with_shaper(parley, |sh| {
                let model = self.ed.view.model().clone();
                let mut out = Vec::new();
                for v in &visible {
                    let span = model.item_span(v.idx);
                    let begin = matches.partition_point(|r| r.end < span.start);
                    for (i, range) in matches
                        .iter()
                        .enumerate()
                        .skip(begin)
                        .take_while(|(_, r)| r.start <= span.end)
                    {
                        let mut g = self.ed.geometry(sh, &*images);
                        for r in g.selection_rects(v.idx, range.clone()) {
                            out.push((r.translate(vec2(left, rect.top() + v.y)), Some(i) == active));
                        }
                    }
                }
                out
            });
            for (r, active) in rects {
                self.find_rects.push(r);
                painter.rect_filled(
                    r,
                    0.0,
                    Color32::from_rgba_unmultiplied(
                        255,
                        if active { 145 } else { 220 },
                        40,
                        if active { 130 } else { 65 },
                    ),
                );
            }
        }
        // ---- selection and caret
        let sel = self.ed.session.selection().primary();
        // (a selection replaced by a composition is hidden until the commit)
        if !sel.is_caret() && self.ed.session.composition().is_none() {
            let range = sel.range();
            let fill = color(theme.chrome.selection_bg).gamma_multiply(0.55);
            // rectangles first: painting inside `fonts_mut` would deadlock on the context lock
            let rects = with_shaper(parley, |sh| {
                let model = self.ed.view.model().clone();
                let mut out = Vec::new();
                for v in &visible {
                    let span = model.item_span(v.idx);
                    if span.end < range.start || span.start > range.end {
                        continue;
                    }
                    let mut g = self.ed.geometry(sh, &*images);
                    for r in g.selection_rects(v.idx, range.clone()) {
                        out.push(r.translate(vec2(left, rect.top() + v.y)));
                    }
                }
                out
            });
            for r in rects {
                painter.rect_filled(r, 0.0, fill);
            }
        }
        self.access.overlay = None;
        if focused {
            let since = now - self.blink_from;
            let on = since >= BLINK_FOR || ((since / BLINK_HALF) as u64).is_multiple_of(2);
            let preedit = self.preedit_overlay(parley, &*images);
            let caret = with_shaper(parley, |sh| {
                self.ed
                    .preedit_caret_rect(sh, &*images)
                    .or_else(|| self.ed.caret_rect(sh, &*images))
            });
            self.caret_screen = None;
            if let Some(c) = caret {
                let y0 = c.min.y - scroll_y as f32;
                let y = y0 + smooth_scroll::shift_at(&tops, y0) + rect.top();
                let r = Rect::from_min_size(pos2(left + c.min.x - 0.75, y), vec2(1.5, c.height().max(4.0)));
                // a preedit no fragment shows (an empty paragraph or cell) is drawn at the caret
                let r = match &preedit {
                    Some(block) => {
                        self.access.overlay = Some((block.clone(), pos2(r.center().x, r.top())));
                        self.paint_preedit_overlay(&painter, ui, block, r, theme, parley)
                    }
                    None => r,
                };
                self.caret_screen = Some(r);
                // (nothing to type in a block being practiced: an answer has its own ring)
                let in_practice = self.ed.in_practice(self.ed.session.selection().primary().focus.offset);
                if on && !in_practice && r.intersects(rect) {
                    painter.rect_filled(r, 0.0, color(theme.text));
                }
                // IME: allowed while the surface has focus; the candidate window follows the
                // caret, inside the preedit while composing (ADR 0005 §4.4)
                let interrupt = std::mem::take(&mut self.ime_interrupt);
                ctx.output_mut(|o| {
                    o.ime = Some(egui::output::IMEOutput {
                        purpose: Default::default(),
                        rect,
                        cursor_rect: r,
                        should_interrupt_composition: interrupt,
                    })
                });
            }
            if since < BLINK_FOR {
                let phase = BLINK_HALF - (since % BLINK_HALF);
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(phase.max(0.02)));
            }
        }
        // ---- accessibility: the document as text, caret and selection (ADR 0005 §4.5)
        let frame = access::AccessFrame {
            id,
            rect,
            left,
            col_w,
            visible: &visible,
            editable,
        };
        self.publish_access(ui, &frame, parley, &*images);
        // the I-beam only while the pointer is over the surface itself (not over the sidebar,
        // the toolbar or a window on top of it: `hovered` honours layers; issue #36)
        if resp.hovered() && !self.pointer_on_block_handle {
            ctx.set_cursor_icon(if self.pointer_on_block_control {
                CursorIcon::Default
            } else {
                CursorIcon::Text
            });
        }

        // ---- pointer: link / toggle hover
        if let Some(p) = resp.hover_pos()
            && let Some((hit_item, local, layout)) = hit(&visible, p, left, rect.top())
        {
            let link = layout.link_at(local).is_some() && (modifiers.command || !focused || self.ed.read_mode());
            let on_toggle = layout.toggle.is_some_and(|t| t.contains(local));
            let on_task = editable && task_box_hit(layout, local).is_some();
            if link || on_toggle || on_task {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            // a mark in a native view is a control like the block's buttons, not text
            if on_task && self.ed.view.native_item(hit_item).is_some() {
                ctx.set_cursor_icon(CursorIcon::Default);
            }
        }
        if resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
            && let Some((idx, local, layout)) = hit(&visible, p, left, rect.top())
        {
            if layout.toggle.is_some_and(|t| t.contains(local)) {
                self.ed.toggle_collapsible(idx);
                ctx.request_repaint();
            } else if (modifiers.command || self.ed.read_mode())
                && let Some(target) = layout.link_at(local).map(str::to_string)
            {
                if target.starts_with('#') {
                    if self.scroll_to_anchor(&target) {
                        ctx.request_repaint();
                    }
                } else {
                    out.link = Some(target);
                }
            }
        }
        if out.edited {
            // the reveal set of the new caret position is laid out next frame
            ctx.request_repaint();
        }

        // ---- review: context menu and the hover bar of suggestions (ADR 0012)
        if editable {
            self.review_ui(ui, &resp, rect, parley, images, &mut out);
        }

        // ---- scrollbar
        let total = self.drag_total.unwrap_or_else(|| self.ed.view.total_height()).max(1.0);
        if total > vh as f64 + 1.0 {
            let (thumb_h, _) = scrollbar::thumb_geometry(vh, total);
            let top = rect.top() + scrollbar::thumb_top(vh, total, self.ed.view.scroll_y());
            let thumb = Rect::from_min_size(pos2(bar.left() + 2.0, top), vec2(SCROLLBAR_W - 4.0, thumb_h));
            let c = color(theme.meta_text).gamma_multiply(if bar_resp.hovered() || bar_resp.dragged() {
                0.8
            } else {
                0.45
            });
            painter.rect_filled(thumb, CornerRadius::same(3), c);
        }
        if follow {
            out.input_ms = Some(started.elapsed().as_secs_f64() * 1e3);
        }
        out
    }

    /// Screen rectangle (last frame) of the visible item holding source offset `offset`:
    /// tests click into list items, paragraphs… through it.
    /// Focus mode (issue #290): covers every visible block but the caret's with the page colour
    /// (painting only: what accessibility clients read is unchanged).
    fn dim_other_blocks(
        &self,
        painter: &egui::Painter,
        visible: &[markise_layout::Visible],
        rect: Rect,
        theme: &Theme,
    ) {
        let model = self.ed.view.model();
        if model.items.is_empty() {
            return;
        }
        let caret = model.item_at_offset(self.ed.session.selection().primary().focus.offset);
        let veil = color(theme.page_bg).gamma_multiply(DIM_ALPHA);
        for v in visible.iter().filter(|v| v.idx != caret) {
            let top = rect.top() + v.y;
            let h = self.ed.view.height(v.idx);
            let r = Rect::from_min_max(pos2(rect.left(), top), pos2(rect.right(), top + h));
            painter.rect_filled(r.intersect(rect), 0.0, veil);
        }
    }

    /// Blocks drawn dimmed in the last frame's focus mode, by item index (tests).
    pub fn dimmed_items(&self) -> Vec<usize> {
        if !self.focus_look.dim_others {
            return Vec::new();
        }
        let model = self.ed.view.model();
        if model.items.is_empty() {
            return Vec::new();
        }
        let caret = model.item_at_offset(self.ed.session.selection().primary().focus.offset);
        self.shown()
            .into_iter()
            .map(|(i, _)| i)
            .filter(|i| *i != caret)
            .collect()
    }

    pub fn item_screen_rect(&self, offset: usize) -> Option<Rect> {
        let model = self.ed.view.model();
        let i = model.item_at_offset(offset);
        let &(_, y) = self.shown().iter().find(|(idx, _)| *idx == i)?;
        let l = self.ed.view.cache_peek(i)?;
        Some(Rect::from_min_size(
            pos2(self.last_left, self.last_top + y),
            vec2(self.ed.view.width(), l.height),
        ))
    }

    /// The document offset under screen point `p` (last frame's geometry; `None` outside the
    /// surface): where dropped files are inserted.
    pub fn offset_at_screen(
        &mut self,
        parley: &mut ParleyText,
        images: &dyn markise_layout::Images,
        p: Pos2,
    ) -> Option<usize> {
        let (_, r) = self.last_surface?;
        if !r.contains(p) {
            return None;
        }
        let top = self.last_top;
        with_shaper(parley, |sh| self.hit_screen(p, top, sh, images)).map(|d| d.offset)
    }

    /// The front-matter toggle or a Cmd/Ctrl-clicked link is under `p` (the press is not a
    /// caret placement).
    /// Sets how comments are shown (setting `markdown.commentDisplay`).
    pub fn set_comment_display(&mut self, d: markise_engine::settings::CommentDisplay) {
        self.comment_display = d;
    }

    /// Sets how review marks are shown (setting `markdown.commentView`, issue #88): the layout
    /// renders them accordingly (display only; the text is never changed).
    pub fn set_comment_view(&mut self, v: markise_engine::settings::CommentView) {
        use markise_engine::settings::CommentView as C;
        use markise_layout::ReviewView as R;
        if v == self.comment_view {
            return;
        }
        self.comment_view = v;
        self.ed.view.set_review_view(match v {
            C::All => R::All,
            C::Simple => R::Simple,
            C::Final => R::Final,
            C::Original => R::Original,
        });
        self.hover = None;
        self.popover = None;
    }

    /// The view is a clean preview of the text (No Markup / Original, issue #88): the rendered
    /// view is read-only, its hidden marks would make edits ambiguous.
    pub fn review_preview(&self) -> bool {
        use markise_engine::settings::CommentView as C;
        matches!(self.comment_view, C::Final | C::Original)
    }

    /// The comments of the visible items at the last frame, with their cards (tests).
    pub fn shown_comments(&self) -> &[ShownComment] {
        &self.comments
    }

    /// The comment gutter was reserved at the last frame (tests).
    pub fn comment_gutter(&self) -> bool {
        self.gutter
    }

    /// Test hook ("background settled", issue #42): the margin's "has comments" tracking has
    /// nothing due (it runs only in margin mode).
    #[doc(hidden)]
    pub fn comments_settled(&self) -> bool {
        self.comment_display != markise_engine::settings::CommentDisplay::Margin || self.comment_presence.settled()
    }

    /// A "has comments" evaluation is due or running (tests).
    pub fn comment_lookup_pending(&self) -> bool {
        self.comment_presence.pending()
    }

    /// Full "has comments" scans started and text bytes they read (tests: typing ordinary
    /// text must not scan).
    pub fn comment_scans(&self) -> (u64, u64) {
        (self.comment_presence.scans, self.comment_presence.scanned)
    }

    /// The content column's left edge and width at the last frame (screen points; tests).
    pub fn column(&self) -> (f32, f32) {
        (self.last_left, self.ed.view.width())
    }

    /// The suggestion hover bar's rectangle at the last frame, when shown (tests).
    pub fn hover_bar_rect(&self) -> Option<Rect> {
        self.hover.as_ref().and_then(|h| h.rect)
    }

    /// A bubbles-mode popover is open (tests).
    pub fn popover_open(&self) -> bool {
        self.comments.iter().any(|c| c.card.is_some()) && self.popover.is_some()
    }

    /// The text of the visible items at the last frame, item after item (tests).
    pub fn visible_text(&self) -> String {
        let mut out = String::new();
        for &(idx, _) in &self.shown() {
            if let Some(l) = self.ed.view.cache_peek(idx) {
                for p in &l.prims {
                    if let markise_layout::Prim::Text { text, .. } = p {
                        out.push_str(text.text());
                        out.push('\n');
                    }
                }
            }
        }
        out
    }

    /// The items shown at the last frame with their tops, at their current indices.
    /// The items painted in the last frame by source position ((start, ordinal among the items
    /// starting there), top relative to the surface): tests and measurements check that the
    /// content on screen does not move.
    pub fn painted(&self) -> &[((usize, usize), f32)] {
        &self.last_visible
    }

    fn shown(&self) -> Vec<(usize, f32)> {
        let m = self.ed.view.model();
        self.last_visible
            .iter()
            .filter_map(|&((start, nth), y)| {
                // moved by the edits since the frame (keys come before the pointer)
                let start = self.ed.map_recent(start)?;
                let i = m.items.partition_point_start(start) + nth;
                (i < m.items.len() && m.item_start(i) == start && !m.is_page(i)).then_some((i, y))
            })
            .collect()
    }

    /// Item `i` by source position: its start and its ordinal among the items starting there
    /// (segments of a large block), stable while a paged model materializes or evicts pages.
    fn item_key(&self, i: usize) -> (usize, usize) {
        let m = self.ed.view.model();
        let start = m.item_start(i);
        (start, i - m.items.partition_point_start(start).min(i))
    }

    /// The item whose [`Self::item_key`] is `key`, if it is still in the model.
    fn item_by_key(&self, key: (usize, usize)) -> Option<usize> {
        let items = &self.ed.view.model().items;
        let i = items.partition_point_start(key.0) + key.1;
        (i < items.len() && self.item_key(i) == key).then_some(i)
    }

    /// The shown comment whose bubble or card is under screen point `p`.
    fn comment_at(&self, p: Pos2) -> Option<usize> {
        self.comments
            .iter()
            .position(|c| (!c.revealed && c.glyph.expand(2.0).contains(p)) || c.card.is_some_and(|r| r.contains(p)))
    }

    /// Opens comment `i` for editing in its card (issue #87; the caret goes after it);
    /// `pin`: its popover stays open. On a read-only surface the caret goes after the comment.
    fn open_comment(&mut self, i: usize, pin: bool) {
        let Some(c) = self.comments.get(i).cloned() else { return };
        if self.editable {
            self.start_card_edit(c.source.start, Some(&c.text), false);
        } else {
            // read-only (Side by Side): the caret goes to the end of its text, where the
            // source pane shows it for editing
            self.ed.set_selection(Selection::caret(c.content.end));
            self.ed.refresh_focus();
            self.refocus = true;
        }
        if pin {
            self.popover = Some(Popover {
                key: c.source.start,
                since: 0.0,
                pinned: true,
            });
        }
    }

    /// Lays out and paints the comment cards of the visible items: in the right margin when it
    /// is wide enough and the setting says so, else as a popover over the hovered (or pinned)
    /// bubble. Only visible items are looked at; card text is shaped only for cards shown.
    fn comment_cards(
        &mut self,
        ui: &mut Ui,
        visible: &[markise_layout::Visible],
        rect: Rect,
        left: f32,
        col_w: f32,
        theme: &Theme,
    ) {
        let model = self.ed.view.model().clone();
        let mut shown = Vec::new();
        for v in visible {
            let base = model.item_start(v.idx);
            for c in &v.layout.comments {
                shown.push(ShownComment {
                    glyph: c.rect.translate(vec2(left, rect.top() + v.y)),
                    source: base + c.source.start as usize..base + c.source.end as usize,
                    content: base + c.content.start as usize..base + c.content.end as usize,
                    text: c.text.clone(),
                    revealed: c.revealed,
                    card: None,
                });
            }
        }
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        // issue #91: cards and popovers go only where the surface is actually on screen (not
        // past the window's or the parent's clip edge, not over the scrollbar), and margin
        // cards only into the real room right of the content column (the reserved gutter plus
        // any centring slack; a glyph further right, e.g. in a wide table, counts too)
        let vis = comment_place::visible_area(rect, SCROLLBAR_W, ui.clip_rect(), ctx.content_rect());
        let col_right = shown.iter().map(|c| c.glyph.right()).fold(left + col_w, f32::max);
        // cards only beside a reserved gutter (and only if it is on screen); else bubbles
        let slot = self
            .gutter
            .then(|| comment_place::margin_column(vis, col_right))
            .flatten();
        let use_margin = slot.is_some();
        let look = CardLook::new(theme, &ctx);
        let painter = ui.painter_at(vis);
        let mut clicked = None;
        // the card editor's keys come out of the input before anything reads them (issue #87)
        if let Some(f) = self.card_edit_keys(&ctx) {
            self.finish_card_edit(f, true);
            ctx.request_repaint();
        }
        let mut finish = None;
        let mut edited_drawn = false;
        if let Some((x, w)) = slot {
            self.popover = None;
            let mut next_y = rect.top();
            for (i, c) in shown.iter_mut().enumerate() {
                // nothing is shaped for a card that would start below the viewport; the stack
                // only grows downwards, so the rest would too
                let y = (c.glyph.top() - 4.0).max(next_y);
                if y > vis.bottom() {
                    break;
                }
                let editing = self.editing(c.source.start);
                let card = if editing {
                    let (card, f) = self.card_editor(ui, &look, pos2(x, y), w, vis);
                    edited_drawn = true;
                    finish = finish.or(f);
                    card
                } else {
                    let galley = look.galley(&ctx, &c.text, w);
                    let card = Rect::from_min_size(pos2(x, y), look.size(&galley, w));
                    look.paint(&painter, card, galley);
                    card
                };
                next_y = card.bottom() + 6.0;
                // the connector from the bubble's line to its card, in the margin only (it never
                // crosses text), starting with a dot at the column edge
                let from = pos2(col_right + 6.0, c.glyph.center().y);
                let to = pos2(card.left(), card.top() + 12.0);
                let line = Stroke::new(1.0, look.accent.gamma_multiply(0.5));
                painter.circle_filled(from, 2.0, look.accent.gamma_multiply(0.7));
                painter.line_segment([from, to], line);
                if !editing {
                    let r = ui.interact(
                        card,
                        ui.scope_id().with(("markise-comment-card", c.source.start)),
                        Sense::click(),
                    );
                    let r = r.on_hover_cursor(CursorIcon::PointingHand);
                    if r.clicked() {
                        clicked = Some(i);
                    }
                }
                c.card = Some(card);
            }
        } else {
            // bubbles: a popover over the hovered (after a short rest) or pinned bubble; the
            // comment being edited keeps its popover open
            let pointer = ctx.input(|i| i.pointer.hover_pos());
            if let Some(e) = &self.card_edit {
                self.popover = Some(Popover {
                    key: e.key,
                    since: 0.0,
                    pinned: true,
                });
            } else if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.popover = None;
            }
            let over_card = |p: Pos2| {
                self.comments
                    .iter()
                    .any(|c| c.card.is_some_and(|r| r.expand(4.0).contains(p)))
            };
            let hovered = pointer.and_then(|p| {
                shown
                    .iter()
                    .find(|c| !c.revealed && c.glyph.expand(2.0).contains(p))
                    .map(|c| c.source.start)
            });
            let simple = self.comment_view != markise_engine::settings::CommentView::All;
            match (hovered, self.popover) {
                _ if self.card_edit.is_some() => {}
                // Simple (issue #88): no popover on hover, only a clicked (pinned) one
                _ if simple && !self.popover.is_some_and(|p| p.pinned) => self.popover = None,
                (Some(k), Some(pop)) if simple && pop.key != k => {}
                (None, Some(_)) if simple => {}
                (Some(k), Some(pop)) if pop.key == k => {}
                (Some(k), Some(pop)) if pop.pinned && pop.key != k => {
                    self.popover = Some(Popover {
                        key: k,
                        since: now,
                        pinned: false,
                    })
                }
                (Some(k), _) => {
                    self.popover = Some(Popover {
                        key: k,
                        since: now,
                        pinned: false,
                    })
                }
                (None, Some(pop)) if !pop.pinned && !pointer.is_some_and(over_card) => self.popover = None,
                _ => {}
            }
            if let Some(pop) = self.popover
                && let Some(i) = shown.iter().position(|c| c.source.start == pop.key)
            {
                let wait = POPOVER_DELAY - (now - pop.since);
                if pop.pinned || wait <= 0.0 {
                    let c = &shown[i];
                    let w = comment_place::popover_width(vis);
                    let editing = self.editing(c.source.start);
                    if editing {
                        // the editor's height is known only once drawn: placed with the size
                        // of its last frame (first frame: one line)
                        let est = self.card_edit_size.unwrap_or(vec2(w, CARD_ICON + 2.0 * CARD_PAD + 8.0));
                        let at = comment_place::popover_pos(c.glyph, est, vis);
                        let area = egui::Area::new(egui::Id::unique(("markise-comment-popover-edit", pop.key)))
                            .order(egui::Order::Foreground)
                            .constrain_to(vis)
                            .fixed_pos(at)
                            .show(&ctx, |ui| self.card_editor(ui, &look, ui.max_rect().min, w, vis));
                        let (card, f) = area.inner;
                        self.card_edit_size = Some(card.size());
                        edited_drawn = true;
                        finish = finish.or(f);
                        shown[i].card = Some(card);
                    } else {
                        let galley = look.galley(&ctx, &c.text, w);
                        let size = look.size(&galley, w);
                        // below the bubble, flipped left / up near the visible area's edges
                        let at = comment_place::popover_pos(c.glyph, size, vis);
                        let area = egui::Area::new(egui::Id::unique(("markise-comment-popover", pop.key)))
                            .order(egui::Order::Foreground)
                            .constrain_to(vis)
                            .fixed_pos(at)
                            .show(&ctx, |ui| {
                                let (r, resp) = ui.allocate_exact_size(size, Sense::click());
                                look.paint(ui.painter(), r, galley);
                                resp.on_hover_cursor(CursorIcon::PointingHand)
                            });
                        if area.inner.clicked() {
                            clicked = Some(i);
                        }
                        shown[i].card = Some(area.response.rect);
                    }
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait.max(0.01)));
                }
            }
        }
        self.comments = shown;
        if let Some(f) = finish {
            // the field lost the focus to a click elsewhere: that click placed its own caret
            self.finish_card_edit(f, false);
            ctx.request_repaint();
        } else if self.card_edit.is_some() && !edited_drawn && self.card_edit_unseen() {
            ctx.request_repaint();
        }
        if let Some(i) = clicked {
            self.open_comment(i, !use_margin);
            ctx.request_repaint();
        }
    }

    fn on_toggle_or_link(&self, p: Pos2, top: f32, m: egui::Modifiers) -> bool {
        for &(idx, y) in &self.shown() {
            let Some(l) = self.ed.view.cache_peek(idx) else {
                continue;
            };
            let local = pos2(p.x - self.last_left, p.y - top - y);
            if local.y < 0.0 || local.y >= l.height {
                continue;
            }
            let links = m.command || self.ed.read_mode();
            return l.toggle.is_some_and(|t| t.contains(local)) || (links && l.link_at(local).is_some());
        }
        false
    }

    /// The task checkbox under screen point `p` (last frame's geometry): the visible item and
    /// the box's list item ordinal ([`BlockLayout::tasks`]).
    fn task_box_at(&self, p: Pos2, top: f32) -> Option<(usize, u16)> {
        for &(idx, y) in &self.shown() {
            let Some(l) = self.ed.view.cache_peek(idx) else {
                continue;
            };
            let local = pos2(p.x - self.last_left, p.y - top - y);
            if local.y < 0.0 || local.y >= l.height {
                continue;
            }
            return task_box_hit(l, local).map(|li| (idx, li));
        }
        None
    }

    /// What the full-window view would show for screen point `p`: a rendered diagram (not its
    /// row of controls) or a loaded image.
    fn view_target_at(&self, p: Pos2, top: f32, images: &dyn markise_layout::Images) -> Option<ViewTarget> {
        for &(idx, y) in &self.shown() {
            let Some(l) = self.ed.view.cache_peek(idx) else {
                continue;
            };
            let local = pos2(p.x - self.last_left, p.y - top - y);
            if local.y < 0.0 || local.y >= l.height {
                continue;
            }
            if let Some(row) = l.diagram_controls {
                return (local.y < row.top())
                    .then(|| self.ed.view.diagram_scene(idx))
                    .flatten()
                    .map(ViewTarget::Diagram);
            }
            return l.prims.iter().find_map(|prim| match prim {
                markise_layout::Prim::Image { rect, src, .. } if rect.contains(local) => loaded_image(images, src),
                _ => None,
            });
        }
        None
    }

    /// Toggles the task box of list item `li` (ordinal among the enclosing list items, 0 =
    /// outermost) of visible item `idx` as one undo step ("Toggle Task Status"); the selection
    /// is kept as it was (the box is not a caret stop, spec 02 §9).
    fn toggle_task(&mut self, idx: usize, li: u16) -> bool {
        if self.ed.view.native_item(idx).is_some() {
            let at = self.ed.view.model().item_start(idx);
            return self.ed.press_answer_mark(at);
        }
        let leaf = self.ed.view.model().item_span(idx).start;
        // that list item's own start: inside it but before any nested list, so the planner's
        // "deepest task item" is exactly this one
        let Some(start) = self
            .ed
            .session
            .doc()
            .containers_at(leaf)
            .into_iter()
            .filter(|c| matches!(c.kind, ContainerKind::ListItem { .. }))
            .nth(li as usize)
            .filter(|c| matches!(c.kind, ContainerKind::ListItem { task: Some(_), .. }))
            .map(|c| c.span.start)
        else {
            return false;
        };
        self.ed
            .edit(|s| {
                s.transact("Toggle Task Status", TxKind::Structural, |tx| {
                    let keep = tx.selection().clone();
                    tx.set_selection(Selection::caret(start));
                    let plan = tx.plan(planners::TOGGLE_TASK, Params::new())?;
                    tx.apply_plan(plan)?;
                    // `[ ]` / `[x]` / `[X]` have the same length: offsets are unchanged
                    tx.set_selection(keep);
                    Ok(())
                })
            })
            .is_ok()
    }

    /// The document position under screen point `p` (last frame's geometry).
    /// The document's context menu (Add Comment, Accept / Reject, Delete Comment, Accept /
    /// Reject All; a right click outside the selection moves the caret there first) and the
    /// Accept / Reject bar over a hovered suggestion.
    fn review_ui(
        &mut self,
        ui: &mut Ui,
        resp: &egui::Response,
        rect: Rect,
        parley: &mut ParleyText,
        images: &TextureStore,
        out: &mut ViewerOutput,
    ) {
        let ctx = ui.ctx().clone();
        if resp.secondary_clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let pos = with_shaper(parley, |sh| self.hit_screen(p, rect.top(), sh, images));
            let rev = self.ed.session.revision().counter;
            self.spelling.aim(rev, pos.map(|p| p.offset));
            if let Some(pos) = pos {
                let sel = self.ed.session.selection().primary();
                let r = sel.range();
                if sel.is_caret() || pos.offset < r.start || pos.offset > r.end {
                    self.ed.set_selection(Selection::single(pos, pos));
                    self.ed.refresh_focus();
                }
            }
            resp.request_focus();
        }
        let mut chosen = None;
        let mut spell = None;
        resp.context_menu(|ui| {
            spell = self.spelling_menu(ui);
            let enabled = |id: &str| self.command_enabled(id);
            // outside a table: Insert Table… (issue #164); in one: the Table submenu (it has it)
            if !enabled("table.addRowBelow")
                && enabled("table.insert")
                && let Some(spec) = self.ed.registry.get("table.insert")
            {
                if ui.button(spec.desc.label).clicked() {
                    chosen = Some(spec.desc.id);
                    ui.close();
                }
                ui.separator();
            }
            if enabled("table.addRowBelow") {
                ui.menu_button("Table", |ui| {
                    for e in crate::menu::TABLE_COMMANDS {
                        let Some(id) = e else {
                            ui.separator();
                            continue;
                        };
                        let Some(spec) = self.ed.registry.get(id) else { continue };
                        if ui
                            .add_enabled(enabled(id), egui::Button::new(spec.desc.label))
                            .clicked()
                        {
                            chosen = Some(spec.desc.id);
                            ui.close();
                        }
                    }
                });
                ui.separator();
            }
            for e in CONTEXT_COMMANDS {
                match e {
                    None => {
                        ui.separator();
                    }
                    Some(id) => {
                        let Some(spec) = self.ed.registry.get(id) else { continue };
                        let mut b = egui::Button::new(spec.desc.label);
                        if let Some(c) = self.keymap.shown_chord_of(id) {
                            b = b.shortcut_text(crate::menu::shortcut_text(c, self.platform));
                        }
                        if ui.add_enabled(enabled(id), b).clicked() {
                            chosen = Some(spec.desc.id);
                            ui.close();
                        }
                    }
                }
            }
        });
        match spell {
            Some((f, crate::spelling::Choice::Replace(with))) => {
                if self.replace_word(&f, with, parley, images, rect.height()) {
                    out.edited = true;
                }
            }
            Some((f, _)) => {
                self.spelling.forget_word(&f.word);
                self.source_spelling.forget_word(&f.word);
            }
            None => {}
        }
        if let Some(id) = chosen {
            if ASKING_COMMANDS.contains(&id) {
                self.app_command = Some(id);
            } else {
                out.review = Some((id, None));
            }
        }
        // hover bar: any edit hides it (review round 5: never act on an obsolete or a
        // different mark); it comes back with fresh data on the next pointer move over a mark
        let counter = self.ed.session.revision().counter;
        if self.hover.as_ref().is_some_and(|h| h.counter != counter) {
            self.hover = None;
        }
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let on_bar = self
            .hover
            .as_ref()
            .and_then(|h| h.rect)
            .zip(pointer)
            .is_some_and(|(r, p)| r.expand(6.0).contains(p));
        // looked up again only when the pointer moved or the text changed
        let key = pointer.map(|p| (p, self.ed.session.revision().counter));
        let moved = key != self.hover_key;
        self.hover_key = key;
        if !on_bar && moved {
            let idle = self.drag.is_none() && !ui.input(|i| i.pointer.any_down());
            let found = match pointer {
                Some(p) if idle && resp.hovered() => {
                    let pos = with_shaper(parley, |sh| self.hit_screen(p, rect.top(), sh, images));
                    pos.and_then(|pos| self.suggestion_at(pos.offset)).map(|m| (m, p))
                }
                _ => None,
            };
            match found {
                Some((m, p)) => {
                    if self.hover.as_ref().is_none_or(|h| h.mark != m) {
                        self.hover = Some(HoverBar {
                            mark: m,
                            counter: self.ed.session.revision().counter,
                            anchor: pos2(p.x - 24.0, p.y - 40.0),
                            rect: None,
                        });
                    }
                }
                None => self.hover = None,
            }
        }
        if let Some(h) = self.hover.as_mut() {
            let at = h.mark.content.start;
            let area = egui::Area::new(egui::Id::unique("markise-review-hover"))
                .order(egui::Order::Foreground)
                .fixed_pos(h.anchor)
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style()).inner_margin(4.0).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if ui.button("Accept").on_hover_text("Accept this suggestion").clicked() {
                                out.review = Some(("review.accept", Some(at)));
                            }
                            if ui.button("Reject").on_hover_text("Reject this suggestion").clicked() {
                                out.review = Some(("review.reject", Some(at)));
                            }
                        });
                    });
                });
            h.rect = Some(area.response.rect);
            if out.review.is_some() {
                self.hover = None;
            }
        }
    }

    /// Squiggles under the flagged words of the visible items (ADR 0028 §4); `origin`: the
    /// column's left edge and the surface's top.
    fn paint_spelling(
        &mut self,
        painter: &egui::Painter,
        visible: &[markise_layout::Visible],
        origin: Pos2,
        parley: &mut ParleyText,
        images: &TextureStore,
    ) {
        let sel = self.ed.session.selection().primary();
        let caret = sel.is_caret().then_some(sel.focus.offset);
        self.spelling.begin_frame(self.ed.session.revision().counter, caret);
        if !self.spelling.is_on() {
            return;
        }
        let started = std::time::Instant::now();
        self.paint_spelling_on(painter, visible, origin, parley, images);
        self.spelling.add_cost(started.elapsed());
    }

    /// [`DocViewer::paint_spelling`] with spelling on.
    fn paint_spelling_on(
        &mut self,
        painter: &egui::Painter,
        visible: &[markise_layout::Visible],
        origin: Pos2,
        parley: &mut ParleyText,
        images: &TextureStore,
    ) {
        let model = self.ed.view.model().clone();
        let doc = self.ed.session.doc();
        let lang = doc.language().unwrap_or_default();
        let mut flagged = Vec::new();
        let t0 = std::time::Instant::now();
        for v in visible {
            // a segment of a huge block: only its own lines or rows
            let span = model.item_shown_span(v.idx);
            let text = self.ed.session.text();
            for f in self.spelling.item(doc, text, v.idx, span.start..span.end, &lang) {
                flagged.push((v.idx, v.y, f.range));
            }
        }
        self.spelling.add_lookup_cost(t0.elapsed());
        if flagged.is_empty() {
            return;
        }
        let spans = with_shaper(parley, |sh| {
            let mut g = self.ed.geometry(sh, images);
            let mut out = Vec::new();
            for (idx, y, r) in flagged {
                let d = vec2(origin.x, origin.y + y);
                out.extend(g.ink_spans(idx, r).into_iter().map(|sp| sp.translate(d)));
            }
            out
        });
        for sp in &spans {
            self.spelling.paint(painter, sp);
        }
    }

    /// Replaces the flagged word `f` with `with` as one undo step.
    fn replace_word(
        &mut self,
        f: &crate::spelling::Flagged,
        with: String,
        parley: &mut ParleyText,
        images: &TextureStore,
        vh: f32,
    ) -> bool {
        if !crate::spelling::still_there(self.ed.session.text(), f) {
            return false;
        }
        let sel = Selection::single(DocPos::new(f.range.start), DocPos::new(f.range.end));
        self.ed.set_selection(sel);
        self.ed.session.close_typing();
        // the menu took the keyboard: give it back to the document
        self.request_refocus();
        let ok = with_shaper(parley, |sh| {
            self.exec("edit.insertText", &Params::text("text", with), sh, images, vh)
        });
        // the correction is its own undo step: typing after it starts a new one
        self.ed.session.close_typing();
        ok
    }

    /// The spelling part of the right-click menu, if the click was on a flagged word.
    fn spelling_menu(&self, ui: &mut Ui) -> Option<(crate::spelling::Flagged, crate::spelling::Choice)> {
        let rev = self.ed.session.revision().counter;
        let (sp, f) = self.spelling.target(rev)?;
        let lang = self.ed.session.doc().language().unwrap_or_default();
        let c = crate::spelling::menu_items(ui, &sp, &lang, &f.word);
        ui.separator();
        if c.is_some() {
            ui.close();
        }
        if let Some(c) = &c
            && crate::spelling::apply_word_choice(&sp, &f.word, c)
        {
            ui.ctx().request_repaint();
        }
        c.map(|c| (f, c))
    }

    /// The suggestion whose source contains `offset` (cached per revision and offset).
    fn suggestion_at(&mut self, offset: usize) -> Option<markise_doc::review::ReviewMark> {
        let counter = self.ed.session.revision().counter;
        if let Some((c, o, m)) = &self.hover_cache
            && *c == counter
            && *o == offset
        {
            return m.clone();
        }
        let m = markise_doc::review::mark_at(self.ed.session.doc(), offset, |k| k.is_suggestion());
        self.hover_cache = Some((counter, offset, m.clone()));
        m
    }

    fn hit_screen(
        &mut self,
        p: Pos2,
        top: f32,
        sh: &mut dyn TextShaper,
        images: &dyn markise_layout::Images,
    ) -> Option<DocPos> {
        let shown = self.shown();
        let (&(first, fy), &(last, _)) = (shown.first()?, shown.last()?);
        let mut target = None;
        for &(idx, y) in &self.shown() {
            // the room above an item that is its own (the first section's number) is the item's
            if p.y >= top + y - self.ed.view.room_above(idx) {
                target = Some((idx, y));
            }
        }
        let (idx, y) = target.unwrap_or((first, fy));
        let _ = last;
        let local = pos2(p.x - self.last_left, p.y - top - y);
        let mut g = self.ed.geometry(sh, images);
        g.hit(idx, local)
    }

    /// The range of `unit` at `pos` (a caret for chars).
    fn unit_range(
        &mut self,
        pos: DocPos,
        unit: Unit,
        sh: &mut dyn TextShaper,
        images: &dyn markise_layout::Images,
    ) -> (DocPos, DocPos) {
        let mut g = self.ed.geometry(sh, images);
        match unit {
            Unit::Char => (pos, pos),
            Unit::Word => {
                let b = g.horizontal(pos, true, true);
                let a = g.horizontal(b, false, true);
                if a.key() <= pos.key() && pos.key() <= b.key() {
                    (a, b)
                } else {
                    (pos, pos)
                }
            }
            Unit::Block => match g.item_pos(pos) {
                Some((i, _)) => {
                    let l = g.view.layout(i, g.shaper, g.images);
                    let start = g.view.model().item_start(i);
                    let at = |p: Option<markise_layout::caret::ItemPos>| {
                        p.map(|p| DocPos::new(start + p.rel as usize)).unwrap_or(pos)
                    };
                    (
                        at(markise_layout::caret::edge_stop(&l, false)),
                        at(markise_layout::caret::edge_stop(&l, true)),
                    )
                }
                None => (pos, pos),
            },
        }
    }

    /// IME routing of one input event (ADR 0005 §4.4); `true` when the composition took it.
    /// A commit ends the composition with its target selected and is then typed as usual.
    fn ime_takes(&mut self, e: &Event, editable: bool) -> bool {
        let s = &mut self.ed.session;
        match e {
            Event::Ime(egui::ImeEvent::Preedit {
                text,
                active_range_chars,
            }) => {
                if editable {
                    s.ime_preedit(text, active_range_chars.clone());
                }
                true
            }
            Event::Ime(egui::ImeEvent::Commit(_)) => {
                s.ime_commit();
                false
            }
            // the platform IME never lets egui deliver the keys it consumes: a delivered key or
            // text is the app's, and ends a composition the platform left without telling us
            Event::Key { pressed: true, .. } | Event::Text(_) => {
                s.ime_key_input();
                false
            }
            _ => false,
        }
    }

    /// The preedit shaped for drawing at the caret, when no fragment shows it (an empty
    /// paragraph, table cell or the virtual paragraph).
    fn preedit_overlay(
        &mut self,
        parley: &mut ParleyText,
        images: &dyn markise_layout::Images,
    ) -> Option<Arc<dyn markise_layout::TextBlock>> {
        let preedit = self.ed.session.composition()?.preedit.clone();
        if preedit.is_empty() {
            return None;
        }
        let theme = self.ed.view.theme().clone();
        with_shaper(parley, |sh| {
            if self.ed.preedit_caret_rect(sh, images).is_some() {
                return None;
            }
            let mut st = markise_layout::TextStyle::new(
                theme.font_size,
                theme.line_px(),
                markise_layout::FontRole::Body,
                color(theme.text),
            );
            st.underline = true;
            Some(sh.shape(&markise_layout::StyledText::single(preedit, st), None))
        })
    }

    /// Draws `block` (the preedit) from the caret `at` on the page background; returns the
    /// caret after it.
    fn paint_preedit_overlay(
        &self,
        painter: &egui::Painter,
        ui: &Ui,
        block: &Arc<dyn markise_layout::TextBlock>,
        at: Rect,
        theme: &Theme,
        parley: &mut ParleyText,
    ) -> Rect {
        let origin = pos2(at.center().x, at.top());
        let caret = block.caret_rect(markise_layout::text::LocalPos::down(self.preedit_caret_byte()));
        let bg = Rect::from_min_size(origin, block.size());
        painter.rect_filled(bg, 0.0, color(theme.page_bg));
        paint_text_block(painter, ui, block, origin, parley);
        at.translate(vec2(caret.min.x, 0.0))
    }

    fn preedit_caret_byte(&self) -> usize {
        self.ed.session.composition().map_or(0, |c| c.caret())
    }

    /// One input event; returns `true` when it ran a command.
    /// `/` on a free line with a package that has something to offer (ADR 0022), or a document with
    /// sections, which needs no package for a new one (ADR 0026).
    fn opens_block_library(&self, e: &Event) -> bool {
        matches!(e, Event::Text(t) if t == "/")
            && (self.block_index.as_ref().is_some_and(|i| !i.presets().is_empty()) || self.ed.view.sections_on())
            && self.ed.on_free_line()
    }

    /// Text for the document after the library closed with it (ADR 0022): it was typed for here.
    pub fn type_after_library(&mut self, text: String) {
        self.typed_for_library = Some(text);
    }

    fn handle_event(
        &mut self,
        e: Event,
        sh: &mut dyn TextShaper,
        images: &dyn markise_layout::Images,
        editable: bool,
        vh: f32,
    ) -> bool {
        // Read types nothing, and these work the block being practiced at the caret (ADR 0024)
        if self.ed.read_mode() {
            match &e {
                Event::Text(t) if t == " " => return self.ed.practice_space(),
                Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.is_none() => return self.ed.practice_enter(),
                _ => {}
            }
        }
        match e {
            Event::Text(t) if editable && !t.is_empty() && !t.chars().any(char::is_control) => {
                self.exec("edit.insertText", &Params::text("text", t), sh, images, vh)
            }
            Event::Ime(egui::ImeEvent::Commit(t)) if editable && !t.is_empty() => {
                // an IME commit is one transaction with boundaries before and after (§4.2)
                self.ed.session.close_typing();
                let r = self.exec("edit.insertText", &Params::text("text", t), sh, images, vh);
                self.ed.session.close_typing();
                r
            }
            Event::Paste(t) if editable && !t.is_empty() => {
                // a paste is its own undo step (spec 02 §11); plain source text (M2e adds
                // HTML conversion and clipping)
                self.ed.session.close_typing();
                let r = self.exec("edit.insertText", &Params::text("text", t), sh, images, vh);
                self.ed.session.close_typing();
                r
            }
            Event::Copy | Event::Cut => {
                let r = self.ed.session.selection().primary().range();
                if !r.is_empty() {
                    // copied after the shaper closure (the context is locked inside it); in a
                    // clean review view what is shown (issue #88: accepted / rejected text)
                    let shown = match self.comment_view {
                        // what is hidden stays hidden here too (ADR 0024)
                        _ if self.ed.view.practice_on() => self.ed.practice_copy(r),
                        markise_engine::settings::CommentView::Final => {
                            markise_doc::review::visible_text(self.ed.session.doc(), r, true)
                        }
                        markise_engine::settings::CommentView::Original => {
                            markise_doc::review::visible_text(self.ed.session.doc(), r, false)
                        }
                        _ => self.ed.session.text()[r].to_string(),
                    };
                    self.pending_copy = Some(shown);
                    if matches!(e, Event::Cut) && editable {
                        self.ed.session.close_typing();
                        return self.exec("edit.deleteBackward", &Params::new(), sh, images, vh);
                    }
                }
                false
            }
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                let Some(chord) = chord_of(key, modifiers, self.platform) else {
                    return false;
                };
                let ids: Vec<&'static str> = self.keymap.lookup(&chord).to_vec();
                for id in ids {
                    let Some(spec) = self.ed.registry.get(id) else { continue };
                    if matches!(spec.run, markise_engine::editor::command::Run::Host) {
                        continue; // file / view commands: the app handles them
                    }
                    if !editable && matches!(spec.desc.effect, markise_doc::Effect::Mutates { .. }) {
                        continue;
                    }
                    if !self.command_enabled(id) {
                        if id == "review.addComment" {
                            // the shortcut says why instead of doing nothing (issue #90)
                            self.notice = Some(self.add_comment_refusal());
                        }
                        continue;
                    }
                    if ASKING_COMMANDS.contains(&id) {
                        self.app_command = Some(spec.desc.id);
                        return true;
                    }
                    return self.exec(id, &Params::new(), sh, images, vh);
                }
                false
            }
            _ => false,
        }
    }

    fn exec(
        &mut self,
        id: &str,
        params: &Params,
        sh: &mut dyn TextShaper,
        images: &dyn markise_layout::Images,
        vh: f32,
    ) -> bool {
        let r = self.ed.execute(id, params, sh, images, vh);
        // each command sees the reveal state of the previous one's caret
        self.ed.refresh_focus();
        self.after_command(id, &r);
        r.is_ok() || matches!(r, Err(markise_engine::editor::command::CommandError::Disabled(_)))
    }
}

/// The view target of an image that loaded (a failed or pending one offers no view).
pub(crate) fn loaded_image(images: &dyn markise_layout::Images, src: &str) -> Option<ViewTarget> {
    match images.state(src) {
        markise_layout::block::ImageState::Ready { size } => Some(ViewTarget::Image {
            src: src.to_string(),
            size,
        }),
        _ => None,
    }
}

/// Runs `f` with the document text's shaper.
pub(crate) fn with_shaper<R>(parley: &mut ParleyText, f: impl FnOnce(&mut dyn TextShaper) -> R) -> R {
    f(&mut parley.shaper)
}

/// The engine keymap's chord of an egui key press.
/// How a comment card looks (ADR 0012): a rounded card on the comment tint with a thin
/// accent border, a speech-bubble icon, the author (`@name:`) in bold, then the text as
/// written (plain, upright, wrapped, its line breaks kept).
struct CardLook {
    fill: Color32,
    accent: Color32,
    text: Color32,
    size: f32,
}

const CARD_PAD: f32 = 8.0;
const CARD_ICON: f32 = 18.0;

impl CardLook {
    fn new(theme: &Theme, ctx: &egui::Context) -> Self {
        let rc = theme.review_colors();
        let [pr, pg, pb, _] = theme.page_bg.0;
        let [tr, tg, tb, ta] = rc.comment_bg.0;
        // the comment tint over the page, opaque (the card hides what is under it); computed
        // on the straight (not premultiplied) theme colours
        let a = ta as f32 / 255.0 * 0.75;
        let mix = |p: u8, t: u8| (p as f32 * (1.0 - a) + t as f32 * a).round() as u8;
        let fill = Color32::from_rgb(mix(pr, tr), mix(pg, tg), mix(pb, tb));
        let _ = ctx;
        CardLook {
            fill,
            accent: color(theme.chrome.accent),
            text: color(theme.text),
            size: (theme.font_size * 0.82).clamp(11.0, 18.0),
        }
    }

    fn galley(&self, ctx: &egui::Context, text: &str, w: f32) -> Arc<egui::Galley> {
        let (author, body) = markise_doc::review::split_author(text);
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = (w - 2.0 * CARD_PAD - CARD_ICON).max(40.0);
        let body_fmt = egui::TextFormat {
            font_id: egui::FontId::proportional(self.size),
            color: self.text,
            ..Default::default()
        };
        if let Some(a) = author {
            let bold = egui::FontFamily::Name(markise_layout::FAMILY_BOLD.into());
            let has_bold = ctx.fonts(|f| f.families().contains(&bold));
            job.append(
                &format!("@{a}\n"),
                0.0,
                egui::TextFormat {
                    font_id: egui::FontId::new(self.size, if has_bold { bold } else { egui::FontFamily::Proportional }),
                    color: self.text,
                    ..Default::default()
                },
            );
        }
        // the author's prefix is shown above; the rest as written (keeps inner line breaks)
        let rest = if author.is_some() { body } else { text.trim() };
        job.append(if rest.is_empty() { "…" } else { rest }, 0.0, body_fmt);
        ctx.fonts_mut(|f| f.layout_job(job))
    }

    fn size(&self, galley: &egui::Galley, w: f32) -> Vec2 {
        let gw = galley.size().x + 2.0 * CARD_PAD + CARD_ICON;
        // at least 80 wide, unless the room itself is narrower (a tiny visible area)
        vec2(
            gw.min(w).max(80.0f32.min(w)),
            galley.size().y.max(CARD_ICON) + 2.0 * CARD_PAD,
        )
    }

    fn paint(&self, p: &egui::Painter, r: Rect, galley: Arc<egui::Galley>) {
        p.add(self.background(r, false));
        self.paint_icon(p, r);
        p.galley(r.min + vec2(CARD_PAD + CARD_ICON, CARD_PAD), galley, self.text);
    }

    /// The card's rounded background; `editing`: a stronger border (its text is a field).
    fn background(&self, r: Rect, editing: bool) -> Shape {
        let border = if editing {
            Stroke::new(1.5, self.accent)
        } else {
            Stroke::new(1.0, self.accent.gamma_multiply(0.35))
        };
        Shape::Rect(egui::epaint::RectShape::new(
            r,
            CornerRadius::same(6),
            self.fill,
            border,
            StrokeKind::Inside,
        ))
    }

    /// The small speech bubble in the card's top left corner.
    fn paint_icon(&self, p: &egui::Painter, r: Rect) {
        // a small speech bubble
        let o = r.min + vec2(CARD_PAD, CARD_PAD + 1.0);
        let b = Rect::from_min_size(o, vec2(12.0, 9.0));
        let stroke = Stroke::new(1.3, self.accent);
        p.rect_stroke(b, CornerRadius::same(2), stroke, StrokeKind::Middle);
        p.line_segment(
            [b.left_bottom() + vec2(3.0, 0.0), b.left_bottom() + vec2(2.5, 3.5)],
            stroke,
        );
        p.line_segment(
            [b.left_bottom() + vec2(2.5, 3.5), b.left_bottom() + vec2(6.0, 0.0)],
            stroke,
        );
    }
}

pub fn chord_of(key: egui::Key, modifiers: egui::Modifiers, platform: Platform) -> Option<Chord> {
    Some(Chord {
        ctrl: if platform == Platform::Mac {
            modifiers.ctrl
        } else {
            modifiers.ctrl || modifiers.command
        },
        alt: modifiers.alt,
        shift: modifiers.shift,
        meta: platform == Platform::Mac && modifiers.mac_cmd,
        key: key_name(key)?,
    })
}

/// The engine keymap's name of an egui key.
fn key_name(k: egui::Key) -> Option<String> {
    use egui::Key as K;
    Some(
        match k {
            K::ArrowLeft => "Left",
            K::ArrowRight => "Right",
            K::ArrowUp => "Up",
            K::ArrowDown => "Down",
            K::Enter => "Enter",
            K::Backspace => "Backspace",
            K::Delete => "Delete",
            K::Home => "Home",
            K::End => "End",
            K::PageUp => "PageUp",
            K::PageDown => "PageDown",
            K::Escape => "Escape",
            K::Tab => "Tab",
            K::Space => "Space",
            K::Slash => "/",
            K::Backslash => "\\",
            K::Equals => "=",
            K::Plus => "+",
            K::Minus => "-",
            K::Backtick => "`",
            K::OpenBracket => "[",
            K::CloseBracket => "]",
            K::Comma => ",",
            K::Period => ".",
            K::Semicolon => ";",
            _ => {
                let n = k.name();
                if n.len() > 1 && n.starts_with('F') && n[1..].parse::<u8>().is_ok() {
                    return Some(n.to_string()); // function keys (F11 Full Screen)
                }
                return (n.chars().count() == 1).then(|| n.to_uppercase());
            }
        }
        .to_string(),
    )
}

/// The list item ordinal of the task checkbox of `l` under item-local `local` (with a small
/// margin: the box is small).
fn task_box_hit(l: &BlockLayout, local: Pos2) -> Option<u16> {
    l.tasks
        .iter()
        .find(|(r, _)| r.expand(2.0).contains(local))
        .map(|&(_, li)| li)
}

fn hit(visible: &[markise_layout::Visible], p: Pos2, left: f32, top: f32) -> Option<(usize, Pos2, &BlockLayout)> {
    visible.iter().find_map(|v| {
        let y0 = top + v.y;
        (p.y >= y0 && p.y < y0 + v.layout.height).then(|| (v.idx, pos2(p.x - left, p.y - y0), &*v.layout))
    })
}

/// The outline's rows in Practice ([`DocViewer::outline_rows`]), and what they were read for.
type PracticeOutline = ((u64, u64), std::sync::Arc<[usize]>);

/// Dash segments one layout may paint per frame (dashes are expanded only inside the clip
/// rect, so this bounds pathological cases, not normal diagrams).
pub const MAX_DASHES_PER_LAYOUT: usize = 20_000;

/// Parameters `(t0, t1)` of the part of segment `a → b` inside `r` (Liang–Barsky), if any.
pub fn clip_segment(a: Pos2, b: Pos2, r: Rect) -> Option<(f32, f32)> {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [
        (-dx, a.x - r.min.x),
        (dx, r.max.x - a.x),
        (-dy, a.y - r.min.y),
        (dy, r.max.y - a.y),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
            if t0 > t1 {
                return None;
            }
        }
    }
    Some((t0, t1))
}

/// Dashed polyline, expanded only where it crosses `clip`, with the dash phase measured from
/// the start of the path (so scrolling does not make dashes crawl). Returns the dashes drawn.
pub fn dashed_segments(pts: &[Pos2], dash: f32, gap: f32, clip: Rect, budget: &mut usize) -> Vec<[Pos2; 2]> {
    let (d, g) = (dash.max(0.5), gap.max(0.5));
    let period = d + g;
    let mut out = Vec::new();
    let mut dist = 0.0f32;
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let len = a.distance(b);
        if !(len > 0.0 && len.is_finite()) {
            continue;
        }
        if let Some((t0, t1)) = clip_segment(a, b, clip) {
            let dir = (b - a) / len;
            let (s0, s1) = (t0 * len, t1 * len);
            // start of the dash period containing s0, in path distance
            let mut s = s0 - (dist + s0).rem_euclid(period);
            while s < s1 {
                if *budget == 0 {
                    return out;
                }
                let (ds, de) = (s.max(s0), (s + d).min(s1));
                if de > ds {
                    out.push([a + dir * ds, a + dir * de]);
                    *budget -= 1;
                }
                s += period;
            }
        }
        dist += len;
    }
    out
}

fn paint_dashed(painter: &egui::Painter, pts: &[Pos2], stroke: Stroke, d: f32, g: f32, clip: Rect, budget: &mut usize) {
    for seg in dashed_segments(pts, d, g, clip.expand(stroke.width + 2.0), budget) {
        painter.line_segment(seg, stroke);
    }
}

/// Paints one shaped text block with its anchor at `pos`.
pub(crate) fn paint_text_block(
    painter: &egui::Painter,
    ui: &Ui,
    text: &Arc<dyn markise_layout::TextBlock>,
    pos: Pos2,
    parley: &mut ParleyText,
) {
    if let Some(block) = text.as_any().downcast_ref::<ParleyBlock>() {
        parley.paint(ui.ctx(), painter, block, pos);
    }
}

/// The run backgrounds of a text block (Source mode tokens), for a caller that paints
/// highlights over them and then the block with [`paint_text_foreground`].
pub(crate) fn paint_text_backgrounds(painter: &egui::Painter, text: &Arc<dyn markise_layout::TextBlock>, pos: Pos2) {
    if let Some(block) = text.as_any().downcast_ref::<ParleyBlock>() {
        crate::text_paint::paint_backgrounds(painter, block, pos);
    }
}

/// A text block without its run backgrounds (see [`paint_text_backgrounds`]).
pub(crate) fn paint_text_foreground(
    painter: &egui::Painter,
    ui: &Ui,
    text: &Arc<dyn markise_layout::TextBlock>,
    pos: Pos2,
    parley: &mut ParleyText,
) {
    if let Some(block) = text.as_any().downcast_ref::<ParleyBlock>() {
        parley.paint_foreground(ui.ctx(), painter, block, pos);
    }
}

pub(crate) fn paint_layout(
    painter: &egui::Painter,
    ui: &Ui,
    layout: &BlockLayout,
    origin: Pos2,
    images: &mut TextureStore,
    requests: &mut Vec<String>,
    parley: &mut ParleyText,
) {
    let off = origin.to_vec2();
    let clip_rect = painter.clip_rect();
    let mut dash_budget = MAX_DASHES_PER_LAYOUT;
    for prim in &layout.prims {
        match prim {
            Prim::Text { pos, text, .. } => {
                let r = text.rect().translate(pos.to_vec2() + off);
                if !r.intersects(clip_rect) {
                    continue;
                }
                paint_text_block(painter, ui, text, *pos + off, parley);
            }
            Prim::Rect {
                rect,
                fill,
                stroke,
                radius,
            } => {
                painter.rect(rect.translate(off), *radius, *fill, *stroke, StrokeKind::Inside);
            }
            Prim::Line { a, b, stroke } => {
                painter.line_segment([*a + off, *b + off], *stroke);
            }
            Prim::Circle {
                center,
                radius,
                fill,
                stroke,
            } => {
                painter.circle(*center + off, *radius, *fill, *stroke);
            }
            Prim::Path {
                points,
                closed,
                fill,
                stroke,
                dash,
            } => {
                let pts: Vec<Pos2> = points.iter().map(|p| *p + off).collect();
                let bb = Rect::from_points(&pts).expand(stroke.width + 1.0);
                if !bb.intersects(clip_rect) {
                    continue;
                }
                if *closed && *fill != Color32::TRANSPARENT && pts.len() >= 3 {
                    painter.add(egui::Shape::convex_polygon(pts.clone(), *fill, Stroke::NONE));
                }
                if stroke.width > 0.0 && stroke.color != Color32::TRANSPARENT {
                    match dash {
                        Some([d, g]) => {
                            let mut v = pts;
                            if *closed && let Some(&first) = v.first() {
                                v.push(first);
                            }
                            paint_dashed(painter, &v, *stroke, *d, *g, clip_rect, &mut dash_budget);
                        }
                        None if *closed => {
                            painter.add(egui::Shape::closed_line(pts, *stroke));
                        }
                        None => {
                            painter.add(egui::Shape::line(pts, *stroke));
                        }
                    }
                }
            }
            Prim::Checkbox {
                rect,
                checked,
                border,
                fill,
            } => {
                let r = rect.translate(off);
                if *checked {
                    painter.rect(r, 3.0, *fill, Stroke::NONE, StrokeKind::Inside);
                    let s = Stroke::new(1.8, Color32::WHITE);
                    let a = pos2(r.left() + r.width() * 0.22, r.top() + r.height() * 0.52);
                    let b = pos2(r.left() + r.width() * 0.43, r.top() + r.height() * 0.72);
                    let c = pos2(r.left() + r.width() * 0.78, r.top() + r.height() * 0.30);
                    painter.line_segment([a, b], s);
                    painter.line_segment([b, c], s);
                } else {
                    painter.rect(
                        r,
                        3.0,
                        Color32::TRANSPARENT,
                        Stroke::new(1.2, *border),
                        StrokeKind::Inside,
                    );
                }
            }
            Prim::Math { rect, key, query, clip } => {
                if !rect.translate(off).intersects(clip_rect) {
                    continue;
                }
                if let Some(tex) = images.math_texture(ui.ctx(), *key, query) {
                    // snap to the pixel grid: the bitmap is rendered 1:1 for this scale
                    let ppp = ui.ctx().pixels_per_point();
                    let min = rect.min + off;
                    let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
                    // table cells clip their formulas
                    let p = match clip {
                        Some(c) => painter.with_clip_rect(c.translate(off).intersect(clip_rect)),
                        None => painter.clone(),
                    };
                    p.image(
                        tex.id(),
                        Rect::from_min_size(min, rect.size()),
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
            }
            // a package's icon and a block's picture: the block tools draw them, as they have them
            Prim::Icon { .. } | Prim::Picture { .. } => {}
            Prim::Image {
                rect, src, placeholder, ..
            } => {
                let r = rect.translate(off);
                match images.texture(src) {
                    Some(tex) => {
                        painter.image(
                            tex.id(),
                            r,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    None => {
                        painter.rect_filled(r, 4.0, *placeholder);
                        requests.push(src.clone());
                    }
                }
            }
        }
    }
    let _ = ui;
}

#[cfg(test)]
mod dash_tests {
    use super::*;

    /// Codex P1: a very long dashed lifeline expands only its visible part.
    #[test]
    fn dashes_are_clipped_to_the_visible_rect() {
        let pts = [pos2(10.0, -500_000.0), pos2(10.0, 600_000.0)];
        let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(800.0, 600.0));
        let mut budget = MAX_DASHES_PER_LAYOUT;
        let segs = dashed_segments(&pts, 3.0, 3.0, clip, &mut budget);
        assert!(segs.len() <= 101, "{}", segs.len());
        assert!(segs.len() >= 99);
        assert!(segs.iter().all(|s| s[0].y >= 0.0 && s[1].y <= 600.0));
        // phase follows the path, not the clip: dashes start at multiples of 6 from the origin
        for s in &segs {
            let from_start = s[0].y + 500_000.0;
            let r = from_start.rem_euclid(6.0);
            assert!(r < 1e-2 || s[0].y == 0.0, "{r}");
        }
        // outside the clip: nothing
        let far = [pos2(5000.0, 0.0), pos2(5000.0, 100.0)];
        assert!(dashed_segments(&far, 3.0, 3.0, clip, &mut budget).is_empty());
    }

    #[test]
    fn dash_budget_is_enforced() {
        let pts = [pos2(0.0, 0.0), pos2(0.0, 1.0e6)];
        let clip = Rect::from_min_max(pos2(-1.0, -1.0), pos2(1.0, 1.0e6));
        let mut budget = 50;
        assert_eq!(dashed_segments(&pts, 1.0, 1.0, clip, &mut budget).len(), 50);
        assert_eq!(budget, 0);
    }
}

//! The source editor widget (spec 02 §12.1 / §12.1.1, ADR 0006 §5.5; M2d): full Source mode and
//! the left pane of Side by Side.
//!
//! The widget paints and drives the editor session's source pane
//! ([`markise_engine::editor::SourcePane`]): a virtualised [`markise_layout::source::SourceView`]
//! of the document text with Markdown colouring from the parse. Only the items in the viewport
//! are laid out, so documents of any size open, scroll and take keystrokes within the budgets
//! (no size limit, no read-only fallback).
//!
//! - **Keyboard**: chords go through the document's keymap; caret, selection, typing,
//!   Backspace/Delete, Enter, Tab/Shift+Tab and Undo/Redo run as source commands
//!   ([`markise_engine::editor::EditorView::source_execute`]); host commands (Save, mode
//!   switches) are taken by the app first. IME commits and pastes are verbatim insertions of
//!   their own undo step; copy/cut put the selected source text on the clipboard.
//! - **Mouse**: click places the caret, shift-click extends, double-click selects a word,
//!   triple-click a line; a drag selects (at the press's unit) and scrolls past the edges.
//! - **Display** (persisted View preferences, spec 02 §12.1.1 defaults): line-number gutter
//!   (off), soft wrap (on; otherwise horizontal scrolling), current-line band (on), whitespace
//!   marks (off: `·` for spaces, `→` for tabs); a faint `↵` after two or more trailing spaces
//!   is always shown (SE-2).
//! - **Repaint discipline** (NFR-10): the caret blinks only while focused and for
//!   [`crate::viewer::BLINK_FOR`] seconds after the last input; nothing is scheduled otherwise.

use std::ops::Range;
use std::time::Instant;

use egui::{Align2, CornerRadius, CursorIcon, Event, EventFilter, FontId, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use markise_doc::{DocPos, Params, PieceKind, Selection};
use markise_engine::editor::source::source_command_available;
use markise_engine::settings::SourceSettings;
use markise_layout::FoldKind;
use markise_layout::block::color;
use markise_layout::source::{self as srcview, SourceParams, SourceVisible};
use markise_theme::Theme;

use crate::smooth_scroll::{self, SmoothScroll};
use crate::text_paint::ParleyText;
use crate::viewer::{BLINK_FOR, DocViewer, chord_of, paint_text_backgrounds, paint_text_foreground, with_shaper};

const SCROLLBAR_W: f32 = 10.0;
const BLINK_HALF: f64 = 0.53;
/// Space between the gutter (or the pane's left edge) and the text.
const TEXT_PAD: f32 = 12.0;

/// What happened in the source editor this frame.
#[derive(Debug, Default)]
pub struct SourceOutput {
    /// The document text changed through this editor.
    pub edited: bool,
    /// The caret or selection moved (or the text changed).
    pub moved: bool,
    /// The user scrolled the view (wheel, scrollbar, drag past the edge).
    pub user_scrolled: bool,
    /// Keystroke processing time this frame (input → laid out and painted), when there was
    /// keyboard input.
    pub input_ms: Option<f64>,
    /// Items laid out this frame.
    pub laid_out: usize,
}

/// Selection granularity of a pointer drag (single, double, triple click).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    Char,
    Word,
    Line,
}

/// Per-document UI state of the source editor.
pub struct SourceEditor {
    pub(crate) find_reveal: bool,
    blink_from: f64,
    drag: Option<(Range<usize>, Unit)>,
    last_press: Option<(f64, Pos2, u32)>,
    pending_copy: Option<String>,
    /// Scroll so that this (fractional) line is at the vertical middle on the next frame.
    center_line: Option<f32>,
    /// Scroll so that the viewport top is at this content y on the next frame.
    scroll_px: Option<f64>,
    /// Scroll so that this physical line is at the top on the next frame, placed once the
    /// pane's real width is known (session restore: wrapped lines move with the width).
    top_line: Option<usize>,
    focus_next: bool,
    hscroll: f32,
    widget: Option<egui::Id>,
    last_rect: Option<Rect>,
    text_left: f32,
    /// Wheel / trackpad smoothing (issue #86).
    smooth: SmoothScroll,
    /// The fold toggles of the last frame (issue #291): screen rectangle, start, kind, folded.
    fold_marks: Vec<SourceFoldMark>,
    /// Focus mode's typewriter scrolling and dimming (issue #290), set by the app per frame.
    pub focus_look: crate::viewer::FocusLook,
}

/// A fold toggle in the Source mode's gutter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceFoldMark {
    pub rect: Rect,
    /// Start of the heading or code block it folds.
    pub start: usize,
    pub kind: FoldKind,
    pub folded: bool,
}

impl Default for SourceEditor {
    fn default() -> Self {
        Self::new()
    }
}

/// The source view's scroll anchor (smooth scrolling follows it, issue #86).
fn source_anchor(viewer: &DocViewer) -> Option<(usize, usize, f32)> {
    viewer.ed.source.as_ref().map(|p| {
        let (i, off) = p.view.anchor();
        (i, 0, off)
    })
}

/// How far around the caret a paragraph's ends are looked for (focus mode dimming): a longer
/// paragraph is cut there, so a huge file costs no full scan per frame.
const PARAGRAPH_SCAN: usize = 64 * 1024;

/// The paragraph around byte `at`: its lines from after the previous blank line to before the
/// next one (a blank line holds only whitespace; `\n` and `\r\n` endings). On a blank line,
/// that line alone.
pub fn paragraph_around(text: &str, at: usize) -> std::ops::Range<usize> {
    let at = text.floor_char_boundary(at.min(text.len()));
    let lo = text.floor_char_boundary(at.saturating_sub(PARAGRAPH_SCAN));
    let hi = text.ceil_char_boundary((at + PARAGRAPH_SCAN).min(text.len()));
    let first = line_start(text, lo, at);
    let last_end = line_end(text, at, hi);
    if is_blank(&text[first..last_end]) {
        return first..last_end;
    }
    let mut start = first;
    while start > lo {
        let prev = line_start(text, lo, start - 1);
        if is_blank(&text[prev..start]) {
            break;
        }
        start = prev;
    }
    let mut end = last_end;
    while end < hi {
        let next = line_end(text, end, hi);
        if is_blank(&text[end..next]) {
            break;
        }
        end = next;
    }
    start..end
}

/// The start of the line holding byte `i`, not before `lo`.
fn line_start(text: &str, lo: usize, i: usize) -> usize {
    text[lo..i].rfind('\n').map_or(lo, |p| lo + p + 1)
}

/// The end of the line holding byte `i` (after its line break), not after `hi`.
fn line_end(text: &str, i: usize, hi: usize) -> usize {
    text[i..hi].find('\n').map_or(hi, |p| i + p + 1)
}

/// A line of whitespace only (its line break included).
fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// Document y of the top and bottom of the caret's paragraph in the source view.
fn caret_paragraph_y(viewer: &DocViewer) -> Option<(f32, f32)> {
    let p = viewer.ed.source.as_ref()?;
    let text = viewer.ed.session.text();
    let para = paragraph_around(text, p.sel.primary().focus.offset);
    let first = p.view.line_of(text, para.start);
    let last = p.view.line_of(text, para.end.saturating_sub(1).max(para.start));
    let top = p.view.y_of_line(text, first as f32) as f32;
    let bottom = p.view.y_of_line(text, (last + 1) as f32) as f32;
    Some((top, bottom))
}

/// Covers what is above `top` and below `bottom` (screen y) with the page colour.
fn dim_outside(painter: &egui::Painter, clip: Rect, top: f32, bottom: f32, theme: &Theme) {
    let veil = color(theme.page_bg).gamma_multiply(crate::viewer::DIM_ALPHA);
    let above = Rect::from_min_max(clip.min, pos2(clip.right(), top.clamp(clip.top(), clip.bottom())));
    let below = Rect::from_min_max(pos2(clip.left(), bottom.clamp(clip.top(), clip.bottom())), clip.max);
    for r in [above, below] {
        if r.height() > 0.0 {
            painter.rect_filled(r, 0.0, veil);
        }
    }
}

/// The source view parameters for the display preferences.
pub fn params(p: &SourceSettings) -> SourceParams {
    SourceParams {
        wrap: p.soft_wrap,
        tab_width: 4,
        font_size: p.font_size,
    }
}

impl SourceEditor {
    pub fn new() -> Self {
        SourceEditor {
            blink_from: 0.0,
            drag: None,
            last_press: None,
            pending_copy: None,
            center_line: None,
            scroll_px: None,
            top_line: None,
            find_reveal: false,
            focus_next: false,
            hscroll: 0.0,
            widget: None,
            last_rect: None,
            text_left: 0.0,
            smooth: SmoothScroll::default(),
            fold_marks: Vec::new(),
            focus_look: Default::default(),
        }
    }

    /// The fold toggles drawn in the last frame.
    pub fn fold_marks(&self) -> &[SourceFoldMark] {
        &self.fold_marks
    }

    /// The widget's id at the last frame (it holds the keyboard focus while editing).
    pub fn widget_id(&self) -> Option<egui::Id> {
        self.widget
    }

    /// Whether the editor has the keyboard focus.
    pub fn has_focus(&self, ctx: &egui::Context) -> bool {
        self.widget.is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    }

    /// The editor's screen rectangle at the last frame.
    pub fn rect(&self) -> Option<Rect> {
        self.last_rect
    }

    /// Takes the keyboard focus on the next frame.
    pub fn request_focus(&mut self) {
        self.focus_next = true;
    }

    /// Centres the (fractional) physical line `line` on the next frame (entering source mode,
    /// outline clicks).
    pub fn center_line(&mut self, line: f32) {
        self.center_line = Some(line);
        self.scroll_px = None;
        self.top_line = None;
    }

    /// Puts the viewport top at content y `y` on the next frame (Side by Side sync).
    pub fn scroll_to_px(&mut self, y: f64) {
        self.scroll_px = Some(y.max(0.0));
        self.center_line = None;
        self.top_line = None;
    }

    /// Puts physical line `line` at the viewport top on the next frame, laid out at the pane's
    /// real width (session restore).
    pub fn top_line(&mut self, line: usize) {
        self.top_line = Some(line);
        self.center_line = None;
        self.scroll_px = None;
    }

    /// A programmatic scroll is waiting for the next frame.
    pub fn scroll_pending(&self) -> bool {
        self.center_line.is_some() || self.scroll_px.is_some() || self.top_line.is_some()
    }

    /// Lays out and runs the editor in the space left in `ui`. `editable`: edits are accepted
    /// (otherwise navigation, selection and copy still work).
    pub fn show(
        &mut self,
        ui: &mut Ui,
        viewer: &mut DocViewer,
        theme: &Theme,
        parley: &mut ParleyText,
        prefs: &SourceSettings,
        editable: bool,
    ) -> SourceOutput {
        let mut out = SourceOutput::default();
        let rect = ui.available_rect_before_wrap();
        let id = ui.scope_id().with("markise-source-editor");
        self.widget = Some(id);
        self.last_rect = Some(rect);
        let resp = ui.interact(
            Rect::from_min_max(rect.min, pos2(rect.right() - SCROLLBAR_W, rect.bottom())),
            id,
            Sense::click_and_drag(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, color(theme.page_bg));
        let ctx = ui.ctx().clone();
        // shape and rasterise for this display before any input or layout of the frame (the
        // window may have moved to a display of another density)
        parley.shaper.set_scale(ctx.pixels_per_point());
        let now = ctx.input(|i| i.time);
        let started = Instant::now();
        let vh = rect.height();
        if viewer.ed.source.is_none() {
            return out;
        }
        let rev0 = viewer.ed.session.revision().counter;
        let sel0 = viewer.ed.source.as_ref().map(|p| p.sel.clone());

        // ---- geometry and parameters
        let (size, _) = srcview::metrics(theme, &params(prefs));
        let char_w = size * 0.6;
        let line_count = viewer.ed.source.as_ref().map_or(1, |p| p.view.line_count());
        let gutter = if prefs.line_numbers {
            let digits = (line_count.max(1) as f64).log10().floor() as usize + 1;
            digits.max(3) as f32 * char_w + 2.0 * TEXT_PAD
        } else {
            0.0
        };
        let text_w = (rect.width() - gutter - 2.0 * TEXT_PAD - SCROLLBAR_W).max(40.0);
        let ppp = ctx.pixels_per_point();
        let font_gen = viewer.font_generation();
        if let Some(p) = viewer.ed.source.as_mut() {
            p.view.set_params(params(prefs), text_w, theme, ppp, font_gen);
        }
        if !prefs.soft_wrap {
            // keep the horizontal offset sane
            self.hscroll = self.hscroll.max(0.0);
        } else {
            self.hscroll = 0.0;
        }
        let snap = smooth_scroll::snap_enabled();
        let mut text_left = rect.left() + gutter + TEXT_PAD - self.hscroll;
        if snap {
            // the text's left edge on a device pixel (issue #86)
            text_left = smooth_scroll::round_to_pixel(text_left, ppp);
        }
        self.text_left = text_left;

        // ---- focus
        if resp.clicked() || resp.drag_started() || std::mem::take(&mut self.focus_next) {
            resp.request_focus();
            self.blink_from = now;
        }
        let focused = resp.has_focus();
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

        // ---- programmatic scrolls
        if let Some(l) = self.center_line.take() {
            let text = viewer.ed.session.text();
            if let Some(p) = viewer.ed.source.as_mut() {
                let y = p.view.y_of_line(text, l) - vh as f64 * 0.5;
                p.view.scroll_to_y(y.max(0.0));
            }
        }
        if let Some(y) = self.scroll_px.take()
            && let Some(p) = viewer.ed.source.as_mut()
        {
            p.view.scroll_to_y(y);
        }
        if let Some(l) = self.top_line.take() {
            let text = viewer.ed.session.text();
            if let Some(p) = viewer.ed.source.as_mut() {
                let y = p.view.y_of_line(text, l as f32);
                p.view.scroll_to_y(y);
            }
        }

        // ---- wheel / trackpad (smooth scrolling, issue #86)
        {
            let hovered = resp.hovered() || ui.rect_contains_pointer(rect);
            smooth_scroll::register_pane(&ctx, resp.rect, ui.layer_id());
            let line = srcview::metrics(theme, &params(prefs)).1 * smooth_scroll::LINES_PER_NOTCH;
            // a programmatic scroll since the last frame (centre line, Side by Side sync, find)
            // drops pending motion
            if let Some(a) = source_anchor(viewer) {
                self.smooth.follow(a, false);
            }
            self.smooth.follow_x(self.hscroll, false);
            let mut d = smooth_scroll::take_delta(ui, &mut self.smooth, hovered, line, vh);
            if prefs.soft_wrap {
                d.x = 0.0;
            }
            if d != egui::Vec2::ZERO {
                if let Some(p) = viewer.ed.source.as_mut()
                    && d.y != 0.0
                {
                    p.view.scroll_by(-d.y);
                }
                if d.x != 0.0 {
                    self.hscroll = (self.hscroll - d.x).max(0.0);
                }
                out.user_scrolled = true;
            }
            if let Some(a) = source_anchor(viewer) {
                self.smooth.follow(a, true);
            }
            self.smooth.follow_x(self.hscroll, true);
        }
        // ---- scrollbar
        let bar = Rect::from_min_max(pos2(rect.right() - SCROLLBAR_W, rect.top()), rect.right_bottom());
        let bar_resp = ui.interact(bar, id.with("bar"), Sense::click_and_drag());
        if (bar_resp.dragged() || bar_resp.clicked())
            && let Some(pt) = bar_resp.interact_pointer_pos()
            && let Some(p) = viewer.ed.source.as_mut()
        {
            self.smooth.stop();
            let total = p.view.total_height().max(1.0);
            let frac = ((pt.y - rect.top()) / vh).clamp(0.0, 1.0) as f64;
            p.view.scroll_to_y(frac * (total - vh as f64).max(0.0));
            out.user_scrolled = true;
        }

        // ---- keyboard
        let mut follow = false;
        let has_events = ui.input(|i| !i.events.is_empty());
        if focused && has_events {
            let events = ui.input(|i| i.events.clone());
            let keymap = viewer.keymap().clone();
            let platform = viewer.platform();
            with_shaper(parley, |sh| {
                for e in events {
                    follow |= self.handle_event(e, viewer, &keymap, platform, sh, editable, vh);
                }
            });
            if let Some(t) = self.pending_copy.take() {
                ctx.copy_text(t);
            }
        }

        // ---- pointer
        let modifiers = ui.input(|i| i.modifiers);
        // every primary press of this frame (a fast double click may arrive in one frame)
        let presses: Vec<Pos2> = if resp.hovered() || resp.is_pointer_button_down_on() {
            ui.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            ..
                        } if rect.contains(*pos) && pos.x < bar.left() => Some(*pos),
                        _ => None,
                    })
                    .collect()
            })
        } else {
            Vec::new()
        };
        let to_content = |p: Pos2, v: &DocViewer| -> Pos2 {
            let sy = v.ed.source.as_ref().map_or(0.0, |s| s.view.scroll_y()) as f32;
            pos2(p.x - text_left, p.y - rect.top() + sy)
        };
        for pt in presses {
            // a fold toggle of the last frame: no caret goes there
            if let Some(m) = self.fold_marks.iter().find(|m| m.rect.contains(pt)).copied() {
                viewer.ed.toggle_fold_starting(m.start, m.kind);
                self.drag = None;
                ctx.request_repaint();
                continue;
            }
            let count = match self.last_press {
                Some((t, q, n)) if now - t < 0.45 && q.distance(pt) < 5.0 => (n % 3) + 1,
                _ => 1,
            };
            self.last_press = Some((now, pt, count));
            let cp = to_content(pt, viewer);
            if let Some(pos) = with_shaper(parley, |sh| viewer.ed.source_hit(cp, sh)) {
                let unit = match count {
                    2 => Unit::Word,
                    3 => Unit::Line,
                    _ => Unit::Char,
                };
                let r = self.unit_range(viewer, pos, unit);
                let sel = if modifiers.shift && unit == Unit::Char {
                    let an = viewer.ed.source.as_ref().map(|p| p.sel.primary().anchor).unwrap_or(pos);
                    self.drag = Some((an.offset..an.offset, Unit::Char));
                    Selection::single(an, pos)
                } else {
                    self.drag = Some((r.clone(), unit));
                    if unit == Unit::Char {
                        Selection::caret_at(pos)
                    } else {
                        Selection::range(r.start, r.end)
                    }
                };
                viewer.ed.source_set_selection(sel);
            }
            self.blink_from = now;
        }
        if let Some((anchor, unit)) = self.drag.clone() {
            if ui.input(|i| i.pointer.primary_down()) {
                if let Some(pt) = ui.input(|i| i.pointer.interact_pos())
                    && (resp.dragged() || resp.is_pointer_button_down_on())
                {
                    if pt.y < rect.top() || pt.y > rect.bottom() {
                        let dy = if pt.y < rect.top() {
                            (pt.y - rect.top()).max(-40.0)
                        } else {
                            (pt.y - rect.bottom()).min(40.0)
                        };
                        if let Some(p) = viewer.ed.source.as_mut() {
                            p.view.scroll_by(dy);
                        }
                        out.user_scrolled = true;
                        ctx.request_repaint();
                    }
                    let cp = to_content(pt, viewer);
                    if let Some(pos) = with_shaper(parley, |sh| viewer.ed.source_hit(cp, sh)) {
                        let r = self.unit_range(viewer, pos, unit);
                        let sel = if pos.offset < anchor.start {
                            Selection::range(anchor.end, if unit == Unit::Char { pos.offset } else { r.start })
                        } else if unit == Unit::Char {
                            Selection::single(DocPos::new(anchor.start), pos)
                        } else {
                            Selection::range(anchor.start, r.end.max(anchor.end))
                        };
                        viewer.ed.source_set_selection(sel);
                    }
                }
            } else {
                self.drag = None;
            }
        }
        // ---- right click on a flagged word: the spelling menu (ADR 0028 §4)
        if resp.secondary_clicked()
            && let Some(pt) = resp.interact_pointer_pos()
        {
            // the gutter (line numbers, fold toggles) is not text: a right click there aims at
            // no word, even beside a line starting with one
            let on_text = pt.x >= text_left;
            let cp = to_content(pt, viewer);
            let pos = with_shaper(parley, |sh| viewer.ed.source_hit(cp, sh));
            let rev = viewer.ed.session.revision().counter;
            viewer
                .source_spelling
                .aim(rev, pos.map(|p| p.offset).filter(|_| on_text));
            resp.request_focus();
        }
        if editable
            && let Some((f, with)) = spelling_menu(&resp, viewer)
            && crate::spelling::still_there(viewer.ed.session.text(), &f)
        {
            viewer
                .ed
                .source_set_selection(Selection::range(f.range.start, f.range.end));
            follow |= viewer.ed.source_insert(&with, true).is_ok();
            self.focus_next = true;
        }

        // a caret moved into a fold (a find hit, a key) unfolds it before scrolling to it, so the
        // scroll measures the lines as they will show
        viewer.ed.source_follow_folds();
        if follow || std::mem::take(&mut self.find_reveal) {
            let typewriter = self.focus_look.typewriter;
            with_shaper(parley, |sh| {
                if typewriter {
                    viewer.ed.source_center_caret(vh, sh)
                } else {
                    viewer.ed.source_scroll_to_caret(vh, sh)
                }
            });
        }
        out.edited = viewer.ed.session.revision().counter != rev0;
        out.moved = out.edited || viewer.ed.source.as_ref().map(|p| p.sel.clone()) != sel0;
        if out.moved {
            self.blink_from = now;
        }

        // ---- layout of the viewport (+ half a screen of margin)
        // keyboard, the scrollbar or a caret / find reveal in this frame took over
        if let Some(a) = source_anchor(viewer) {
            self.smooth.follow(a, false);
        }
        self.smooth.follow_x(self.hscroll, false);
        let mut visible = with_shaper(parley, |sh| viewer.ed.source_frame(vh, vh * 0.5, sh));
        // (layout moves the anchor on once estimated heights become real)
        if let Some(a) = source_anchor(viewer) {
            self.smooth.follow(a, true);
        }
        self.smooth.follow_x(self.hscroll, true);
        out.laid_out = viewer.ed.source.as_ref().map_or(0, |p| p.view.laid_out.len());
        let (caret_rect, line_rect) = with_shaper(parley, |sh| {
            (viewer.ed.source_caret_rect(sh), viewer.ed.source_line_rect(sh))
        });
        let scroll_y64 = viewer.ed.source.as_ref().map_or(0.0, |p| p.view.scroll_y());
        let scroll_y = scroll_y64 as f32;
        // pixel snap (issue #86): render at the scroll offset rounded to device pixels with item
        // origins on device pixels; `tops` keep (unsnapped, snapped) for the caret and the
        // current-line band
        let mut tops = Vec::new();
        if snap {
            let shift = smooth_scroll::offset_shift(scroll_y64, ppp);
            tops.reserve(visible.len());
            for v in &mut visible {
                let y = smooth_scroll::snap_top(v.y, shift, rect.top(), ppp);
                tops.push((v.y, y));
                v.y = y;
            }
        }
        let place = |doc_y: f32| {
            let y0 = doc_y - scroll_y;
            y0 + smooth_scroll::shift_at(&tops, y0) + rect.top()
        };
        // horizontal follow without wrap
        if follow
            && !prefs.soft_wrap
            && let Some(c) = caret_rect
        {
            let x = c.min.x;
            if x < self.hscroll {
                self.hscroll = (x - 20.0).max(0.0);
            } else if x > self.hscroll + text_w - 20.0 {
                self.hscroll = x - text_w + 40.0;
            }
        }

        // ---- paint
        let text_clip = Rect::from_min_max(pos2(rect.left() + gutter, rect.top()), pos2(bar.left(), rect.bottom()));
        let tp = painter.with_clip_rect(text_clip.intersect(painter.clip_rect()));
        if prefs.current_line
            && let Some(lr) = line_rect
        {
            let top = place(lr.min.y);
            let r = Rect::from_min_max(pos2(text_clip.left(), top), pos2(text_clip.right(), top + lr.height()));
            painter.rect_filled(r, 0.0, color(theme.meta_text).gamma_multiply(0.08));
        }
        // token backgrounds (inline code, marks) → find matches and selection → glyphs
        for (ln, pos) in shown_lines(&visible, text_left, rect) {
            paint_text_backgrounds(&tp, &ln.text, pos);
        }
        if let Some((rev, matches, active)) = &viewer.find_matches
            && *rev == viewer.ed.session.revision().counter
            && let Some(p) = viewer.ed.source.as_ref()
        {
            let start = visible.first().map_or(0, |v| v.start);
            let end = visible.last().map_or(0, |v| p.view.item_range(v.idx).end);
            let begin = matches.partition_point(|r| r.end < start);
            for (i, range) in matches
                .iter()
                .enumerate()
                .skip(begin)
                .take_while(|(_, r)| r.start <= end)
            {
                for r in p.view.selection_rects(&visible, range.clone()) {
                    tp.rect_filled(
                        r.translate(vec2(text_left, rect.top())),
                        0.0,
                        egui::Color32::from_rgba_unmultiplied(255, if Some(i) == *active { 145 } else { 220 }, 40, 90),
                    );
                }
            }
        }
        let sel = viewer.ed.source.as_ref().map(|p| p.sel.primary());
        if let (Some(sel), Some(p)) = (sel, viewer.ed.source.as_ref())
            && !sel.is_caret()
        {
            let fill = color(theme.chrome.selection_bg).gamma_multiply(0.55);
            for r in p.view.selection_rects(&visible, sel.range()) {
                tp.rect_filled(r.translate(vec2(text_left, rect.top())), 0.0, fill);
            }
        }
        for (ln, pos) in shown_lines(&visible, text_left, rect) {
            paint_text_foreground(&tp, ui, &ln.text, pos, parley);
        }
        paint_spelling(&tp, viewer, &visible, pos2(text_left, rect.top()));
        // SE-2: spaces and tabs only with "Show Whitespace"; the hard-break mark always (faint)
        self.paint_whitespace(
            &tp,
            viewer,
            &visible,
            rect.top(),
            text_left,
            theme,
            prefs.whitespace_marks,
        );
        if self.focus_look.dim_others
            && let Some((top, bottom)) = caret_paragraph_y(viewer)
        {
            dim_outside(&painter, text_clip, place(top), place(bottom), theme);
        }
        if prefs.line_numbers {
            self.paint_gutter(&painter, viewer, &visible, rect, gutter, size, theme);
        }
        self.fold_gutter(ui, &painter, viewer, &visible, rect.left() + gutter, rect, theme);
        if focused {
            let since = now - self.blink_from;
            let on = since >= BLINK_FOR || ((since / BLINK_HALF) as u64).is_multiple_of(2);
            if let Some(c) = caret_rect {
                let y = place(c.min.y);
                let r = Rect::from_min_size(pos2(text_left + c.min.x - 0.75, y), vec2(1.5, c.height().max(4.0)));
                if on && r.intersects(text_clip) {
                    painter.rect_filled(r, 0.0, color(theme.text));
                }
                // IME: allowed while focused; the candidate window follows the caret (preedit
                // display later, ADR 0006 §6.3)
                ctx.output_mut(|o| {
                    o.ime = Some(egui::output::IMEOutput {
                        purpose: Default::default(),
                        rect,
                        cursor_rect: r,
                        should_interrupt_composition: false,
                    })
                });
            }
            if since < BLINK_FOR {
                let phase = BLINK_HALF - (since % BLINK_HALF);
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(phase.max(0.02)));
            }
        }
        if resp.hovered() {
            ctx.set_cursor_icon(CursorIcon::Text);
        }
        if out.moved {
            ctx.request_repaint();
        }

        // ---- scrollbar
        if let Some(p) = viewer.ed.source.as_ref() {
            let total = p.view.total_height().max(1.0);
            if total > vh as f64 + 1.0 {
                let y = p.view.scroll_y();
                let thumb_h = ((vh as f64 / total) * vh as f64).max(24.0) as f32;
                let frac = (y / (total - vh as f64).max(1.0)).clamp(0.0, 1.0) as f32;
                let top = rect.top() + frac * (vh - thumb_h);
                let thumb = Rect::from_min_size(pos2(bar.left() + 2.0, top), vec2(SCROLLBAR_W - 4.0, thumb_h));
                let c = color(theme.meta_text).gamma_multiply(if bar_resp.hovered() || bar_resp.dragged() {
                    0.8
                } else {
                    0.45
                });
                painter.rect_filled(thumb, CornerRadius::same(3), c);
            }
        }
        if follow {
            out.input_ms = Some(started.elapsed().as_secs_f64() * 1e3);
        }
        out
    }

    /// The range of `unit` at `pos` (empty for chars).
    fn unit_range(&self, viewer: &DocViewer, pos: DocPos, unit: Unit) -> Range<usize> {
        let t = viewer.ed.session.text();
        let o = pos.offset.min(t.len());
        match unit {
            Unit::Char => o..o,
            Unit::Word => srcview::word_at(t, o),
            Unit::Line => {
                let s = t[..o].rfind('\n').map_or(0, |k| k + 1);
                let e = t[o..].find('\n').map_or(t.len(), |k| o + k + 1);
                s..e
            }
        }
    }

    /// One input event; returns `true` when it ran a command or edited (follow the caret).
    #[allow(clippy::too_many_arguments)]
    fn handle_event(
        &mut self,
        e: Event,
        viewer: &mut DocViewer,
        keymap: &markise_engine::editor::keymap::Keymap,
        platform: markise_engine::editor::keymap::Platform,
        sh: &mut dyn markise_layout::TextShaper,
        editable: bool,
        vh: f32,
    ) -> bool {
        match e {
            Event::Text(t) if editable && !t.is_empty() && !t.chars().any(char::is_control) => {
                viewer.ed.source_insert(&t, false).is_ok()
            }
            Event::Ime(egui::ImeEvent::Commit(t)) if editable && !t.is_empty() => {
                // an IME commit is one undo step with boundaries before and after
                viewer.ed.source_insert(&t, true).is_ok()
            }
            Event::Paste(t) if editable && !t.is_empty() => viewer.ed.source_insert(&t, true).is_ok(),
            Event::Copy | Event::Cut => {
                if let Some(t) = viewer.ed.source_selected_text() {
                    self.pending_copy = Some(t);
                    if matches!(e, Event::Cut) && editable {
                        return viewer.ed.source_cut().is_ok();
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
                let Some(chord) = chord_of(key, modifiers, platform) else {
                    return false;
                };
                for &id in keymap.lookup(&chord) {
                    let Some(spec) = viewer.ed.registry.get(id) else {
                        continue;
                    };
                    if matches!(spec.run, markise_engine::editor::command::Run::Host) || !source_command_available(id) {
                        continue;
                    }
                    if !editable && matches!(spec.desc.effect, markise_doc::Effect::Mutates { .. }) {
                        continue;
                    }
                    let r = viewer.ed.source_execute(id, &Params::new(), sh, vh);
                    return r.is_ok() || matches!(r, Err(markise_engine::editor::command::CommandError::Disabled(_)));
                }
                false
            }
            _ => false,
        }
    }

    /// Whitespace marks: `·` for spaces and an arrow for tabs (`spaces`: "Show Whitespace" is
    /// on), and always a faint `↵` after a hard line break (two or more trailing spaces before
    /// a line break; SE-2).
    #[allow(clippy::too_many_arguments)]
    fn paint_whitespace(
        &self,
        painter: &egui::Painter,
        viewer: &DocViewer,
        visible: &[SourceVisible],
        top: f32,
        left: f32,
        theme: &Theme,
        spaces: bool,
    ) {
        let c = color(theme.meta_text).gamma_multiply(0.55);
        let faint = color(theme.meta_text).gamma_multiply(if spaces { 0.55 } else { 0.35 });
        let text = viewer.ed.session.text();
        for v in visible {
            for ln in &v.layout.lines {
                let y0 = top + v.y + ln.y;
                let rows = &ln.rows;
                let row_y = |r: usize| rows.get(r).map_or(0.0, |x| x.1 + x.2 * 0.5);
                let map = ln.text.source_map();
                let clusters = if spaces { ln.text.clusters() } else { Vec::new() };
                for cl in &clusters {
                    if cl.ch != ' ' {
                        continue;
                    }
                    let atom = map.is_some_and(|m| {
                        m.pieces
                            .iter()
                            .any(|p| p.kind == PieceKind::Atom && p.text.start as usize == cl.byte)
                    });
                    let y = y0 + row_y(cl.line);
                    if atom {
                        let piece_end = map
                            .and_then(|m| {
                                m.pieces
                                    .iter()
                                    .find(|p| p.kind == PieceKind::Atom && p.text.start as usize == cl.byte)
                            })
                            .map(|p| p.text.end as usize)
                            .unwrap_or(cl.byte + 1);
                        let x1 = clusters
                            .iter()
                            .find(|k| k.byte + 1 >= piece_end && k.byte >= cl.byte)
                            .map_or(cl.x + cl.advance, |k| k.x + k.advance);
                        let (a, b) = (pos2(left + cl.x + 2.0, y), pos2(left + x1 - 2.0, y));
                        painter.line_segment([a, b], Stroke::new(1.0, c));
                        painter.line_segment([b, b + vec2(-3.0, -3.0)], Stroke::new(1.0, c));
                        painter.line_segment([b, b + vec2(-3.0, 3.0)], Stroke::new(1.0, c));
                    } else if !map.is_some_and(|m| {
                        m.pieces.iter().any(|p| {
                            p.kind == PieceKind::Atom && (p.text.start as usize..p.text.end as usize).contains(&cl.byte)
                        })
                    }) {
                        painter.circle_filled(pos2(left + cl.x + cl.advance * 0.5, y), 1.1, c);
                    }
                }
                // hard line break: two or more trailing spaces before the terminator
                let s = v.start + ln.start as usize;
                let e = s + ln.len as usize;
                if e < text.len() && text[s..e].ends_with("  ") && ln.first {
                    let end = ln.text.caret_rect(markise_layout::text::LocalPos::new(
                        ln.text.text().len(),
                        markise_layout::text::Affinity::Upstream,
                    ));
                    let y = y0 + end.center().y;
                    let x = left + end.min.x + 3.0;
                    let st = Stroke::new(1.0, faint);
                    painter.line_segment([pos2(x + 6.0, y - 4.0), pos2(x + 6.0, y + 2.0)], st);
                    painter.line_segment([pos2(x + 6.0, y + 2.0), pos2(x, y + 2.0)], st);
                    painter.line_segment([pos2(x, y + 2.0), pos2(x + 3.0, y - 1.0)], st);
                    painter.line_segment([pos2(x, y + 2.0), pos2(x + 3.0, y + 5.0)], st);
                }
            }
        }
    }

    /// Fold toggles (issue #291) in the room between the gutter and the text, at `x`: beside the
    /// lines starting a heading of the document's own or a code block. Shown while the pointer is
    /// over the pane, and always where folded.
    #[allow(clippy::too_many_arguments)]
    fn fold_gutter(
        &mut self,
        ui: &Ui,
        painter: &egui::Painter,
        viewer: &DocViewer,
        visible: &[SourceVisible],
        x: f32,
        rect: Rect,
        theme: &Theme,
    ) {
        self.fold_marks.clear();
        let hovered = ui.rect_contains_pointer(rect);
        let doc = viewer.ed.session.doc();
        let folds = viewer.ed.view.model().cross.view_folds();
        let pointer = ui.input(|i| i.pointer.hover_pos());
        // lines inside a leaf already read start no fold: one read per leaf, however long
        let mut covered = 0;
        for v in visible {
            for ln in v.layout.lines.iter().filter(|ln| ln.first && ln.height > 0.0) {
                let line = v.start + ln.start as usize..v.start + (ln.start + ln.len) as usize;
                if line.end < covered {
                    continue;
                }
                let (found, end) = markise_layout::model::folds::fold_on_line(doc, line);
                covered = end;
                let Some((start, kind)) = found else { continue };
                let folded = folds.get(start).is_some();
                if !folded && !hovered {
                    continue;
                }
                let row_h = ln.rows.first().map_or(ln.height, |r| r.2);
                let y = rect.top() + v.y + ln.y + ln.rows.first().map_or(0.0, |r| r.1);
                let r = Rect::from_center_size(pos2(x + TEXT_PAD * 0.5, y + row_h * 0.5), vec2(TEXT_PAD, row_h));
                if !rect.contains_rect(r) {
                    continue;
                }
                let hot = pointer.is_some_and(|p| r.contains(p));
                let tone = if hot { theme.text } else { theme.meta_text };
                painter.add(fold_chevron(r, folded, color(tone)));
                if hot {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                self.fold_marks.push(SourceFoldMark {
                    rect: r,
                    start,
                    kind,
                    folded,
                });
            }
        }
    }

    /// Line numbers, right-aligned in the gutter; the caret's line in the text colour.
    #[allow(clippy::too_many_arguments)]
    fn paint_gutter(
        &self,
        painter: &egui::Painter,
        viewer: &DocViewer,
        visible: &[SourceVisible],
        rect: Rect,
        gutter: f32,
        size: f32,
        theme: &Theme,
    ) {
        let g = Rect::from_min_max(rect.min, pos2(rect.left() + gutter, rect.bottom()));
        painter.rect_filled(g, 0.0, color(theme.page_bg));
        let caret_line = viewer.ed.source.as_ref().map(|p| {
            let t = viewer.ed.session.text();
            p.view.line_of(t, p.sel.primary().focus.offset)
        });
        let font = FontId::monospace((size * 0.85).max(8.0));
        let dim = color(theme.meta_text).gamma_multiply(0.7);
        let cur = color(theme.text);
        for v in visible {
            let mut n = v.first_line;
            for (k, ln) in v.layout.lines.iter().enumerate() {
                if k > 0 && ln.first {
                    n += 1;
                }
                // a line folded away (issue #291) has no number on screen
                if !ln.first || ln.height <= 0.0 {
                    continue;
                }
                let y = rect.top() + v.y + ln.y + ln.rows.first().map_or(0.0, |r| r.1);
                if y > rect.bottom() || y + ln.height < rect.top() {
                    continue;
                }
                let c = if Some(n) == caret_line { cur } else { dim };
                let row_h = ln.rows.first().map_or(ln.height, |r| r.2);
                painter.text(
                    pos2(g.right() - TEXT_PAD, y + row_h * 0.5),
                    Align2::RIGHT_CENTER,
                    (n + 1).to_string(),
                    font.clone(),
                    c,
                );
            }
        }
    }
}

/// A small chevron in `r`: pointing right when folded, down when open.
fn fold_chevron(r: Rect, folded: bool, tone: egui::Color32) -> egui::Shape {
    let c = r.center();
    let s = (r.width().min(r.height()) * 0.25).max(2.5);
    let points = if folded {
        vec![c + vec2(-s * 0.5, -s), c + vec2(s * 0.5, 0.0), c + vec2(-s * 0.5, s)]
    } else {
        vec![c + vec2(-s, -s * 0.5), c + vec2(0.0, s * 0.5), c + vec2(s, -s * 0.5)]
    };
    egui::Shape::line(points, Stroke::new(1.25, tone))
}

/// Patches turning `old` into `new` (both document texts): the common prefix and suffix are
/// kept, the rest is split into changed hunks; every patch is verbatim (tests and tools that
/// edit the source text as a whole).
/// The spelling menu over a flagged word (Source Mode has no other context menu): the
/// replacement chosen, if any (Add to Dictionary and Ignore are applied here).
fn spelling_menu(resp: &egui::Response, viewer: &mut DocViewer) -> Option<(crate::spelling::Flagged, String)> {
    let rev = viewer.ed.session.revision().counter;
    let (sp, f) = viewer.source_spelling.target(rev)?;
    let lang = viewer.ed.session.doc().language().unwrap_or_default();
    let mut chosen = None;
    resp.context_menu(|ui| {
        if let Some(c) = crate::spelling::menu_items(ui, &sp, &lang, &f.word) {
            chosen = Some(c);
            ui.close();
        }
    });
    let c = chosen?;
    if crate::spelling::apply_word_choice(&sp, &f.word, &c) {
        viewer.spelling.forget_word(&f.word);
        viewer.source_spelling.forget_word(&f.word);
        resp.ctx.request_repaint();
        return None;
    }
    match c {
        crate::spelling::Choice::Replace(with) => Some((f, with)),
        _ => None,
    }
}

/// Squiggles under the flagged words of the visible source items (ADR 0028 §4); `origin`: the
/// text's left edge and the surface's top.
fn paint_spelling(painter: &egui::Painter, viewer: &mut DocViewer, visible: &[srcview::SourceVisible], origin: Pos2) {
    let Some(p) = viewer.ed.source.as_ref() else {
        viewer
            .source_spelling
            .begin_frame(viewer.ed.session.revision().counter, None);
        return;
    };
    let sel = p.sel.primary();
    let caret = sel.is_caret().then_some(sel.focus.offset);
    viewer
        .source_spelling
        .begin_frame(viewer.ed.session.revision().counter, caret);
    if !viewer.source_spelling.is_on() {
        return;
    }
    let doc = viewer.ed.session.doc();
    let text = viewer.ed.session.text();
    let lang = doc.language().unwrap_or_default();
    let mut flagged = Vec::new();
    for v in visible {
        let span = p.view.item_range(v.idx);
        flagged.extend(viewer.source_spelling.item(doc, text, v.idx, span, &lang));
    }
    // words on lines folded away (issue #291) are neither drawn nor offered
    let folded = |f: &crate::spelling::Flagged| {
        let line = text[..f.range.start].rfind('\n').map_or(0, |k| k + 1);
        p.view.is_hidden(line)
    };
    viewer.source_spelling.drop_where(folded);
    flagged.retain(|f| !folded(f));
    for f in flagged {
        for sp in p.view.ink_spans(visible, f.range) {
            viewer.source_spelling.paint(painter, &sp.translate(origin.to_vec2()));
        }
    }
}

pub fn diff_patches(old: &str, new: &str) -> markise_doc::PatchSet {
    let mut p = old
        .as_bytes()
        .iter()
        .zip(new.as_bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(p) || !new.is_char_boundary(p) {
        p -= 1;
    }
    let max = old.len().min(new.len()) - p;
    let mut s = old
        .as_bytes()
        .iter()
        .rev()
        .zip(new.as_bytes().iter().rev())
        .take(max)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - s) || !new.is_char_boundary(new.len() - s) {
        s -= 1;
    }
    let (o, n) = (&old[p..old.len() - s], &new[p..new.len() - s]);
    if o.is_empty() && n.is_empty() {
        return markise_doc::PatchSet::empty();
    }
    let ps: Vec<markise_doc::Patch> = if o.is_empty() || n.is_empty() {
        vec![markise_doc::Patch::verbatim(p..p + o.len(), n)]
    } else {
        markise_engine::edit::patches(o, n)
            .into_iter()
            .map(|h| markise_doc::Patch::verbatim(p + h.start..p + h.end, h.insert))
            .collect()
    };
    markise_doc::PatchSet::new(ps).unwrap_or_else(|_| markise_doc::PatchSet::empty())
}

/// The shaped lines of `visible` that intersect the pane `rect`, with where each is drawn.
fn shown_lines(
    visible: &[SourceVisible],
    text_left: f32,
    rect: Rect,
) -> impl Iterator<Item = (&markise_layout::SourceLine, Pos2)> {
    visible.iter().flat_map(move |v| {
        v.layout.lines.iter().filter_map(move |ln| {
            let pos = pos2(text_left, rect.top() + v.y + ln.y);
            let shown = pos.y <= rect.bottom() && pos.y + ln.height >= rect.top();
            shown.then_some((ln, pos))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_patches_keep_untouched_bytes() {
        let old = "a\r\nmiddle\nz\r\n";
        let new = "A\r\nmiddle\nZ\r\n";
        let ps = diff_patches(old, new);
        assert_eq!(ps.patches().len(), 2, "{ps:?}");
        assert_eq!(ps.apply_to(old), new);
        assert!(diff_patches("same", "same").is_empty());
        let ps = diff_patches("hello wörld", "hello wörd");
        assert_eq!(ps.patches()[0].range, 10..11);
    }
}

//! Focus mode (issue #290): View → Focus Mode hides the sidebar, the formatting toolbar and the
//! status bar and keeps the text in a centred column of a comfortable width. Typewriter
//! scrolling (the caret's line stays in the middle) and dimming of the other paragraphs are
//! separate toggles (settings key `focus`). Esc or the same command leaves it; it is
//! independent of full screen. Focus mode only changes what is painted: the accessibility tree
//! keeps the document as it is.
use super::*;
use crate::viewer::FocusLook;

/// The widest text column focus mode uses (points); a narrower theme column stays as it is.
pub const FOCUS_COLUMN: f32 = 720.0;

/// The widest source editor focus mode uses (points), centred in the window.
const FOCUS_SOURCE_WIDTH: f32 = 800.0;

#[derive(Default)]
pub(super) struct FocusMode {
    on: bool,
    /// Something else answers Esc in this frame (a question, a popover, an inline field):
    /// read before the widgets run, so Esc is not taken from them.
    esc_elsewhere: bool,
    /// The platform's input method is composing text (a preedit is shown) in any field: the
    /// Source editor, the block form, the find bar. Esc belongs to the composition.
    ime_composing: bool,
}

/// Follows the input method's events of a frame: composing from a non-empty preedit until it
/// is committed, emptied or the method is turned off.
fn ime_composing_after(mut composing: bool, events: &[egui::Event]) -> bool {
    for e in events {
        if let egui::Event::Ime(ime) = e {
            composing = match ime {
                egui::ImeEvent::Preedit { text, .. } => !text.is_empty(),
                _ => false,
            };
        }
    }
    composing
}

impl MarkiseApp {
    /// Focus mode is on.
    pub fn focus_mode(&self) -> bool {
        self.focus.on
    }

    /// Turns focus mode on or off (View → Focus Mode).
    pub fn set_focus_mode(&mut self, on: bool) {
        self.focus.on = on;
        if let Some(c) = &self.ctx {
            c.request_repaint();
        }
    }

    /// The typewriter scrolling and dimming toggles (persisted, setting `focus`).
    pub fn focus_options(&self) -> markise_engine::settings::FocusSettings {
        self.themes.focus()
    }

    pub fn set_focus_options(&mut self, f: markise_engine::settings::FocusSettings) {
        self.themes.set_focus(f);
    }

    pub(super) fn toggle_typewriter(&mut self) {
        let mut f = self.focus_options();
        f.typewriter = !f.typewriter;
        self.set_focus_options(f);
    }

    pub(super) fn toggle_dim_others(&mut self) {
        let mut f = self.focus_options();
        f.dim_others = !f.dim_others;
        self.set_focus_options(f);
    }

    /// The chrome (sidebar, toolbar, status bar) is shown.
    pub(super) fn chrome_shown(&self) -> bool {
        !self.focus.on
    }

    /// What the document views show this frame: the toggles apply only in focus mode.
    fn focus_look(&self) -> FocusLook {
        let f = self.focus_options();
        FocusLook {
            typewriter: self.focus.on && f.typewriter,
            dim_others: self.focus.on && f.dim_others,
        }
    }

    /// Before the widgets: hands the look to the views and notes whether Esc belongs elsewhere.
    pub(super) fn focus_before_widgets(&mut self, ctx: &Context) {
        let look = self.focus_look();
        if let Some(d) = self.doc.as_mut() {
            d.viewer.focus_look = look;
            d.source_ui.focus_look = look;
        }
        let was = self.focus.ime_composing;
        let composing = ctx.input(|i| ime_composing_after(was, &i.events));
        // (a composition that ends in this frame still owns this frame's Esc)
        self.focus.ime_composing = composing;
        self.focus.esc_elsewhere = self.focus.on && (was || composing || self.esc_has_other_owner(ctx));
    }

    /// Something open answers Esc itself (most widgets take the key; these only read it).
    fn esc_has_other_owner(&self, ctx: &Context) -> bool {
        let doc_busy = self.doc.as_ref().is_some_and(|d| {
            d.viewer.popover_open() || d.viewer.card_edit().is_some() || d.viewer.ed.session.composition().is_some()
        });
        doc_busy
            || self.block_form_composing()
            || self.is_asking()
            || self.full_view.is_some()
            || self.cheat_sheet.open
            || self.files.rename.is_some()
            || egui::Popup::is_any_open(ctx)
    }

    /// After the widgets: an Esc nothing else took leaves focus mode.
    pub(super) fn focus_after_widgets(&mut self, ctx: &Context) {
        if !self.focus.on || self.focus.esc_elsewhere {
            return;
        }
        let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if esc {
            self.set_focus_mode(false);
        }
    }

    /// The text theme for this frame: focus mode keeps the column at most [`FOCUS_COLUMN`].
    pub(super) fn focus_theme(&self, mut t: Theme) -> Theme {
        if self.focus.on {
            t.column_max_width = t.column_max_width.min(FOCUS_COLUMN);
        }
        t
    }

    /// The source editor's area: centred and at most [`FOCUS_SOURCE_WIDTH`] wide in focus mode.
    pub(super) fn focus_source_rect(&self, r: egui::Rect) -> egui::Rect {
        if !self.focus.on || r.width() <= FOCUS_SOURCE_WIDTH {
            return r;
        }
        let x = r.center().x - FOCUS_SOURCE_WIDTH * 0.5;
        egui::Rect::from_min_max(egui::pos2(x, r.top()), egui::pos2(x + FOCUS_SOURCE_WIDTH, r.bottom()))
    }
}

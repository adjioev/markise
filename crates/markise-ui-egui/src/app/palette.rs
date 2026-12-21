//! The command palette window (issue #289): View → Command Palette… (⇧⌘P, Ctrl+Shift+P) or
//! `>` typed in Quick Open. It lists the menu bar's commands ([`crate::palette`]) taken when
//! it opens; choosing one runs it exactly like its menu item ([`MarkiseApp::menu_action`]).

use super::*;
use crate::palette::{COMMAND_PREFIX, Command, Ranked, first_enabled, rank, remember, step};

/// Accessible name of the search field.
const FIELD_LABEL: &str = "Command";

#[derive(Default)]
pub(super) struct Palette {
    pub open: bool,
    query: String,
    /// The menu bar's commands when the palette opened.
    commands: Vec<Command>,
    ranked: Ranked,
    /// `ranked` in display order.
    order: Vec<usize>,
    /// Position in `order`.
    selected: usize,
    focus: bool,
    previous_focus: Option<egui::Id>,
    /// Opened from Quick Open by typing `>`: deleting it goes back there.
    from_quick: bool,
    /// Keys of the commands run from the palette in this session, most recent first.
    recent: Vec<String>,
    /// The document and view the commands were listed for.
    target: Option<Target>,
    /// The search field and the window (last frame): what belongs to the palette.
    field: Option<egui::Id>,
    window: Option<(egui::LayerId, egui::Rect)>,
}

/// What a listed command acts on: another document or view makes the list stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    document: Option<u64>,
    view: ViewMode,
    read_mode: bool,
}

/// Retargets a saved focus that points at a field going away (`gone`) to `to`.
pub(super) fn retarget(saved: &mut Option<egui::Id>, gone: &[egui::Id], to: Option<egui::Id>) {
    if saved.is_some_and(|id| gone.contains(&id)) {
        *saved = to;
    }
}

/// Keys the palette takes before the document sees them.
#[derive(Clone, Copy, Default)]
struct Keys {
    up: bool,
    down: bool,
    enter: bool,
    escape: bool,
}

fn take_keys(ctx: &Context) -> Keys {
    ctx.input_mut(|i| Keys {
        up: i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
        down: i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
        enter: i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
        escape: i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
    })
}

/// What happened in the window this frame.
#[derive(Default)]
struct Outcome {
    changed: bool,
    /// Index of the command to run.
    chosen: Option<usize>,
}

impl Palette {
    fn rank(&mut self) {
        self.ranked = rank(&self.commands, &self.query, &self.recent);
        self.order = self.ranked.order();
        self.selected = first_enabled(&self.commands, &self.order);
    }

    fn navigate(&mut self, keys: Keys) {
        if keys.up {
            self.selected = step(&self.commands, &self.order, self.selected, true);
        }
        if keys.down {
            self.selected = step(&self.commands, &self.order, self.selected, false);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, keys: Keys) -> Outcome {
        let changed = self.query_field(ui);
        let mut chosen = None;
        egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
            chosen = self.rows(ui, keys, changed);
        });
        if self.order.is_empty() {
            ui.label("No matching commands.");
        }
        ui.separator();
        ui.weak("Arrow keys: select    Enter: run    Esc: close");
        Outcome { changed, chosen }
    }

    /// The search field; whether its text changed.
    fn query_field(&mut self, ui: &mut egui::Ui) -> bool {
        let field = egui::TextEdit::singleline(&mut self.query)
            .id_salt("markise-command-palette-query")
            .hint_text("Find a command…")
            .desired_width(f32::INFINITY);
        let response = ui.add(field);
        ui.ctx()
            .accesskit_node_builder(response.id, |n| n.set_label(FIELD_LABEL));
        self.field = Some(response.id);
        if self.focus {
            focus_field_at_end(ui, &response, self.query.chars().count());
            self.focus = false;
        } else if ui.memory(|m| m.focused().is_none()) {
            // a press inside the window (a row, the scroll bar) took the field's focus
            response.request_focus();
        }
        response.changed()
    }

    /// The grouped command rows; the command chosen by click or Enter.
    fn rows(&self, ui: &mut egui::Ui, keys: Keys, changed: bool) -> Option<usize> {
        let mut chosen = None;
        let mut position = 0;
        let groups = [
            ("Recently Used", &self.ranked.recent),
            ("Commands", &self.ranked.others),
        ];
        for (title, indexes) in groups {
            if !indexes.is_empty() {
                ui.add_space(6.0);
                ui.weak(title);
            }
            for &i in indexes {
                let command = &self.commands[i];
                let selected = position == self.selected;
                let response = command_row(ui, command, selected);
                if selected && (keys.up || keys.down) {
                    response.scroll_to_me(None);
                }
                let entered = selected && keys.enter && !changed && command.enabled;
                if response.clicked() || entered {
                    chosen = Some(i);
                }
                position += 1;
            }
        }
        chosen
    }
}

/// Gives a text field the keyboard with the caret after its first `chars` characters (a query
/// carried over between Quick Open and the palette goes on where it was typed).
pub(super) fn focus_field_at_end(ui: &egui::Ui, field: &egui::Response, chars: usize) {
    field.request_focus();
    let mut state = egui::text_edit::TextEditState::load(ui.ctx(), field.id).unwrap_or_default();
    let end = egui::text::CCursor::new(chars);
    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
    state.store(ui.ctx(), field.id);
}

/// One command: its label and menu path, the shortcut on the right; greyed out when disabled.
/// A screen reader reads all three ("Strong Format Cmd+B").
fn command_row(ui: &mut egui::Ui, command: &Command, selected: bool) -> egui::Response {
    let mut atoms = egui::Atoms::new(command.label.as_str());
    atoms.push_right(egui::RichText::new(command.path.as_str()).weak().small());
    let mut button = egui::Button::selectable(selected, atoms);
    if let Some(shortcut) = &command.shortcut {
        button = button.shortcut_text(shortcut.as_str());
    }
    let button = button.min_size(egui::vec2(ui.available_width(), 0.0));
    ui.add_enabled(command.enabled, button)
}

impl MarkiseApp {
    /// View → Command Palette….
    pub(super) fn open_palette(&mut self, ctx: &Context) {
        let previous_focus = self.focus_behind_finders(ctx);
        self.show_palette(String::new(), previous_focus, false);
    }

    /// The focus Quick Open or the palette gives back on closing: the one it took over from
    /// when either is open (opening one replaces the other), else the focus now.
    pub(super) fn focus_behind_finders(&self, ctx: &Context) -> Option<egui::Id> {
        let palette = self.palette.open.then_some(self.palette.previous_focus);
        let open = palette.or(self.quick.focus_to_restore());
        open.unwrap_or_else(|| ctx.memory(|m| m.focused()))
    }

    /// Opens the palette with `query`; `previous_focus` gets the keyboard back when it closes.
    /// The commands are judged with that focus, as they will run.
    pub(super) fn show_palette(&mut self, query: String, previous_focus: Option<egui::Id>, from_quick: bool) {
        self.quick.close();
        self.focus_for_commands(previous_focus);
        let commands = crate::palette::commands(&self.menu_model());
        let target = Some(self.palette_target());
        let p = &mut self.palette;
        p.open = true;
        p.query = query;
        p.commands = commands;
        p.focus = true;
        p.previous_focus = previous_focus;
        p.from_quick = from_quick;
        p.target = target;
        p.field = None;
        p.window = None;
        p.rank();
    }

    /// Puts the keyboard focus where a chosen command acts (its enabled state depends on it).
    fn focus_for_commands(&self, target: Option<egui::Id>) {
        let Some(ctx) = &self.ctx else { return };
        ctx.memory_mut(|m| match target {
            Some(id) => m.request_focus(id),
            None => {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            }
        });
    }

    fn palette_target(&self) -> Target {
        Target {
            document: self.doc.as_ref().map(|d| d.id),
            view: self.view_mode(),
            read_mode: self.read_mode_on(),
        }
    }

    pub(super) fn palette_window(&mut self, ctx: &Context) {
        if !self.palette.open {
            return;
        }
        if self.palette_stale(ctx) {
            self.dismiss_palette(ctx);
            return;
        }
        let keys = self.palette_keys(ctx);
        self.palette.navigate(keys);
        let mut open = true;
        let mut outcome = Outcome::default();
        let shown = egui::Window::new("Command Palette")
            .id(egui::Id::unique("markise-command-palette"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 60.0))
            .default_width((ctx.content_rect().width() - 48.0).clamp(240.0, 560.0))
            .show(ctx, |ui| outcome = self.palette.ui(ui, keys));
        self.palette.window = shown.map(|r| (r.response.layer_id, r.response.rect));
        if outcome.changed && self.palette_query_changed() {
            return;
        }
        let chosen = outcome.chosen.and_then(|i| self.palette.commands.get(i).cloned());
        if !open || keys.escape || chosen.is_some() {
            self.close_palette(ctx);
        }
        if let Some(command) = chosen {
            self.run_palette_command(ctx, &command);
        }
    }

    /// The palette's list no longer applies: another document or view, or the user went on
    /// elsewhere (a press outside the window, the keyboard focus in another window or panel).
    fn palette_stale(&self, ctx: &Context) -> bool {
        if self.palette.target != Some(self.palette_target()) {
            return true;
        }
        let Some((layer, rect)) = self.palette.window else {
            return false;
        };
        let pressed_outside = ctx.input(|i| {
            let pos = i.pointer.interact_pos();
            i.pointer.any_pressed() && pos.is_some_and(|p| !rect.contains(p))
        });
        let focused = ctx.memory(|m| m.focused());
        let focus_elsewhere = focused
            .and_then(|id| ctx.read_response(id))
            .is_some_and(|r| r.layer_id != layer);
        pressed_outside || focus_elsewhere
    }

    /// Arrow keys, Enter and Escape are the palette's while its field has the keyboard (a
    /// focused row button handles its own Enter).
    fn palette_keys(&self, ctx: &Context) -> Keys {
        let focused = ctx.memory(|m| m.focused());
        let owns = self.palette.focus || focused.is_none() || focused == self.palette.field;
        if owns { take_keys(ctx) } else { Keys::default() }
    }

    /// Closes the palette without giving the keyboard back: it went on elsewhere already, or
    /// its document is gone (then the current document takes it).
    fn dismiss_palette(&mut self, ctx: &Context) {
        let document_changed = self.palette.target != Some(self.palette_target());
        self.palette.previous_focus = None;
        self.palette.open = false;
        self.palette.commands.clear();
        if document_changed && ctx.memory(|m| m.focused()) == self.palette.field {
            self.focus_document();
        }
    }

    /// Re-ranks after typing; true when the palette gave way to Quick Open (the `>` that
    /// opened it from there was deleted).
    fn palette_query_changed(&mut self) -> bool {
        let p = &mut self.palette;
        if p.from_quick && !p.query.starts_with(COMMAND_PREFIX) {
            let query = std::mem::take(&mut p.query);
            let previous_focus = p.previous_focus.take();
            p.open = false;
            p.commands.clear();
            self.show_quick(query, previous_focus);
            return true;
        }
        p.rank();
        false
    }

    fn close_palette(&mut self, ctx: &Context) {
        self.palette.open = false;
        self.palette.commands.clear();
        let previous = self.palette.previous_focus.take();
        self.restore_focus(ctx, previous);
    }

    /// Gives the keyboard back to `previous`, or to the document when there is none.
    pub(super) fn restore_focus(&mut self, ctx: &Context, previous: Option<egui::Id>) {
        match previous {
            Some(id) => ctx.memory_mut(|m| m.request_focus(id)),
            None => self.focus_document(),
        }
    }

    /// Quick Open or the palette is open (it gets Escape before the Find bar).
    pub(super) fn finder_open(&self) -> bool {
        self.palette.open || self.quick.open
    }

    /// The Find bar closes under an open finder: a finder that would give the keyboard back
    /// to one of its fields gives it to `to` instead.
    pub(super) fn retarget_finders(&mut self, gone: &[egui::Id], to: Option<egui::Id>) {
        retarget(&mut self.palette.previous_focus, gone, to);
        self.quick.retarget_focus(gone, to);
    }

    /// Runs a command of the closed palette as its menu item would, if it still can run (its
    /// state may have changed since the list was taken).
    fn run_palette_command(&mut self, ctx: &Context, command: &Command) {
        let commands = crate::palette::commands(&self.menu_model());
        let enabled = commands.iter().any(|c| c.key == command.key && c.enabled);
        if !enabled {
            return;
        }
        remember(&mut self.palette.recent, &command.key);
        self.menu_action(ctx, &command.action);
    }
}

impl MarkiseApp {
    /// The command palette is open (tests).
    pub fn is_palette_open(&self) -> bool {
        self.palette.open
    }

    /// The palette's query (tests).
    pub fn palette_query(&self) -> &str {
        &self.palette.query
    }

    /// The commands the palette lists now, in display order (tests).
    pub fn palette_listed(&self) -> Vec<&Command> {
        self.palette.order.iter().map(|i| &self.palette.commands[*i]).collect()
    }
}

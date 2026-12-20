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
        if self.focus {
            focus_field_at_end(ui, &response, self.query.chars().count());
            self.focus = false;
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
    pub(super) fn show_palette(&mut self, query: String, previous_focus: Option<egui::Id>, from_quick: bool) {
        self.quick.close();
        let commands = crate::palette::commands(&self.menu_model());
        let p = &mut self.palette;
        p.open = true;
        p.query = query;
        p.commands = commands;
        p.focus = true;
        p.previous_focus = previous_focus;
        p.from_quick = from_quick;
        p.rank();
    }

    pub(super) fn palette_window(&mut self, ctx: &Context) {
        if !self.palette.open {
            return;
        }
        let keys = take_keys(ctx);
        self.palette.navigate(keys);
        let mut open = true;
        let mut outcome = Outcome::default();
        egui::Window::new("Command Palette")
            .id(egui::Id::unique("markise-command-palette"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 60.0))
            .default_width((ctx.content_rect().width() - 48.0).clamp(240.0, 560.0))
            .show(ctx, |ui| outcome = self.palette.ui(ui, keys));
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
        if let Some(id) = self.palette.previous_focus.take() {
            ctx.memory_mut(|m| m.request_focus(id));
        }
    }

    /// Runs a command of the closed palette as its menu item would.
    fn run_palette_command(&mut self, ctx: &Context, command: &Command) {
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

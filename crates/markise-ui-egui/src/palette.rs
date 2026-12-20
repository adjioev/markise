//! Command palette model (issue #289): every item of the menu bar ([`MenuBar`], built from the
//! command registry and [`APP_COMMANDS`](crate::menu::APP_COMMANDS)) as one searchable list, so
//! nothing is listed twice by hand. Each command keeps its menu path, shortcut and enabled
//! state; the search is Quick Open's matcher ([`Matcher`]: fuzzy, transliteration and
//! keyboard layout); recently run commands come first.

use markise_engine::fuzzy::{Matcher, Score};

use crate::menu::{Entry, Item, MenuAction, MenuBar, Platform, shortcut_text};

/// The command that opens the palette (not listed in it).
pub const PALETTE_COMMAND: &str = "view.commandPalette";

/// Typed first in Quick Open, switches it to commands.
pub const COMMAND_PREFIX: char = '>';

/// How many recently run commands are remembered.
pub const RECENT_LIMIT: usize = 8;

/// Separator between the levels of a menu path ("Paragraph → Table").
const PATH_SEPARATOR: &str = " → ";

/// One listed command.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    /// The menu item's stable key ([`MenuAction::key`]).
    pub key: String,
    pub action: MenuAction,
    pub label: String,
    /// The menus that hold it ("Paragraph → Table").
    pub path: String,
    /// The shortcut the menu shows ([`shortcut_text`]).
    pub shortcut: Option<String>,
    /// The item and every menu above it are enabled.
    pub enabled: bool,
}

/// The commands of `bar` in menu order, each once (an item in two menus keeps its first
/// place). Open Recent's files are Quick Open's job and are left out.
pub fn commands(bar: &MenuBar) -> Vec<Command> {
    let mut out = Vec::new();
    for menu in &bar.menus {
        let place = Place {
            path: menu.title.clone(),
            enabled: menu.enabled,
            platform: bar.platform,
        };
        collect(&menu.entries, &place, &mut out);
    }
    out
}

/// Where in the menu bar entries are being collected.
struct Place {
    path: String,
    enabled: bool,
    platform: Platform,
}

fn collect(entries: &[Entry], place: &Place, out: &mut Vec<Command>) {
    for entry in entries {
        match entry {
            Entry::Item(item) => push_item(item, place, out),
            Entry::Submenu(menu) => {
                let inner = Place {
                    path: format!("{}{PATH_SEPARATOR}{}", place.path, menu.title),
                    enabled: place.enabled && menu.enabled,
                    platform: place.platform,
                };
                collect(&menu.entries, &inner, out);
            }
            Entry::Separator | Entry::Header(_) | Entry::Role(_) => {}
        }
    }
}

fn push_item(item: &Item, place: &Place, out: &mut Vec<Command>) {
    if !is_listed(&item.action) || out.iter().any(|c| c.key == item.key) {
        return;
    }
    out.push(Command {
        key: item.key.clone(),
        action: item.action.clone(),
        label: item.label.clone(),
        path: place.path.clone(),
        shortcut: item.chord.as_ref().map(|c| shortcut_text(c, place.platform)),
        enabled: place.enabled && item.enabled,
    });
}

fn is_listed(action: &MenuAction) -> bool {
    match action {
        MenuAction::Recent(_) => false,
        MenuAction::Command(id) => *id != PALETTE_COMMAND,
        _ => true,
    }
}

/// The search text of a palette query: without Quick Open's leading `>`.
pub fn search_text(query: &str) -> &str {
    query.strip_prefix(COMMAND_PREFIX).unwrap_or(query)
}

/// The matching commands as indexes into the list, in display order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ranked {
    /// Recently run commands, most recent first.
    pub recent: Vec<usize>,
    /// The others: best match first, menu order on ties (and for an empty query).
    pub others: Vec<usize>,
}

impl Ranked {
    /// Every listed index, recent ones first.
    pub fn order(&self) -> Vec<usize> {
        self.recent.iter().chain(&self.others).copied().collect()
    }
}

/// The commands matching `query` (label, menu path or search aliases), with the `recent` keys
/// first.
pub fn rank(commands: &[Command], query: &str, recent: &[String]) -> Ranked {
    let matcher = Matcher::new(search_text(query));
    let scores: Vec<Option<Score>> = commands.iter().map(|c| score(&matcher, c)).collect();
    let recent: Vec<usize> = recent
        .iter()
        .filter_map(|key| commands.iter().position(|c| &c.key == key))
        .filter(|i| scores[*i].is_some())
        .collect();
    let mut others: Vec<usize> = (0..commands.len())
        .filter(|i| scores[*i].is_some() && !recent.contains(i))
        .collect();
    if !matcher.is_empty() {
        others.sort_by_key(|i| scores[*i]);
    }
    Ranked { recent, others }
}

/// A command's best score over its label, its menu path with the label, and its aliases.
fn score(matcher: &Matcher, command: &Command) -> Option<Score> {
    let full = format!("{} {}", command.path, command.label);
    let aliases = match command.action {
        MenuAction::Command(id) => crate::shortcuts::aliases(id),
        _ => "",
    };
    let alias_score = aliases.split_whitespace().filter_map(|a| matcher.score(a)).min();
    [matcher.score(&command.label), matcher.score(&full), alias_score]
        .into_iter()
        .flatten()
        .min()
}

/// Puts `key` first among the recently run commands.
pub fn remember(recent: &mut Vec<String>, key: &str) {
    recent.retain(|k| k != key);
    recent.insert(0, key.to_string());
    recent.truncate(RECENT_LIMIT);
}

/// The first enabled position of `order` (0 when none is).
pub fn first_enabled(commands: &[Command], order: &[usize]) -> usize {
    order.iter().position(|i| commands[*i].enabled).unwrap_or(0)
}

/// The next enabled position after `from` (before it when `back`); `from` when there is none.
pub fn step(commands: &[Command], order: &[usize], from: usize, back: bool) -> usize {
    let enabled = |p: &usize| order.get(*p).is_some_and(|i| commands[*i].enabled);
    if back {
        (0..from).rev().find(enabled).unwrap_or(from)
    } else {
        (from + 1..order.len()).find(enabled).unwrap_or(from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::{Check, Menu};

    fn item(id: &'static str, label: &str, enabled: bool) -> Entry {
        Entry::Item(Item {
            key: id.into(),
            action: MenuAction::Command(id),
            label: label.into(),
            chord: None,
            enabled,
            check: Check::None,
        })
    }

    fn bar() -> MenuBar {
        let table = Menu::new("Table", vec![item("table.addRowBelow", "Add Row Below", true)]);
        MenuBar {
            platform: Platform::Mac,
            menus: vec![
                Menu::new(
                    "File",
                    vec![
                        item("file.new", "New", true),
                        item(PALETTE_COMMAND, "Command Palette…", true),
                        Entry::Submenu(Menu::new(
                            "Open Recent",
                            vec![Entry::Item(Item {
                                key: "recent:/a.md".into(),
                                action: MenuAction::Recent("/a.md".into()),
                                label: "/a.md".into(),
                                chord: None,
                                enabled: true,
                                check: Check::None,
                            })],
                        )),
                    ],
                ),
                Menu::new(
                    "Paragraph",
                    vec![item("block.quote", "Quote", false), Entry::Submenu(table)],
                ),
                Menu::new("Format", vec![item("format.strong", "Strong", true)]).enabled(false),
                Menu::new("Help", vec![item("file.new", "New", true)]),
            ],
        }
    }

    fn keys(commands: &[Command], order: &[usize]) -> Vec<String> {
        order.iter().map(|i| commands[*i].key.clone()).collect()
    }

    #[test]
    fn lists_each_menu_item_once_with_its_path() {
        let c = commands(&bar());
        let k: Vec<&str> = c.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(k, ["file.new", "block.quote", "table.addRowBelow", "format.strong"]);
        assert_eq!(c[2].path, "Paragraph → Table");
        assert!(!c[1].enabled, "a disabled item");
        assert!(!c[3].enabled, "an item of a disabled menu");
    }

    #[test]
    fn ranks_recent_first_then_best_match() {
        let c = commands(&bar());
        let all = rank(&c, "", &["format.strong".into()]);
        assert_eq!(keys(&c, &all.order())[0], "format.strong");
        assert_eq!(all.order().len(), c.len());
        let row = rank(&c, ">row", &[]);
        assert_eq!(keys(&c, &row.order()), ["table.addRowBelow"]);
        // by alias, by path, transliterated
        assert_eq!(keys(&c, &rank(&c, "bold", &[]).order()), ["format.strong"]);
        assert!(keys(&c, &rank(&c, "table add", &[]).order()).contains(&"table.addRowBelow".into()));
        assert_eq!(keys(&c, &rank(&c, "цитата", &[]).order()), Vec::<String>::new());
        assert_eq!(keys(&c, &rank(&c, "йгщеу", &[]).order()), ["block.quote"]);
    }

    #[test]
    fn remembers_recent_commands_most_recent_first() {
        let mut recent = Vec::new();
        for k in ["a", "b", "a"] {
            remember(&mut recent, k);
        }
        assert_eq!(recent, ["a", "b"]);
        for i in 0..20 {
            remember(&mut recent, &i.to_string());
        }
        assert_eq!(recent.len(), RECENT_LIMIT);
    }

    #[test]
    fn selection_skips_disabled_commands() {
        let c = commands(&bar());
        let order: Vec<usize> = (0..c.len()).collect();
        assert_eq!(first_enabled(&c, &order), 0);
        assert_eq!(step(&c, &order, 0, false), 2, "skips the disabled Quote");
        assert_eq!(step(&c, &order, 2, false), 2, "Strong's menu is disabled");
        assert_eq!(step(&c, &order, 2, true), 0);
    }
}

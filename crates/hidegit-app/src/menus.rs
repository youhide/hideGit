//! The menus, as plain data: which there are, what is in each, what every entry
//! says, which shortcut runs it and whether it can do anything right now.
//!
//! An interface draws them however its platform does. An entry is an id of
//! [`COMMANDS`], so its title, shortcut and action cannot disagree with the
//! palette's or with the shortcut reference.

use crate::commands::{COMMANDS, Front};
use crate::i18n::Catalogue;
use crate::keymap::Keymap;
use crate::message::Message;

/// What the platform does itself, or the interface does without the application:
/// `update` has no say in any of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standard {
    About,
    Services,
    Hide,
    HideOthers,
    ShowAll,
    Quit,
    CloseWindow,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Minimize,
    Zoom,
    BringAllToFront,
}

impl Standard {
    fn title(self) -> &'static str {
        match self {
            Self::About => "menu.about",
            Self::Services => "menu.services",
            Self::Hide => "menu.hide",
            Self::HideOthers => "menu.hide-others",
            Self::ShowAll => "menu.show-all",
            Self::Quit => "window.quit",
            Self::CloseWindow => "menu.close-window",
            Self::Undo => "menu.undo",
            Self::Redo => "menu.redo",
            Self::Cut => "menu.cut",
            Self::Copy => "menu.copy",
            Self::Paste => "menu.paste",
            Self::SelectAll => "menu.select-all",
            Self::Minimize => "menu.minimize",
            Self::Zoom => "menu.zoom",
            Self::BringAllToFront => "menu.bring-to-front",
        }
    }

    /// Whether only macOS has it. Elsewhere hideGit is its one window, and
    /// closing that is quitting.
    fn is_macs(self) -> bool {
        matches!(
            self,
            Self::Services
                | Self::Hide
                | Self::HideOthers
                | Self::ShowAll
                | Self::CloseWindow
                | Self::BringAllToFront
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// By its id in [`COMMANDS`].
    Command(&'static str),
    /// A command that opens something to ask for more before it does anything,
    /// which a menu says with "…" after its title.
    Asks(&'static str),
    /// A page in the browser, by `url:` and its address, and what it is called.
    Page(&'static str, &'static str),
    Standard(Standard),
    Separator,
}

use Entry::{Asks, Command, Page, Separator};

/// In the order macOS gives them: the application's own first, then File and
/// Edit, with Window and Help last.
const BAR: &[(&str, &[Entry])] = &[
    (
        "menu.app",
        &[
            Entry::Standard(Standard::About),
            Asks("updates"),
            Separator,
            Asks("settings"),
            Separator,
            Entry::Standard(Standard::Services),
            Separator,
            Entry::Standard(Standard::Hide),
            Entry::Standard(Standard::HideOthers),
            Entry::Standard(Standard::ShowAll),
            Separator,
            Entry::Standard(Standard::Quit),
        ],
    ),
    (
        "menu.file",
        &[
            Asks("open"),
            Asks("clone"),
            Asks("new-workspace"),
            Separator,
            Command("open-editor"),
            Command("open-terminal"),
            Command("show-files"),
            Separator,
            Entry::Standard(Standard::CloseWindow),
        ],
    ),
    (
        "menu.edit",
        &[
            Entry::Standard(Standard::Undo),
            Entry::Standard(Standard::Redo),
            Separator,
            Entry::Standard(Standard::Cut),
            Entry::Standard(Standard::Copy),
            Entry::Standard(Standard::Paste),
            Entry::Standard(Standard::SelectAll),
        ],
    ),
    (
        "menu.view",
        &[
            Command("workspace"),
            Separator,
            Command("search"),
            Command("reflog"),
            Command("diff-mode"),
            Separator,
            Command("shortcuts"),
        ],
    ),
    (
        "menu.repository",
        &[
            Command("fetch"),
            Command("pull"),
            Command("push"),
            Separator,
            Command("fetch-all"),
            Command("pull-all"),
            Asks("start-task"),
            Asks("add-repository"),
            Command("save-list"),
            Separator,
            Command("commit"),
            Command("commit-and-push"),
            Command("undo-commit"),
            Asks("discard"),
            Asks("discard-all"),
            Separator,
            Command("continue"),
        ],
    ),
    (
        "menu.pull-requests",
        &[Asks("connect"), Command("refresh-pull-requests")],
    ),
    (
        "menu.window",
        &[
            Entry::Standard(Standard::Minimize),
            Entry::Standard(Standard::Zoom),
            Separator,
            Entry::Standard(Standard::BringAllToFront),
        ],
    ),
    (
        "menu.help",
        &[Page("url:https://github.com/youhide/hideGit", "menu.page")],
    ),
];

/// A menu of the bar, ready to be drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Menu {
    pub title: String,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// Something [`message`] knows by this id.
    Item {
        id: &'static str,
        label: String,
        /// The user's own chord, when they moved the command.
        chord: Option<String>,
        enabled: bool,
    },
    Standard {
        what: Standard,
        label: String,
    },
    Separator,
}

/// The menus as they are now, on a Mac or elsewhere.
///
/// `covered` says that something is up that has to be answered or closed first.
/// Nothing runs behind it, so nothing is offered.
pub fn build(
    front: impl Into<Front>,
    covered: bool,
    keymap: &Keymap,
    text: &Catalogue,
    mac: bool,
) -> Vec<Menu> {
    let front = front.into();
    let menu = |(title, entries): &(&str, &[Entry])| {
        let mut lines: Vec<Line> = Vec::new();
        for entry in *entries {
            let line = match *entry {
                Entry::Standard(what) if what.is_macs() && !mac => continue,
                Entry::Standard(what) => Line::Standard {
                    what,
                    label: text.get(what.title()).to_owned(),
                },
                // Never first, nor two together, whatever was left out.
                Separator if matches!(lines.last(), None | Some(Line::Separator)) => continue,
                Separator => Line::Separator,
                Page(id, title) => Line::Item {
                    id,
                    label: text.get(title).to_owned(),
                    chord: None,
                    enabled: true,
                },
                Command(id) | Asks(id) => {
                    let Some(command) = COMMANDS.iter().find(|command| command.id == id) else {
                        continue;
                    };
                    let more = if matches!(entry, Asks(_)) { "…" } else { "" };
                    Line::Item {
                        id,
                        label: text.get(command.title).to_owned() + more,
                        chord: keymap.chord_for(command).map(str::to_owned),
                        enabled: !covered && is_enabled(id, front),
                    }
                }
            };
            lines.push(line);
        }
        if lines.last() == Some(&Line::Separator) {
            lines.pop();
        }
        Menu {
            title: text.get(title).to_owned(),
            lines,
        }
    };
    BAR.iter().map(menu).collect()
}

/// What choosing an entry does, given which repository is in front. Nothing for
/// a repository's command with none open, which is also what turns the entry off:
/// one that is on always does something.
pub fn message(id: &str, front: impl Into<Front>) -> Option<Message> {
    if let Some(url) = id.strip_prefix("url:") {
        return Some(Message::OpenUrl(url.to_owned()));
    }
    let command = COMMANDS.iter().find(|command| command.id == id)?;
    (command.message)(front.into())
}

pub fn is_enabled(id: &str, front: impl Into<Front>) -> bool {
    message(id, front).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn built(active: Option<usize>, covered: bool, keymap: &Keymap, mac: bool) -> Vec<Menu> {
        build(active, covered, keymap, &Catalogue::default(), mac)
    }

    fn item(menus: &[Menu], wanted: &str) -> (Option<String>, bool) {
        let lines = menus.iter().flat_map(|menu| &menu.lines);
        lines
            .filter_map(|line| match line {
                Line::Item {
                    id, chord, enabled, ..
                } if *id == wanted => Some((chord.clone(), *enabled)),
                _ => None,
            })
            .next()
            .unwrap_or_else(|| panic!("{wanted} is in no menu"))
    }

    #[test]
    fn every_entry_is_a_command_and_in_one_menu_only() {
        let mut seen = Vec::new();
        for entry in BAR.iter().flat_map(|(_, entries)| *entries) {
            if let Command(id) | Asks(id) = entry {
                assert!(COMMANDS.iter().any(|command| command.id == *id), "{id}");
                assert!(!seen.contains(id), "{id} is there twice");
                seen.push(*id);
            }
        }
    }

    #[test]
    fn what_a_repository_does_is_off_until_one_is_open_and_nothing_covers_it() {
        let keymap = Keymap::default();
        let none = built(None, false, &keymap, true);
        assert!(item(&none, "open").1 && !item(&none, "push").1);
        let open = built(Some(0), false, &keymap, true);
        assert!(item(&open, "push").1);
        let covered = built(Some(0), true, &keymap, true);
        assert!(!item(&covered, "push").1 && !item(&covered, "open").1);
    }

    #[test]
    fn an_entry_shows_the_shortcut_that_runs_it() {
        let ships = built(Some(0), false, &Keymap::default(), true);
        assert_eq!(item(&ships, "push").0.as_deref(), Some("Cmd+Shift+U"));
        let moved = Keymap::parse([("push", "Cmd+U")]);
        let moved = built(Some(0), false, &moved, true);
        assert_eq!(item(&moved, "push").0.as_deref(), Some("Cmd+U"));
    }

    #[test]
    fn what_asks_for_more_ends_in_an_ellipsis_whatever_the_platform_and_language() {
        let asking = [
            "settings",
            "updates",
            "open",
            "clone",
            "discard",
            "discard-all",
            "connect",
            "new-workspace",
            "add-repository",
            "start-task",
        ];
        for (tag, mac) in [
            ("en", true),
            ("en", false),
            ("pt-BR", true),
            ("pt-BR", false),
        ] {
            let text = Catalogue::for_locale(tag);
            let menus = build(Some(0), false, &Keymap::default(), &text, mac);
            for line in menus.iter().flat_map(|menu| &menu.lines) {
                if let Line::Item { id, label, .. } = line {
                    assert_eq!(label.ends_with('…'), asking.contains(id), "{label}");
                }
            }
        }
    }

    #[test]
    fn the_page_opens() {
        let id = "url:https://github.com/youhide/hideGit";
        assert!(item(&built(None, false, &Keymap::default(), false), id).1);
        let Some(Message::OpenUrl(url)) = message(id, None) else {
            panic!("it opened nothing");
        };
        assert_eq!(url, "https://github.com/youhide/hideGit");
    }

    #[test]
    fn only_a_mac_has_what_is_a_macs() {
        for mac in [true, false] {
            let menus = built(Some(0), false, &Keymap::default(), mac);
            let lines: Vec<_> = menus.iter().flat_map(|menu| &menu.lines).collect();
            let has = |wanted| {
                lines
                    .iter()
                    .any(|line| matches!(line, Line::Standard { what, .. } if *what == wanted))
            };
            assert_eq!(has(Standard::Hide), mac);
            assert_eq!(has(Standard::CloseWindow), mac);
            assert!(has(Standard::Quit) && has(Standard::Copy) && has(Standard::Minimize));
            // What is left out leaves no gap behind.
            for menu in &menus {
                assert_ne!(menu.lines.first(), Some(&Line::Separator));
                assert_ne!(menu.lines.last(), Some(&Line::Separator));
                let twice = |pair: &[Line]| pair == [Line::Separator, Line::Separator];
                assert!(!menu.lines.windows(2).any(twice), "{}", menu.title);
            }
        }
    }
}

//! The native menu bar, under iced.
//!
//! What is in it, what every entry says and what is on are
//! [`hidegit_ui::menus`]'s. This hands them to macOS through muda. iced 0.14 has
//! no way to attach a menu on Windows or Linux: see
//! [ADR-0009](../../../docs/adr/0009-native-menu-bar.md).

use hidegit_ui::i18n::Catalogue;
use hidegit_ui::keymap::Keymap;
use hidegit_ui::menus::{self, Line, Standard};
use muda::{AboutMetadata, MenuItem, PredefinedMenuItem, Submenu, accelerator::Accelerator};

/// The menu bar, once it is on screen.
///
/// Holds its own items so their enabled state can be kept honest: what a command
/// can do changes as repositories open and close.
pub struct Bar {
    /// Kept because dropping a `muda::Menu` takes the menu off the screen with
    /// it.
    _menu: muda::Menu,
    items: Vec<(&'static str, MenuItem)>,
}

/// Hand-written because none of muda's types implement `Debug`, and the
/// workspace warns on a public type that does not.
impl std::fmt::Debug for Bar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ids: Vec<_> = self.items.iter().map(|(id, _)| id).collect();
        f.debug_struct("Bar").field("items", &ids).finish()
    }
}

impl Bar {
    /// Builds the bar and hands it to the application.
    ///
    /// **Must run on the main thread, after the window exists.** A menu is
    /// attached to `NSApp`, and `NSApp` is created by the event loop — this is
    /// called from `update`, which iced runs on the main thread, in answer to the
    /// window having opened.
    pub fn install(
        keymap: &Keymap,
        text: &Catalogue,
        active: Option<usize>,
    ) -> Result<Self, muda::Error> {
        let menu = muda::Menu::new();
        let mut items = Vec::new();

        for section in menus::build(active, false, keymap, text, true) {
            let submenu = Submenu::new(section.title, true);
            for line in section.lines {
                match line {
                    Line::Separator => submenu.append(&PredefinedMenuItem::separator())?,
                    Line::Standard { what, label } => {
                        submenu.append(&predefined(what, &label))?;
                    }
                    Line::Item {
                        id,
                        label,
                        chord,
                        enabled,
                    } => {
                        // A chord that will not parse costs the shortcut, not
                        // the item, and the log says which one was dropped.
                        let accelerator = chord.and_then(|chord| {
                            chord.parse::<Accelerator>().ok().or_else(|| {
                                tracing::warn!(%chord, id, "no menu accelerator for this chord");
                                None
                            })
                        });
                        let item = MenuItem::with_id(id, label, enabled, accelerator);
                        submenu.append(&item)?;
                        items.push((id, item));
                    }
                }
            }
            menu.append(&submenu)?;
        }

        menu.init_for_nsapp();
        Ok(Self { _menu: menu, items })
    }

    /// Greys out what cannot be done right now.
    ///
    /// Called after every message rather than when something specific changes: it
    /// is a handful of boolean writes against items already in memory, and the
    /// alternative is a list of "what might have changed this" that goes stale the
    /// first time a command is added.
    pub fn sync(&self, active: Option<usize>) {
        for (id, item) in &self.items {
            let enabled = menus::is_enabled(id, active);
            if item.is_enabled() != enabled {
                item.set_enabled(enabled);
            }
        }
    }
}

fn predefined(what: Standard, label: &str) -> PredefinedMenuItem {
    let label = Some(label);
    match what {
        Standard::About => PredefinedMenuItem::about(
            label,
            Some(AboutMetadata {
                name: Some("hideGit".to_owned()),
                version: Some(env!("CARGO_PKG_VERSION").to_owned()),
                copyright: Some("GPL-3.0-only © hideGit contributors".to_owned()),
                website: Some("https://github.com/youhide/hideGit".to_owned()),
                ..AboutMetadata::default()
            }),
        ),
        Standard::Services => PredefinedMenuItem::services(label),
        Standard::Hide => PredefinedMenuItem::hide(label),
        Standard::HideOthers => PredefinedMenuItem::hide_others(label),
        Standard::ShowAll => PredefinedMenuItem::show_all(label),
        Standard::Quit => PredefinedMenuItem::quit(label),
        Standard::CloseWindow => PredefinedMenuItem::close_window(label),
        Standard::Undo => PredefinedMenuItem::undo(label),
        Standard::Redo => PredefinedMenuItem::redo(label),
        Standard::Cut => PredefinedMenuItem::cut(label),
        Standard::Copy => PredefinedMenuItem::copy(label),
        Standard::Paste => PredefinedMenuItem::paste(label),
        Standard::SelectAll => PredefinedMenuItem::select_all(label),
        Standard::Minimize => PredefinedMenuItem::minimize(label),
        Standard::Zoom => PredefinedMenuItem::zoom(label),
        Standard::BringAllToFront => PredefinedMenuItem::bring_all_to_front(label),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Cmd+,`, `Cmd+/`, `Cmd+Enter` and `Cmd+Backspace` are all in the table, and
    /// all four are places a parser gives up.
    #[test]
    fn every_chord_in_the_menu_is_one_the_platform_can_take() {
        let (keymap, text) = (Keymap::default(), Catalogue::default());
        let menus = menus::build(Some(0), false, &keymap, &text, true);
        for line in menus.iter().flat_map(|menu| &menu.lines) {
            if let Line::Item {
                label,
                chord: Some(chord),
                ..
            } = line
            {
                assert!(
                    chord.parse::<Accelerator>().is_ok(),
                    "“{chord}”, the shortcut for “{label}”, is not one a menu can show"
                );
            }
        }
    }
}

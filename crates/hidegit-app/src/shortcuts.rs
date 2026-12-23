//! Every key hideGit answers to, and how a chord is written.
//!
//! The same table as `docs/UI_SPEC.md#keyboard-shortcuts`.
//!
//! The table is data rather than prose because it is checked: a test parses
//! every chord here, feeds it to `shortcut()`, and asserts the two sets agree
//! in **both** directions — a row for a binding that does not exist fails, and
//! so does a binding added without a row. A reference that quietly drifts out
//! of date is worse than none, because it is believed.

/// Where a binding applies.
///
/// Most act on the screen. A few belong to a panel that owns the keyboard while
/// it is up, and asking whether `↓` is bound has no single answer without this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Context {
    /// Bound on the ordinary screen, with a repository open.
    Screen,
    /// Bound only while the search panel has the keyboard.
    Search,
    /// Bound only while the command palette has the keyboard.
    Command,
    /// Bound only while the rebase plan is up.
    Plan,
    /// Bound only as the second key of a `G` chord.
    Chord,
    /// Bound only while a panel — settings, or this one — is up.
    Panel,
    /// The window's own: which control comes next is known only where they are
    /// drawn.
    Window,
}

#[derive(Debug, Clone, Copy)]
pub struct Binding {
    /// What the panel prints. Written with `Cmd`; rendered as `Ctrl` off macOS.
    pub shown: &'static str,
    /// The chords this row stands for, for the test that keeps it honest.
    /// Usually exactly one, and then it is `shown` verbatim.
    pub chords: &'static [&'static str],
    pub what: &'static str,
    pub context: Context,
}

impl Binding {
    const fn one(shown: &'static str, chords: &'static [&'static str], what: &'static str) -> Self {
        Self {
            shown,
            chords,
            what,
            context: Context::Screen,
        }
    }

    const fn in_context(mut self, context: Context) -> Self {
        self.context = context;
        self
    }
}

#[derive(Debug)]
pub struct Group {
    pub title: &'static str,
    pub bindings: &'static [Binding],
}

/// Every binding, grouped the way `UI_SPEC` groups them.
///
/// Bindings the spec lists as **not built** — the command palette, the `G`
/// chords — are deliberately absent. A reference that lists a key which does
/// nothing teaches people the application is broken.
pub const REFERENCE: &[Group] = &[
    Group {
        title: "section.repositories",
        bindings: &[
            Binding::one("Cmd+O", &["Cmd+O"], "shortcut.open"),
            Binding::one("Cmd+Shift+O", &["Cmd+Shift+O"], "shortcut.clone"),
            Binding::one(
                "Cmd+1 … Cmd+9",
                &[
                    "Cmd+1", "Cmd+2", "Cmd+3", "Cmd+4", "Cmd+5", "Cmd+6", "Cmd+7", "Cmd+8", "Cmd+9",
                ],
                "shortcut.tab",
            ),
            Binding::one("Cmd+0", &["Cmd+0"], "shortcut.workspace"),
            Binding::one("Cmd+Shift+E", &["Cmd+Shift+E"], "command.open-editor"),
            Binding::one("Cmd+Shift+T", &["Cmd+Shift+T"], "command.open-terminal"),
            Binding::one("Cmd+,", &["Cmd+,"], "shortcut.settings"),
            Binding::one("Cmd+/", &["Cmd+/"], "shortcut.list"),
            Binding::one("Cmd+P", &["Cmd+P"], "shortcut.palette"),
        ],
    },
    Group {
        title: "section.navigation",
        bindings: &[
            Binding::one("↑ / ↓", &["Up", "Down"], "shortcut.move"),
            Binding::one(
                "PageUp / PageDown",
                &["PageUp", "PageDown"],
                "shortcut.page",
            ),
            Binding::one(
                "Tab / Shift+Tab",
                &["Tab", "Shift+Tab"],
                "shortcut.controls",
            )
            .in_context(Context::Window),
            Binding::one("Cmd+F", &["Cmd+F"], "shortcut.search"),
            Binding::one("G", &["G"], "shortcut.chord"),
        ],
    },
    Group {
        title: "section.after-g",
        bindings: &[
            Binding::one("W", &["W"], "shortcut.working-directory").in_context(Context::Chord)
        ],
    },
    Group {
        title: "section.working-directory",
        bindings: &[
            Binding::one("Space", &["Space"], "shortcut.stage"),
            Binding::one("Cmd+Enter", &["Cmd+Enter"], "shortcut.commit"),
            Binding::one(
                "Cmd+Shift+Enter",
                &["Cmd+Shift+Enter"],
                "shortcut.commit-and-push",
            ),
            Binding::one("Cmd+Backspace", &["Cmd+Backspace"], "shortcut.discard"),
        ],
    },
    Group {
        title: "section.remotes",
        bindings: &[
            Binding::one("Cmd+Shift+F", &["Cmd+Shift+F"], "shortcut.fetch"),
            Binding::one("Cmd+Shift+P", &["Cmd+Shift+P"], "shortcut.pull"),
            Binding::one("Cmd+Shift+U", &["Cmd+Shift+U"], "shortcut.push"),
        ],
    },
    Group {
        title: "section.diff",
        bindings: &[
            Binding::one("J / K", &["J", "K"], "shortcut.hunk"),
            Binding::one("Cmd+D", &["Cmd+D"], "shortcut.diff-mode"),
        ],
    },
    Group {
        title: "section.conflicts",
        bindings: &[
            Binding::one("Cmd+] / Cmd+[", &["Cmd+]", "Cmd+["], "shortcut.conflict"),
            Binding::one("Cmd+Z", &["Cmd+Z"], "shortcut.conflict.undo"),
            // Two chords for one key: with Shift held a US layout reports
            // `>`, and the binding accepts both rather than depending on the
            // keyboard.
            Binding::one(
                "Cmd+Shift+.",
                &["Cmd+Shift+.", "Cmd+Shift+>"],
                "shortcut.continue",
            ),
        ],
    },
    Group {
        title: "section.plan",
        bindings: &[
            Binding::one("↑ / ↓", &["Up", "Down"], "shortcut.plan.select")
                .in_context(Context::Plan),
            Binding::one(
                "Cmd+↑ / Cmd+↓",
                &["Cmd+Up", "Cmd+Down"],
                "shortcut.plan.move",
            )
            .in_context(Context::Plan),
            Binding::one(
                "P / R / E / S / F / D",
                &["P", "R", "E", "S", "F", "D"],
                "shortcut.plan.action",
            )
            .in_context(Context::Plan),
            Binding::one("Cmd+Enter", &["Cmd+Enter"], "shortcut.plan.start")
                .in_context(Context::Plan),
            Binding::one("Esc", &["Esc"], "shortcut.plan.close").in_context(Context::Plan),
        ],
    },
    Group {
        title: "section.search",
        bindings: &[
            Binding::one("↑ / ↓", &["Up", "Down"], "shortcut.results.move")
                .in_context(Context::Search),
            Binding::one("Enter", &["Enter"], "shortcut.results.go").in_context(Context::Search),
            Binding::one("Esc", &["Esc"], "shortcut.results.close").in_context(Context::Search),
        ],
    },
    Group {
        title: "section.palette",
        bindings: &[
            Binding::one("↑ / ↓", &["Up", "Down"], "shortcut.commands.move")
                .in_context(Context::Command),
            Binding::one("Enter", &["Enter"], "shortcut.commands.run").in_context(Context::Command),
            Binding::one("Esc", &["Esc"], "shortcut.commands.close").in_context(Context::Command),
        ],
    },
    Group {
        title: "section.panel",
        bindings: &[
            Binding::one("Esc", &["Esc"], "shortcut.panel.close").in_context(Context::Panel)
        ],
    },
];

/// A chord as written — `Cmd+Shift+U` — as a key and its modifiers.
///
/// `None` for anything unparseable, which the caller reports. Written here
/// rather than next to the keymap because this module already owns the spelling
/// the reference prints, and two spellings of one chord is one too many.
pub fn parse(chord: &str) -> Option<(crate::keyboard::Key, crate::keyboard::Modifiers)> {
    use crate::keyboard::key::{Key, Named};

    let mut modifiers = crate::keyboard::Modifiers::default();
    let mut key = None;

    for part in chord.split('+') {
        match part {
            "Cmd" | "Ctrl" => modifiers |= crate::keyboard::Modifiers::COMMAND,
            "Shift" => modifiers |= crate::keyboard::Modifiers::SHIFT,
            "Enter" => key = Some(Key::Named(Named::Enter)),
            "Esc" => key = Some(Key::Named(Named::Escape)),
            "Space" => key = Some(Key::Named(Named::Space)),
            "Tab" => key = Some(Key::Named(Named::Tab)),
            "Backspace" => key = Some(Key::Named(Named::Backspace)),
            "Up" => key = Some(Key::Named(Named::ArrowUp)),
            "Down" => key = Some(Key::Named(Named::ArrowDown)),
            "PageUp" => key = Some(Key::Named(Named::PageUp)),
            "PageDown" => key = Some(Key::Named(Named::PageDown)),
            // A single character, held as lower case: with Shift down a layout
            // reports the shifted character, and comparing case-sensitively
            // would make a binding depend on the keyboard.
            one if one.chars().count() == 1 => {
                key = Some(Key::Character(one.to_lowercase()));
            }
            _ => return None,
        }
    }

    Some((key?, modifiers))
}

/// Every chord the built-in bindings use, as written.
pub fn built_in_chords() -> Vec<&'static str> {
    REFERENCE
        .iter()
        .flat_map(|group| group.bindings)
        .flat_map(|binding| binding.chords)
        .copied()
        .collect()
}

/// `Cmd` on macOS, `Ctrl` everywhere else — as the platform spells it, not as
/// the source does.
pub fn chord_label(shown: &str) -> String {
    if cfg!(target_os = "macos") {
        shown.split(' ').map(symbols).collect::<Vec<_>>().join(" ")
    } else {
        shown.replace("Cmd", "Ctrl")
    }
}

/// One chord the way a Mac's own menus write it: `⇧⌘U`.
fn symbols(chord: &str) -> String {
    let (held, key) = chord.rsplit_once('+').unwrap_or(("", chord));
    // The order the system uses, whatever the order it was written in.
    let held: String = [("Ctrl", '⌃'), ("Alt", '⌥'), ("Shift", '⇧'), ("Cmd", '⌘')]
        .into_iter()
        .filter(|(name, _)| held.split('+').any(|part| part == *name))
        .map(|(_, symbol)| symbol)
        .collect();
    let key = match key {
        "Enter" => "↩",
        "Backspace" => "⌫",
        "Tab" => "⇥",
        other => other,
    };
    format!("{held}{key}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mac_writes_a_chord_with_its_own_symbols() {
        assert_eq!(symbols("Cmd+Shift+U"), "⇧⌘U");
        assert_eq!(symbols("Cmd+Backspace"), "⌘⌫");
        assert_eq!(symbols("Shift+Tab"), "⇧⇥");
        assert_eq!(symbols("Cmd+/"), "⌘/");
        assert_eq!(symbols("Tab"), "⇥");
        assert_eq!(symbols("Space"), "Space");
        assert_eq!(symbols("↑"), "↑");
    }
}

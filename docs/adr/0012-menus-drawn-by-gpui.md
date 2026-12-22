# 0012 — The same menus on every platform, through GPUI

- **Status:** Accepted
- **Date:** 2026-12-22
- **Supersedes:** [0009](./0009-native-menu-bar.md)

## Context

[ADR-0009](./0009-native-menu-bar.md) decided two things: that a menu is built from the command
palette's table, by id, and that `muda` draws it, on macOS only. The first has held. The second was
forced by iced 0.14, which had no menu API and handed out no window handle to attach a menu to, so
Windows and Linux had none.

[ADR-0010](./0010-gpui-for-the-ui.md) replaced iced, and said that the mechanism would get a record of
its own when it went. GPUI sets the menu bar of a Mac itself, and hideGit has a menu of its own for
everything that opens beside a row.

## Decision

**What is in the menus is data in `hidegit-app`, still built from `COMMANDS`.** `hidegit_app::menus::build`
says which menus there are, what each entry is called, which chord runs it and whether it is on. It names
no toolkit.

**`hidegit-ui` shows it twice.** On macOS it goes to `cx.set_menus`, again whenever it changes. Everywhere
else the same menus are in one button at the start of the bar, each a submenu of hideGit's own menu. What
only a Mac has, such as Services and Hide, is left out there.

What ADR-0009 got from the table still holds: a title, an action and a chord cannot disagree with the
palette's, one rule decides what is on, and the chord shown is the user's own. Two rules are new. Every
command is off while a question or a panel is up, because nothing runs behind one. And the entries that edit
text act on the field that had the keyboard, and are off when none did.

## Alternatives considered

**Keep `muda` for macOS.** It works. Rejected: it is a second owner of the same menu bar, with a thread
parked on its events, for what the toolkit already does.

**A row of menus across the window on Windows and Linux.** What those platforms used to expect. Rejected:
the bar is the title bar and has the repository, the branch and the next step in it, and a row of words that
are seldom read would take the place of one of them or a line of its own.

**No menus outside macOS, as before.** Every command is reachable without one. Rejected because a menu is
where somebody looks for what an application can do and which key does it, and that is not peculiar to a Mac.

## Consequences

- `muda` leaves the dependencies.
- GPUI has no way to show Return as the key of a menu entry. On macOS hideGit writes it on the entry itself,
  through `objc2-app-kit`, after the menus are set.
- A command added to `COMMANDS` still has to be placed in a menu by hand, and a test still holds that every
  id a menu names exists.
- macOS adds its list of open windows only to a menu called "Window". In a language that calls it something
  else, that list is missing.
- The button is drawn by hideGit, so it follows the theme and the keyboard rules of every other menu, and its
  tests press it like anything else in the window.

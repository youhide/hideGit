# 0010 — GPUI for the interface, and the identity hideGit's siblings share

- **Status:** Accepted
- **Date:** 2026-12-21
- **Supersedes:** [0001](./0001-gui-toolkit-iced.md)

## Context

[ADR-0001](./0001-gui-toolkit-iced.md) chose iced 0.14 in July 2026. Its requirements have not
changed: a fast custom commit graph, native performance, one Rust codebase on three platforms, a
licence compatible with GPL-3.0. Two things around it have.

**hideGit is now one of a family.** [hideTerm](https://github.com/youhide/hideTerm) is built on GPUI
and has a settled look, and [hideCore](https://github.com/youhide/hideCore) has adopted both the
toolkit and the look. hideGit beside them reads as an application by somebody else, and nothing
drawn for one can be used in the other.

**iced's limits have been met rather than predicted.** Each of these is recorded where it was hit:

- no popover, so a row's actions open as a centred dialog instead of a menu beside the row;
- no menu API, so the macOS menu bar came through a second library
  ([ADR-0009](./0009-native-menu-bar.md)) and Windows and Linux have none;
- focus that can be asked about only through a widget operation, which is why `Space` went unbound
  for three milestones;
- no text measurement on the canvas, so ref badges are sized by an estimated character width.

GPUI 0.3 has anchored and deferred elements, menus, focus handles, text shaping, and a test context
that drives a window without a display. It is Apache-2.0, which GPL-3.0 permits.

It asks for something in return, which was measured rather than assumed: `gpui-macros` 0.3.0 uses
`str::trim_prefix`, so it fails to compile on Rust 1.98 and 1.99 and needs 1.100. hideGit declares
1.88 today.

A prototype on macOS with Rust 1.100.1 settled three more questions the plan depends on. iced 0.14 and
GPUI link into one binary, and the GPUI window opens in it, so both interfaces can ship in one build
during the move. A test drives keys and clicks through a virtualised list without a display. And application code
using GPUI compiles under `unsafe_code = "forbid"`. None of this has been tried on Windows or Linux.

## Decision

**Move the interface to GPUI, pinned exactly to the version hideTerm uses (`=0.3.0`), and take on
the family's identity.** Dracula by default with Alucard as its light half, neutral colours mixed
from the theme's background and foreground, hideTerm's components and measurements, and an icon on
the same tile.

**`update` leaves the toolkit first.** State, messages, `update`, the keymap and theme colours move
to a crate that depends on no toolkit, `hidegit-app`, and GPUI becomes a second view of it before it
becomes the only one. The order of work was in a plan that went when it was done:
[GPUI_MIGRATION.md](https://github.com/youhide/hideGit/blob/v0.3.0/docs/GPUI_MIGRATION.md), as of 0.3.0.

**The window gets simpler on the way.** Changes and History in one column, the selected file or commit
beside it, and one bar for repository, branch and sync. The sidebar tree becomes a branch selector.
The graph stops being the centre of the window and becomes the History view, in the column or widened
over the whole window. Moving the old layout across first and simplifying it later would build it
twice.

iced stays the interface that ships until the GPUI one does everything it does.

## Alternatives considered

**Restyle the iced interface.** Weeks cheaper, and the colours and spacing would carry over. Rejected:
the menus, the title bar with tabs in it and the text field would each be a custom iced widget
imitating one that already exists next door, and every later change to the family's look would be
made twice.

**Wait for iced 1.0.** It is the upgrade ADR-0001 planned for. Rejected: it would be a rewrite of the
view layer too, and would end no closer to the siblings.

**Rewrite in one go, state included.** Idiomatic GPUI keeps state in entities, not in one struct with
an `update`. Rejected: `update` is where the rules about not losing people's work live, with several
hundred tests on them, and a rewrite of the look is no reason to risk those.

**Share a component crate with hideTerm from the start.** Rejected for now: hideTerm's components live
inside its binary crate, and extracting them before a second application has used them would be
guessing at the interface. Code is copied where it helps. A shared crate comes once both use the
same thing.

## Consequences

- **Two interfaces for a while.** Both compile and are tested in CI until the switch, which costs build
  time and means a feature added meanwhile has to be added twice. Features wait where they can.
- **GPUI is pre-1.0** and breaks its API between releases. The version is exact and is upgraded on
  purpose, in a commit of its own, ideally in the family at once.
- **The declared Rust floor goes.** hideGit promised 1.88 and CI checked it. GPUI follows the latest
  stable and promises nothing, so when it joins the workspace hideGit follows stable too, as hideTerm
  does. People building from source need a current toolchain; people who download are unaffected.
- **Thin documentation.** GPUI's examples and hideTerm's source are the reference. Zed's source is
  GPL-3.0-or-later, compatible with this licence but not with hideTerm's, so nothing copied from it
  may travel to hideTerm.
- **The multi-line text area has to be written.** iced had one; GPUI does not. The conflict resolver
  and the commit message need it.
- **The graph is one click away instead of always there.** People who opened hideGit for the graph lose
  that; the widened view, which is remembered, is the answer to them.
- **The orange identity and the raven icon end here.**
- ADR-0009's decision — a menu built from the command table — survives. Its mechanism, `muda`, does
  not, and gets its own superseding record when it is removed.

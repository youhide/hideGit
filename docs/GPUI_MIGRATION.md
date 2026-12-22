# Moving the interface to GPUI

The working plan for [ADR-0010](./adr/0010-gpui-for-the-ui.md): replacing iced with
[GPUI](https://gpui.rs) and giving hideGit the identity its siblings share,
[hideTerm](https://github.com/youhide/hideTerm) and
[hideCore](https://github.com/youhide/hideCore). It is deleted in the last step, when
[ARCHITECTURE.md](./ARCHITECTURE.md) and [UI_SPEC.md](./UI_SPEC.md) describe the result.

## Rules for every step

- **One step, one branch, one pull request**, and `main` stays releasable. Until step 9 the
  application that ships is the iced one.
- **The look starts over; what the application can do does not.** Layout, colours, spacing and
  controls are redesigned freely to match the family. Every *action* and every safety rule in
  [UI_SPEC.md](./UI_SPEC.md) still has a place in the result, and one that moves or changes is named
  in the pull request.
- **Tests move, they are not dropped.** A state test keeps its name and its assertion. A render test
  is rewritten against the GPUI view it now covers.
- **The rules in [CLAUDE.md](../CLAUDE.md) hold**: `gix` reads and `git` writes, blocking work stays
  off the UI thread, tokens stay in the keychain, `hidegit-core` has neither UI nor network.
- **GPUI is pinned exactly** (`=0.3.0`) and GPUI types stay in the crate that draws.
- Checks before each push: `cargo fmt --all -- --check`,
  `cargo clippy --workspace --all-targets --all-features -- -D warnings`,
  `cargo test --workspace --all-features`.
- Each pull request says what could not be checked on the machine that wrote it. macOS — launching
  the application, the menu bar, the bundle, trackpad scrolling, frame times — is checked on a Mac
  before the merge.

## Where the code ends up

| Crate | Holds | Depends on a toolkit |
|---|---|---|
| `hidegit-core`, `hidegit-forge` | Unchanged | No |
| `hidegit-app` (new) | State, messages, `update`, keymap, layout arithmetic, translations, theme colours, highlighting | **No** |
| `hidegit-gpui` (new) | Views, components, icons, the runtime bridge | GPUI |
| `hidegit-ui` | The iced views, until step 9 deletes them | iced |
| `hidegit` | The binary: arguments, config, window geometry, panic reports | Whichever is selected |

`update` is the part worth keeping: about 3,000 lines of behaviour with several hundred tests, tied
to iced only by the types it returns and a handful of widget operations. It survives unchanged in
substance, and GPUI becomes a second consumer of it before it becomes the only one.

`hidegit` gets an additive Cargo feature `gpui`, off by default. With it on, `HIDEGIT_UI=gpui`
selects the new interface at run time, so `--all-features` compiles and tests both.

## The design system

Taken from hideTerm's source, which is the reference when this table is not specific enough:
`crates/hideterm-ui/src/{settings_window,workspace,chrome,icons,text_field,command_palette}.rs`.
hideTerm is MIT OR Apache-2.0 with the same author, so its code may be reused here.

**Neutrals are mixed, not picked.** Every neutral is the theme's background moved toward its
foreground, which is what makes one formula work in any theme:

| Token | Value | Used for |
|---|---|---|
| `window` | background | The window, text fields |
| `sidebar` | 4.5% | Sidebar, settings navigation |
| `card` | 6% | Buttons, segmented controls, key chips, cards |
| `bar` | 7% | Title bar, tab bar, command palette |
| `hover` | 11% | Hovered and selected rows |
| `border` | 16% | Every one-pixel line |
| `divider` | 25% | Edges of floating panels |
| `faint` | 38% | Placeholders, section captions |
| `muted` | 62% | Secondary text and icons |
| `text` | foreground | Text |
| `accent`, `on_accent` | ANSI colour 4; black or white, whichever reads better on it | Primary action, focus, on state |

**Dracula is the default and Alucard is its light half**, following the system unless the user picks
one, with the values in hideTerm's `crates/hideterm-config/src/theme.rs`. A theme is a foreground, a
background and sixteen ANSI colours, so a hideTerm theme works in hideGit:

| Role | ANSI colour | Dracula |
|---|---|---|
| `accent` | 4 | `#bd93f9` |
| `danger`, removed lines | 1 | `#ff5555` |
| `success`, added lines | 2 | `#50fa7b` |
| `warning` | 3 | `#f1fa8c` |
| Graph lanes, in order | 4, 6, 2, 13, 11, 14 | purple, cyan, green, bright pink, bright yellow, bright cyan |

Diff backgrounds and the selection are those colours mixed into the background. Two promises hold
whatever the palette: text meets WCAG AA (4.5:1) where hideTerm asks for 3:1, so `muted` is pushed
toward the foreground when a theme needs it, and lanes stay apart under deuteranopia and
protanopia. The tests in `theme.rs` assert both and keep doing so. The lane order was measured: with
ANSI 5 and 3 in the fourth and fifth places, green and yellow could not be told apart in Alucard. The old `hidegit-dark` and `hidegit-light` names in a
config file select Dracula and Alucard, and custom theme files in today's format keep loading.

**Components**, with hideTerm's measurements:

| Component | Shape |
|---|---|
| Title bar | Owned by the window: tabs in it, 34px, 78px kept clear for the macOS traffic lights, caption buttons drawn on Windows and on Linux without server decorations |
| Button | 28px high, 12px side padding, 6px radius, 1px `border`, `card` background, `hover` on hover, 12px text |
| Primary, danger | The same button filled with `accent` or `danger` |
| Segmented control | 3px inset, 8px radius, 26px segments, the chosen one filled with `accent` |
| Toggle | 40×22px, 18px knob |
| Stepper | 30px, minus, value, plus |
| Text field | One line, 6px radius, `border` that turns `accent` with focus, input methods supported |
| Key chip | 6px radius, 1px `border`, `card` background, 12px text |
| Menu, popover | `deferred(anchored())`, 8px radius, `divider` edge, large shadow, 4px inset, kept inside the window |
| Command palette | 560px wide, 60px from the top, 35px rows, over a 25% black backdrop |
| Settings | Its own window: a 210px section list and the section beside it |
| Icons | One-colour SVGs tinted where used, embedded in the binary. No emoji and no icon font |

Body text is the system UI font at 14px, dense rows at 13px or 12px. Hashes, diffs and blame use the
monospaced font.

## The window

Simple first: somebody who has never opened hideGit can commit and push without being shown anything
else. What the application can do beyond that is one click further in, not on the first screen.

![Four mockups: changes, history, the branch selector open, and the empty state in the light theme](./mockups/window.png)

The mockup settles structure and proportion. The components are the ones above, and its shortcuts are
illustrative: the real ones stay as they are.

**One bar, 52px, that answers three questions.** It is also the title bar, so it carries the traffic
lights and drags the window.

| Cell | Shows | Click |
|---|---|---|
| Repository | The open repository | A list of the open ones, then recent ones, with open and clone. It replaces the tabs, and their shortcuts keep working |
| Branch | The branch, or Git's own words when detached or mid-operation | The branch selector |
| Sync | The one thing to do next: fetch, pull N, push N, publish the branch. While it runs, its progress and Cancel | Does it. A menu beside it holds the others, force push with lease among them |

To the right: search and commands, pull request alerts, settings.

**The branch selector replaces the sidebar.** A panel with one search field over four lists: branches
(local, then by remote), pull requests, tags and stashes. Worktrees and submodules get a list of their
own when the repository has any. Everything the sidebar's rows could do is in the row's menu, and
merge and rebase sit at the bottom.

**The left column is 300px, resizable, with two views.** A repository opens on Changes. The view follows
the selection, so the column and the right side never show different things.

- **Changes**: a filter, the files with a checkbox each, and the commit composer always at the bottom.
  **The checkbox is Git's index**, not a selection of our own: ticking stages, unticking unstages, a
  half-ticked box is a partly staged file, and `git add` in a terminal shows up here. When nothing is
  staged the button says **Commit all N files** and stages them first, so the simple path needs no
  knowledge of the index and the label never hides what will happen. Conflicted files come first and
  open the resolver.
- **History**: the commits with their graph beside them, two lines to a commit. The button next to the
  search field widens the graph over the whole window, with one line to a commit and every column, for
  reading a complicated history. The choice is remembered.

**The right side is whatever is selected**: a file's diff, with checkboxes on its lines and stage and
discard on each hunk, or a commit with its message, its files and their diffs.

**An empty working directory says what to do next** instead of showing an empty diff: push, open a
pull request, the review somebody asked for, open in the editor. At most four, and only those that
apply. The strongest one is filled with the accent.

A repository in the middle of a merge, rebase or cherry-pick shows a banner under the bar with
continue, skip and abort, whichever view is open.

## What is new in the release

**Nothing is released until all of this is done.** The next version people download is the finished
one: every step below, and these, which hideGit does not have today. Each goes in with the step that
draws the screen it belongs to.

| New | What it means | Step |
|---|---|---|
| Follows the system's theme | Dracula or Alucard with the system, or one of them always | 3 |
| Every string translatable, and Brazilian Portuguese complete | No literal text in the new views: each string is a catalogue key from the start, because moving about 690 of them later is the work nobody does. Git's own vocabulary stays in both languages | 3 to 8 |
| Suggestions when there is nothing to commit | As described under [The window](#the-window) | 4 |
| Open in the editor, the terminal or the file manager | From a file, a commit's file or the repository. The editor and the terminal are settings, with hideTerm offered when it is installed. Arguments go in a vector, never through a shell | 6 |
| Pictures in diffs | Before and after, side by side, for the formats GPUI can draw | 6 |
| Undo the last commit | A soft reset to the commit's parent, offered right after committing and only while the commit has not been pushed. The message goes back into the composer | 6 |
| Installers | A signed `.dmg`, an Inno Setup installer, `.deb`, `.rpm` and AppImage, and a Homebrew cask after publishing | 9 |

## Steps

### 1. Cut the seams

Still iced, still in `hidegit-ui`, no visible change. Replace the iced types `update` touches:

- `Task` with a type of our own, same constructors (`none`, `done`, `perform`, `stream`, `batch`,
  `chain`, `map`), wrapping a boxed stream. Each item is either a message or a `UiRequest`.
- `UiRequest` for what only a view can do: focus a named field, focus the next one, ask which field
  has focus, write to the clipboard, pick a folder. These replace the `iced::advanced::widget::operate`
  calls, `iced::clipboard::write` and the `rfd` dialogs in `app.rs`.
- `Subscription` with a plain list that says what should be running: one watch per repository, one
  poll timer per repository with its interval, pointer tracking while a divider is held.
- `iced::keyboard::{Key, Modifiers}` with our own, `iced::Color` with an `Rgb` that has `mix`,
  `contrast`, `readable_on` and `ink`, and the resolver's `text_editor::Content` with plain text.
- `iced::highlighter` with `syntect` used directly.
- The canvas caches leave `Hidegit` for the iced view.

One adapter module turns these into iced's types.

**Done when** `rg iced crates/hidegit-ui/src` finds only `widget/`, `screen/`, the adapter and the
render tests, and every existing test passes.

### 2. `hidegit-app`

Move the toolkit-free modules into the new crate. `COMMANDS` and the shortcut table move with them;
only their views stay. `hidegit-ui` re-exports what `hidegit` uses.

**Done when** `cargo tree -p hidegit-app` shows neither iced nor GPUI, and the state tests run there.

### 3. GPUI foundation

`hidegit-gpui` with the pinned dependency, the runtime bridge, the tokens, the icons, the components
above and a gallery window showing each of them in the dark and light themes. The gallery also draws
itself into a PNG without a window (`-- --shot <folder>`), which is how a change to a control is
reviewed, and how the screenshots will be made.

- The bridge polls `hidegit-app` streams on a tokio runtime, because `spawn_blocking` and the forge
  client need one, and hands messages to GPUI's foreground executor. Dropping a repository stops its
  watch and its timer.
- `KeyBinding`s come from the existing keymap, so `[shortcuts]` keeps working.
- CI installs what GPUI needs on Linux (`libx11-xcb-dev`, `libxcb1-dev`, `libfreetype-dev`,
  `libvulkan1`).
- The declared Rust floor goes with this step: GPUI 0.3 needs Rust 1.100. The CI job that checked 1.88
  and the README's claim are gone, and both say "current stable". `rust-version` stays, at 1.100, so an
  older compiler names what it needs.

**Done when** the gallery opens from `cargo run -p hidegit-gpui --example gallery` and each component
has a test that drives it through GPUI's test context.

`cargo run -p hidegit-gpui --features fixtures --example window` opens the window over a made-up
repository, as far as it is built. Both examples take `-- --shot <folder>`, which writes pictures in
each theme instead of opening anything.

### 4. Shell

The bar with its three cells, the repository list, the branch selector, the left column with its two
views and the draggable divider, the empty state, banners, toasts and the welcome screen. Every rule
UI_SPEC gives the sidebar has a home in the selector: ahead and behind, worktrees, submodules, pull
requests, the row actions. What the sync cell offers is decided in `hidegit-app`, with a test for each
state.

### 5. Commit graph

Both forms of History: in the column, and widened over the window. `layout_visible()` and the row
arithmetic stay in `hidegit-app`. The view paints only visible rows, with lanes, merges and badges as
paths and quads. Scrollbar, hit testing, badge dragging and the overflow indicator behave as they do
now.

**Done when** scrolling a 100,000-commit repository stays at 60fps, measured on a Mac.
It does: the figures are in [COMMIT_GRAPH.md](./COMMIT_GRAPH.md#performance).

### 6. Detail, diff, staging, blame

The commit detail with its file filter, unified and side-by-side diffs with highlighting, staging by
file, hunk and line with the checkboxes described above, the commit composer, and blame. Needs a multi-line text area with selection,
clipboard, undo and input methods, which GPUI does not provide. Long diffs are virtualised.

### 7. Layers and settings

Confirmations, prompts, action sheets, the command palette, commit search, the shortcut reference, the
device-flow dialog and the settings window. Action sheets become menus anchored to the row they came
from, which UI_SPEC wanted and iced could not do. The keyboard rules for modals do not change.

### 8. History editing and pull requests

The conflict resolver with its editable result pane, the rebase plan editor with row dragging, and the
pull request panel and detail.

### 9. Switch over and remove iced

- Window geometry, menu bar, panic reports, update check, window icon and command-line arguments under GPUI.
  `cx.set_menus` replaces `muda`, still built from `COMMANDS`; Windows and Linux get the same items
  from a button in the title bar.
- GPUI becomes the only interface: delete the iced views, `muda`, the `gpui` feature and `HIDEGIT_UI`,
  and rename `hidegit-gpui` to `hidegit-ui`.
- Packages, screenshots, README, ARCHITECTURE, UI_SPEC, CONTRIBUTING and
  CLAUDE.md describe the result. An ADR supersedes 0009. This file goes.

**Done when** `cargo tree --workspace` has no iced, and the macOS bundle has been used for a full pass
over UI_SPEC.

### Release like the siblings

Independent of the steps above and shipped on the iced interface first, so that the packaging is
proven before the interface changes under it. hideTerm's `scripts/` and
`.github/workflows/release.yml` are the reference.

- **macOS, on the maintainer's Mac.** `scripts/release.sh` checks the tree, builds both
  architectures, signs with the Developer ID certificate and the hardened runtime, notarizes and
  staples the application and then the `.dmg`, puts it in a draft release and pushes the tag. The
  notary key is named in `scripts/release.env`, which is ignored by Git. No certificate or key goes
  into the repository or its secrets.
- **Windows and Linux, on GitHub.** The tag's workflow builds the zip and an Inno Setup installer for
  the current user, and the tarball, AppImage, `.deb` and `.rpm`. It adds them and the checksums to
  the draft and publishes it. The workflow's macOS job goes. The installers are written; the Windows one
  has not run yet, because only that workflow can build it.
- The checks the workflow makes today stay: the tag against the manifest, `+crt-static` on Windows,
  and running the AppImage before it is published.
- A cask in the family's Homebrew tap follows the first notarized release.

[RELEASING.md](./RELEASING.md), the README and the release notes stop saying that macOS downloads are
unsigned in the release where that becomes true. Windows stays unsigned, as hideTerm is.

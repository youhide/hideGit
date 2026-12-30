<div align="center">

<img src="./assets/icon.svg" width="112" alt="hideGit logo">

# hideGit

**Git, without the ceremony.**

A native Git client for macOS, Windows and Linux, written in Rust, with pull request alerts built in.

**[Website](https://youhide.github.io/hideGit/)** · **[Download](https://github.com/youhide/hideGit/releases)** · **[Documentation](https://youhide.github.io/hideGit/docs/)** · **[Roadmap](./docs/ROADMAP.md)**

[![CI](https://github.com/youhide/hideGit/actions/workflows/ci.yml/badge.svg)](https://github.com/youhide/hideGit/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)
[![Rust stable](https://img.shields.io/badge/rust-stable-orange?logo=rust)](https://www.rust-lang.org)
![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey)
![Status](https://img.shields.io/badge/status-pre--alpha-yellow)

<img src="./site/assets/window.png" width="860" alt="hideGit's window: changed files and the commit form on the left, the selected file's diff on the right, and one bar on top with the repository, the branch and the sync button.">

</div>

> [!NOTE]
> hideGit is young, and already does ordinary work every day. 0.2.0 is about
> [several repositories](./docs/releases/0.2.0.md) that belong together: see them as one, and take a change through all
> of them.
> [0.2.1](./docs/releases/0.2.1.md) goes over every screen, and repairs what was wrong with the keyboard, in small
> windows and in the questions that hideGit asks. [0.2.2](./docs/releases/0.2.2.md) makes a tick what goes into the
> commit, at once, and [0.2.3](./docs/releases/0.2.3.md) folds the list of repositories and ignores a file from its menu.
> [0.2.4](./docs/releases/0.2.4.md) keeps every workspace in that list, and opens no terminal on Windows.
> [0.2.5](./docs/releases/0.2.5.md) discards all changes at once, and signs in to GitHub from the settings.
> [0.2.6](./docs/releases/0.2.6.md) repairs the buttons of the windows on Windows.
> [0.3.0](./docs/releases/0.3.0.md) finds lost commits in the reflog, hides changes of whitespace, takes lines with the
> keyboard, shows the pull requests of the project from a fork, and says what it is doing while it does it.
>
> **If you have 0.0.3, update.** Showing the diff of some files there stops the window from answering and uses
> up memory: a block comment after an expression in JavaScript, as in `a = b /* c */`, is enough. On Linux it
> also keeps the processor busy while nothing changes.

## Why hideGit

- **Simple first.** See what changed, commit it, push it. The graph, the rebase and the conflict
  resolver are there when you need them.
- **Your Git, not a copy of it.** Everything that writes runs through your own `git`, so credential
  helpers, hooks, submodules and LFS behave the way you configured them.
- **It never pretends.** When Git refuses, you see Git's own words. A rejected push shows its hint, a
  checkout that would overwrite your work lists the files, and nothing is retried with `--force`.
- **No account, no telemetry.** Sign in to GitHub only if you want pull requests. The token stays in
  your system's keychain.

## What it does

**Everyday work**
- Clone, fetch, pull and push, over HTTPS and SSH, with progress you can watch and cancel
- Asked in a dialog for what Git would ask in a terminal: a password, a passphrase, whether to trust a server
- Choose what goes into a commit, or discard it, by file, by hunk or by line; commit, amend, and undo the last commit
- Commits and tags signed with your SSH or GPG key, where your Git is set up to
- Branches, tags, stashes, remotes, worktrees and submodules
- A file, its folder or all like it added to `.gitignore` from its menu
- Several repositories open at once, in a list that folds

**Several repositories, or several packages**
- A workspace: a repository with others in its folders, found by itself, with an overview of them all
- Fetch all, pull all where nothing of yours is in the way, and clone all from a list that you commit
- One task in several repositories: a branch, a commit and a pull request in each, linked to one another
- The changes and the history of a monorepo by package

**History**
- A commit graph with one colour per branch line, benchmarked on 100,000 commits
- Search by message, author or hash, and blame any file at any revision
- Syntax-highlighted diffs, unified or side by side
- Merge, rebase, cherry-pick, revert and reset
- Interactive rebase with a plan: reorder, squash, fixup, edit and drop, and nothing runs until you
  start it
- A three-pane conflict resolver, so a rebase that stops three times is finished without a terminal

**Pull requests on GitHub**
- Open pull requests with their review and CI state
- Desktop notifications for a review request, a CI failure or a new conflict, and a click goes to the pull request

**The rest**
- Tells you when there is a newer hideGit, and installs it when you say so
- Dark and light themes that follow your system, and your own; a command palette; shortcuts you can remap
- Opens a repository or a file in your editor, your terminal or the file manager
- Pictures in a diff, before and after; Git LFS files shown as sizes instead of pointers
- In English and in Brazilian Portuguese, after your system's language
- Every screen has names and text for a screen reader

### What it does not do yet

- **Pull requests are GitHub only.** Any other server works for fetching and pushing.
- **Several repositories are never one step.** A commit that is refused in one leaves the others made. There is no push
  for a whole workspace, and pull requests are not merged together.
- **With an SSH older than OpenSSH 8.4, hideGit cannot ask for a passphrase.** Git for Windows has a newer one. A
  Windows that is not up to date may not, if you told Git to use that one.
- **What a screen reader gets is not complete.** A text field is read as a whole and not letter by letter, the
  lines of the graph are not described, and on Linux a button that is off sounds like one that is on.
- **A repository whose files are in another folder is not opened**, as `core.worktree` can make one.
- **The Windows build is not signed.**

How to use it all is in [the guide](https://youhide.github.io/hideGit/docs/). The
[roadmap](./docs/ROADMAP.md) has the detail, milestone by milestone.

## What it looks like

<table>
  <tr>
    <td width="50%">
      <img src="./site/assets/history.png"
           alt="The history in hideGit's column: a coloured line for each line of development, with the selected commit's message, its files and the diff of one of them on the right.">
      <p><strong>The history</strong>, with the selected commit and its diff.</p>
    </td>
    <td width="50%">
      <img src="./site/assets/branches.png"
           alt="The branch panel open over the window, with a search field and tabs for branches, tags, stashes and remotes.">
      <p><strong>The branches</strong>, with tags, stashes, remotes and worktrees beside them.</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="./site/assets/window-light.png"
           alt="The changes in hideGit's light theme.">
      <p><strong>The light theme</strong>, designed rather than inverted.</p>
    </td>
    <td width="50%">
      <img src="./site/assets/palette.png"
           alt="The command palette, listing the commands in groups, each with its keyboard shortcut on the right.">
      <p><strong>The command palette</strong>, which shows each command's shortcut.</p>
    </td>
  </tr>
  <tr>
    <td colspan="2">
      <img src="./site/assets/workspace.png"
           alt="The overview of a workspace: five repositories, each with its branch, its changes and what there is to push and pull, and on the left one task in three of them.">
      <p><strong>A workspace</strong>: several repositories as one, with a task in three of them.</p>
    </td>
  </tr>
</table>

## Requirements

hideGit works through Git itself. Whatever changes a repository or talks to a remote (commit, fetch,
push, merge, rebase) is done by the `git` program, so the result is the one you would get in a terminal, and
your credential helpers, hooks, submodules, Git LFS and SSH agent work as you have them set up.

History, status, diffs and blame are read inside hideGit, with
[gitoxide](https://github.com/GitoxideLabs/gitoxide), a Git implementation in Rust. That starts no
process for each read, which is what keeps a long history quick to scroll. The reasoning is in
[ADR-0002](./docs/adr/0002-git-backend-hybrid.md).

The macOS and Windows packages carry a Git too, for a machine that has none or
one older than 2.39 ([ADR-0011](./docs/adr/0011-a-git-of-our-own-in-reserve.md)). On Linux, and
in a build from source, Git has to be installed.

| | Minimum |
|---|---|
| Git | 2.30 or newer, on `PATH`, where hideGit does not bring one |
| Rust | current stable (to build from source) |
| Platforms | macOS 11+, Windows 10+, Linux with Vulkan / OpenGL 3.3 |

## Installing

On macOS, with [Homebrew](https://brew.sh):

```sh
brew install --cask youhide/tap/hidegit
```

Or download the file for your platform from
[the releases page](https://github.com/youhide/hideGit/releases/latest):

| Platform | File |
|---|---|
| macOS 11+, Intel and Apple Silicon | `hideGit-<version>-macos-universal.dmg` |
| Windows 10+ | `hideGit-<version>-windows-x86_64-setup.exe`, or `hidegit-<version>-windows-x86_64.zip` |
| Debian 12, Ubuntu 22.04 and newer | `hidegit_<version>_amd64.deb` |
| Fedora | `hidegit-<version>-1.x86_64.rpm` |
| Other Linux, glibc 2.35 or newer | `hideGit-<version>-x86_64.AppImage`, or `hidegit-<version>-linux-x86_64.tar.gz` |

After that hideGit [updates itself](./docs/adr/0015-hidegit-replaces-itself.md), when you press Install. The
`.deb`, the `.rpm` and the Windows `.zip` are the exception: it says that there is a newer version, and you get
it the way you got the first.

- **macOS** — open the disk image and drag hideGit to Applications. It is signed and notarized.
- **Windows** — run the installer, which installs for you alone and asks for no administrator rights, or unzip
  the archive and run `hidegit.exe`. Neither is signed, so SmartScreen says "Windows protected your PC"; choose
  **More info** → **Run anyway**.
- **Linux** — install the `.deb` or the `.rpm` with your package manager, which brings what hideGit needs.
  Or `chmod +x` the AppImage and run it, with nothing to unpack. Or
  take the tarball, run `./hidegit`, and `PREFIX=~/.local ./install.sh` for a launcher entry and icons.

  The AppImage carries the keyboard library, and the tarball does not: it needs libxkbcommon with its X11
  half, which Debian and Ubuntu call `libxkbcommon-x11-0`. Both take the graphics driver from your
  distribution, because a bundled one runs only on the machine that built it. Without a GPU, as in most
  virtual machines, hideGit draws with OpenGL and needs EGL: `libegl1` on Debian and Ubuntu,
  `mesa-libEGL` on Fedora.

  With the AppImage or the tarball, choosing a folder in hideGit needs `xdg-desktop-portal` and a backend for your
  desktop, which GNOME and KDE usually have already. Without them, open a repository with `hidegit /path/to/it`.

Every release carries a `SHA256SUMS.txt` to check a download against. There is no Flatpak: a sandbox cannot see the credential helpers, hooks and LFS
setup that hideGit deliberately borrows from your own `git`. See
[RELEASING.md](./docs/RELEASING.md#why-there-is-no-flatpak).

## Building from source

```sh
git clone https://github.com/youhide/hideGit
cd hideGit
cargo run --release                      # opens the last repository
cargo run --release -- /path/to/a/repo   # opens a repository straight away
```

On macOS and Windows no C is compiled, a consequence of choosing gitoxide over libgit2. On Linux one
small library is, with the C compiler that Rust links with, and you will also need the development packages that [ci.yml](./.github/workflows/ci.yml) installs, or your
distribution's equivalents.

### Installing locally

For a build from source that behaves like an installed application rather than a binary in
`target/`.

**macOS.** A window icon does nothing here — macOS has no per-window icons and reads the Dock icon
from an application bundle — so there is a task that builds one:

```sh
cargo build --release
cargo run -p xtask -- bundle-macos       # target/release/bundle/hideGit.app
```

The bundle is ad-hoc signed, which is what lets it run on Apple Silicon at all; it is not notarised.
A bundle you built yourself was never downloaded, so it carries no quarantine attribute and
Gatekeeper stays out of the way.

**Linux.** Installs the binary, a `.desktop` entry and the hicolor icon set. `PREFIX` defaults to
`/usr/local`; point it at `~/.local` to avoid needing root, and pass `uninstall` to reverse it:

```sh
cargo build --release
PREFIX=~/.local ./packaging/linux/install.sh
```

The `.desktop` entry matters more than it sounds: Wayland ignores window icons and identifies an
application by matching its `app_id` against an installed entry, so on Wayland this is what puts the
icon in the overview and the dock.

**Windows.** The icon is linked into `hidegit.exe` at build time, so `cargo build --release` is
enough for Explorer, the taskbar and Alt-Tab to show it. There is nothing else to install.

## Built with

| | |
|---|---|
| [GPUI](https://gpui.rs) `0.3` | The interface, drawn on the GPU — see [ADR-0010](./docs/adr/0010-gpui-for-the-ui.md) |
| [gitoxide (`gix`)](https://github.com/GitoxideLabs/gitoxide) `0.86` | Git read operations, in pure Rust |
| `git` | Push, merge, rebase — see [ADR-0002](./docs/adr/0002-git-backend-hybrid.md) |
| [dugite-native](https://github.com/desktop/dugite-native) `2.56.1` | The Git in reserve on macOS and Windows |
| [octocrab](https://github.com/XAMPPRocky/octocrab) `0.54` | GitHub API client, and the device flow ([M4](./docs/ROADMAP.md#m4--pull-request-alerts)) |
| [keyring](https://github.com/open-source-cooperative/keyring-rs) `4` | Tokens in the OS keychain — never in a file, never in a log |
| [mac-usernotifications](https://github.com/hoodie/mac-usernotifications) `0.3`, [tauri-winrt-notification](https://github.com/tauri-apps/winrt-notification) `0.8`, [notify-rust](https://github.com/hoodie/notify-rust) `4` | Native desktop notifications on macOS, Windows and Linux — see [ADR-0021](./docs/adr/0021-a-notification-library-for-each-system.md) |

## Documentation

| Document | What it covers |
|---|---|
| [ARCHITECTURE](./docs/ARCHITECTURE.md) | Crate layout, the `GitBackend` seam, forge integration, concurrency, known limits |
| [ROADMAP](./docs/ROADMAP.md) | Milestones M0–M6 with acceptance criteria |
| [UI_SPEC](./docs/UI_SPEC.md) | Screens, state and message shapes, keyboard shortcuts, theming |
| [COMMIT_GRAPH](./docs/COMMIT_GRAPH.md) | Lane assignment algorithm and rendering |
| [RELEASING](./docs/RELEASING.md) | How a release is cut, signed and published |
| [ADRs](./docs/adr/README.md) | Why each major technical decision was made |
| [pictures.sh](./scripts/pictures.sh) | Draws the images above from the application itself. Run it again when a change alters what they show |

## Contributing

Contributions are welcome — the project is early enough that foundational decisions are still
open to argument. Start with [CONTRIBUTING.md](./CONTRIBUTING.md), and read
[the ADRs](./docs/adr/README.md) before proposing a change to an architectural choice.

By participating you agree to the [Code of Conduct](./CODE_OF_CONDUCT.md).
Security issues: please follow [SECURITY.md](./SECURITY.md) rather than opening a public issue.

## License

Licensed under either of [Apache License, Version 2.0](./LICENSE-APACHE) or
[MIT license](./LICENSE-MIT), at your option. Versions up to 0.0.3 were released under GPL-3.0, and those copies
stay under it.

The macOS and Windows packages also carry Git, a separate program under GPL-2.0, with its licence beside it.
Every package has a `LICENSES.txt` (`copyright` on Linux) with the licences of the libraries hideGit is made with.

The Linux build carries DejaVu Sans and DejaVu Sans Mono, for a machine with no fonts, under
[their own licence](./assets/fonts/LICENSE-DejaVu.txt).

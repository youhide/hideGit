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

<img src="./site/assets/window.png" width="860" alt="hideGit's new window: changed files and the commit form on the left, the selected file's diff on the right, and one bar on top with the repository, the branch and the sync button.">

<sub>The new interface, which the next release brings. <a href="#what-it-looks-like-today">What the current release looks like</a>.</sub>

</div>

> [!NOTE]
> hideGit is pre-alpha, and already does ordinary work every day. The code here has a new interface, on
> [GPUI](https://gpui.rs) and with the look it shares with its sibling
> [hideTerm](https://github.com/youhide/hideTerm). It is not in a release yet: 0.0.3 has the old one.
> [The plan](./docs/GPUI_MIGRATION.md) says what is left.
>
> **Known problems in 0.0.3**, both fixed in the code and in the next release:
>
> - Showing the diff of some files stops the window from answering and uses up memory. A block comment
>   after an expression in JavaScript, as in `a = b /* c */`, is enough.
> - On Linux it reads an open repository over and over while nothing changes. Left alone for a minute it
>   kept half a processor core busy with 11 commits, and more than three with 100,000. Close it when you
>   are not using it.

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
- Clone, fetch, pull and push, with progress you can watch and cancel
- Stage, unstage and discard by file, by hunk or by line; commit and amend
- Branches, tags, stashes, remotes, worktrees and submodules
- Several repositories open at once

**History**
- A commit graph with one colour per branch line, benchmarked on 100,000 commits
- Search by message, author or hash, and blame any file at any revision
- Syntax-highlighted diffs, unified or side by side
- Merge, rebase, cherry-pick, revert and reset, with the reflog for when it was a mistake
- Interactive rebase with a plan: reorder, squash, fixup, edit and drop, and nothing runs until you
  start it
- A three-pane conflict resolver, so a rebase that stops three times is finished without a terminal

**Pull requests on GitHub**
- Open pull requests with their review and CI state
- Desktop notifications for a review request, a CI failure or a new conflict

**The rest**
- Dark and light themes, and your own; a command palette; shortcuts you can remap
- Git LFS files shown as sizes instead of pointers
- In English, with the settings in Brazilian Portuguese too; the rest of the translation is
  [on the way](./docs/GPUI_MIGRATION.md#what-is-new-in-the-release)

### What it does not do yet

- **Pushing over SSH with a passphrase, or over HTTPS with a credential helper, is not verified.** It
  should work, because your own `git` does it, but every remote in the test suite is a local path.
- **Pull requests are GitHub only.**
- **Screen readers cannot read it.** The current toolkit has no support for them.
- **The Windows build is not signed**, and has no installer.

The [roadmap](./docs/ROADMAP.md) has the detail, milestone by milestone.

## What it looks like today

These are the current release, opened on hideGit's own repository.

<table>
  <tr>
    <td width="50%">
      <img src="./docs/screenshots/graph.png"
           alt="hideGit showing a repository's commit graph, with coloured lanes for each line of development, the selected commit's message and file list below it, and a syntax-highlighted diff on the right.">
      <p><strong>The commit graph</strong>, with the selected commit and its diff.</p>
    </td>
    <td width="50%">
      <img src="./docs/screenshots/staging.png"
           alt="The working directory with nothing to commit: the graph above, and below it the commit form with a summary, a description, and the amend and sign-off boxes.">
      <p><strong>The working directory</strong>, with everything committed.</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="./docs/screenshots/light-theme.png"
           alt="The same commit graph and diff in hideGit's light theme.">
      <p><strong>The light theme</strong>, designed rather than inverted.</p>
    </td>
    <td width="50%">
      <img src="./docs/screenshots/command-palette.png"
           alt="The command palette open over the working directory, listing commands grouped under Repositories, Remotes, Working directory and History, each with its keyboard shortcut on the right.">
      <p><strong>The command palette</strong>, which shows each command's shortcut.</p>
    </td>
  </tr>
</table>

## Requirements

hideGit reads repositories with gitoxide and runs `git` for everything that writes: `push`, `merge`,
`rebase`. gitoxide does not implement `push` yet, and running your own `git` means hideGit inherits
your credential helpers, hooks, submodules, Git LFS and SSH agent configuration exactly as you have
them configured. The reasoning is in [ADR-0002](./docs/adr/0002-git-backend-hybrid.md).

From the next release, the macOS and Windows packages carry a Git too, for a machine that has none or
one older than 2.39 ([ADR-0011](./docs/adr/0011-a-git-of-our-own-in-reserve.md)). On Linux, and
in a build from source, Git has to be installed.

| | Minimum |
|---|---|
| Git | 2.30 or newer, on `PATH`, where hideGit does not bring one |
| Rust | current stable (to build from source) |
| Platforms | macOS 11+, Windows 10+, Linux with Vulkan / OpenGL 3.3 |

## Installing

Download the archive for your platform from
[the releases page](https://github.com/youhide/hideGit/releases):

| Platform | File |
|---|---|
| macOS 11+, Intel and Apple Silicon | `hideGit-<version>-macos-universal.dmg` |
| Windows 10+ | `hidegit-<version>-windows-x86_64.zip` |
| Debian 12, Ubuntu 22.04 and newer | `hidegit_<version>_amd64.deb` |
| Fedora | `hidegit-<version>-1.x86_64.rpm` |
| Other Linux, glibc 2.35 or newer | `hideGit-<version>-x86_64.AppImage`, or `hidegit-<version>-linux-x86_64.tar.gz` |

- **macOS** — open the disk image and drag hideGit to Applications. It is signed and notarized.
  Releases up to 0.0.3 were neither, and came as a `.zip`: for those, allow the first launch under
  System Settings → Privacy & Security → **Open Anyway**.
- **Windows** — unzip and run `hidegit.exe`. It is not signed, so SmartScreen says "Windows protected
  your PC"; choose **More info** → **Run anyway**.
- **Linux** — install the `.deb` or the `.rpm` with your package manager, which brings what hideGit needs.
  Releases up to 0.0.3 have neither. Or `chmod +x` the AppImage and run it, with nothing to unpack. Or
  take the tarball, run `./hidegit`, and `PREFIX=~/.local ./install.sh` for a launcher entry and icons.

  The AppImage carries the keyboard library, and the tarball does not: it needs libxkbcommon with its X11
  half, which Debian and Ubuntu call `libxkbcommon-x11-0`. Both take the graphics driver from your
  distribution, because a bundled one runs only on the machine that built it. Without a GPU, as in most
  virtual machines, hideGit draws with OpenGL and needs EGL: `libegl1` on Debian and Ubuntu,
  `mesa-libEGL` on Fedora.

Every release carries a `SHA256SUMS.txt` to check a download against. There is no
Windows installer yet, and no Flatpak: a sandbox cannot see the credential helpers, hooks and LFS
setup that hideGit deliberately borrows from your own `git`. See
[RELEASING.md](./docs/RELEASING.md#why-there-is-no-flatpak).

## Building from source

```sh
git clone https://github.com/youhide/hideGit
cd hideGit
cargo run --release                      # opens the welcome screen
cargo run --release -- /path/to/a/repo   # opens a repository straight away
```

No C toolchain is needed — a consequence of choosing gitoxide over libgit2. On Linux you will also
need the development packages that [ci.yml](./.github/workflows/ci.yml) installs, or your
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
| [notify-rust](https://github.com/hoodie/notify-rust) `4` | Native desktop notifications |

## Documentation

| Document | What it covers |
|---|---|
| [ARCHITECTURE](./docs/ARCHITECTURE.md) | Crate layout, the `GitBackend` seam, forge integration, concurrency, known limits |
| [ROADMAP](./docs/ROADMAP.md) | Milestones M0–M6 with acceptance criteria |
| [GPUI_MIGRATION](./docs/GPUI_MIGRATION.md) | The move to GPUI: the new window, the design system and the order of work |
| [UI_SPEC](./docs/UI_SPEC.md) | Screens, state and message shapes, keyboard shortcuts, theming |
| [COMMIT_GRAPH](./docs/COMMIT_GRAPH.md) | Lane assignment algorithm and rendering |
| [RELEASING](./docs/RELEASING.md) | How a release is cut, signed and published |
| [ADRs](./docs/adr/README.md) | Why each major technical decision was made |
| [screenshots](./docs/screenshots/README.md) | How the images above are taken, and how to retake them |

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

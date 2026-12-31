# Releasing

The macOS application is built, signed and notarized on a Mac. GitHub builds the Windows and Linux
packages and publishes the release. It is the process
[hideTerm](https://github.com/youhide/hideTerm) uses.

## Cutting a release

1. Bump `version` under `[workspace.package]` in `Cargo.toml`, and that of the crates below it, commit, and get it onto `main`.
2. On a Mac, from an up-to-date `main`:

```sh
scripts/release.sh
```

It refuses to start from a dirty tree, another branch, an unpushed commit or a version that is already
tagged. It then builds both architectures, packages `hideGit.app` in a `.dmg` with
[`scripts/package-macos.sh`](../scripts/package-macos.sh), creates a draft release holding it, and
pushes the tag. The tag runs [`.github/workflows/release.yml`](../.github/workflows/release.yml), which
adds the Windows and Linux packages and a `SHA256SUMS.txt` and publishes the draft.

### What the Mac needs

- A **Developer ID Application** certificate in a keychain that is unlocked.
- `scripts/release.env`, which Git ignores, naming an App Store Connect API key:

```sh
NOTARY_KEY=/path/to/AuthKey_XXXXXXXXXX.p8
NOTARY_KEY_ID=XXXXXXXXXX
NOTARY_ISSUER=00000000-0000-0000-0000-000000000000
```

- `jq` and the `gh` command line, signed in.
- A network connection, for the Git that travels in the application: `scripts/fetch-git.sh` downloads it
  at a fixed version and checks it against a hash.
- A shell in which that keychain is open. macOS opens the login keychain for each session apart, so over SSH, or from a
  tool's own shell, it is locked and `codesign` fails with `errSecInternalComponent`. Either unlock it in the same
  terminal, or keep the certificate in a keychain of its own, which holds nothing else, comes first in
  `security list-keychains` and is opened by the shell's start-up file.

Neither the certificate nor the key is given to GitHub, and that is the reason the macOS build is not
a job there.

A signature carries a time from Apple's timestamp service, which fails now and then. The packaging script asks again
four times, over two and a half minutes. Any other error of `codesign` ends the release at once.

The tag and the manifest version have to agree. A mismatch fails the first job, before anything
compiles, because the macOS bundle takes its `CFBundleShortVersionString` from the manifest and
would otherwise ship a version string that contradicts its own download URL.

To test a change to the workflow without publishing, run it from the Actions tab
(`workflow_dispatch`). The same packages get built and uploaded as workflow artifacts, kept for a day, and the
publishing job is skipped. `scripts/package-macos.sh VERSION` does the same for the `.dmg`, once both
architectures are built; without a certificate it leaves the ad-hoc signature in place.

What is new goes in `docs/releases/<version>.md`. The release has it first, then
[`packaging/release-notes.md`](../packaging/release-notes.md) with the downloads, then GitHub's list of changes.

Up to 0.0.3 every release was a pre-release. From 0.1.0 they are not, so `/releases/latest` works, and Homebrew
finds them. The cask is in [youhide/homebrew-tap](https://github.com/youhide/homebrew-tap), which looks for a new
release every six hours. To skip the wait: `gh workflow run update.yml --repo youhide/homebrew-tap`.

### What an installed hideGit expects of a release

It [replaces itself](./adr/0015-hidegit-replaces-itself.md) with what it finds here, so these cannot change
without leaving somebody behind:

- The tag is `v<version>`, and `hidegit --version` and the macOS bundle say the same version.
- The names of the files end as in the table below.
- The macOS application keeps its identifier and is signed by the same Developer ID team.
- The Windows installer understands `/reopen=yes`.

## What ships

| Platform | Archive | Contents |
|---|---|---|
| macOS 11+ | `hideGit-<version>-macos-universal.dmg` | `hideGit.app`, signed and notarized, universal — one download for Intel and Apple Silicon — with a Git in reserve |
| Windows 10+ | `hideGit-<version>-windows-x86_64-setup.exe` | an installer for the current user, in English and Brazilian Portuguese, with a Git in reserve |
| Windows 10+ | `hidegit-<version>-windows-x86_64.zip` | `hidegit.exe`, statically linked against the MSVC runtime, and a Git in reserve |
| Debian, Ubuntu 22.04+ | `hidegit_<version>_amd64.deb` | what `install.sh` installs, under `/usr`, requiring Git 2.30 |
| Fedora | `hidegit-<version>-1.x86_64.rpm` | the same files |
| Linux, glibc 2.35+ | `hideGit-<version>-x86_64.AppImage` | one file: binary, `.desktop` entry and icons, run in place |
| Linux, glibc 2.35+ | `hidegit-<version>-linux-x86_64.tar.gz` | binary, `install.sh`, `.desktop` entry, hicolor icons |

Some decisions in there are not obvious:

- **The Git in reserve has to be kept current.** A Git, Git LFS or Git Credential Manager security fix
  means a new version in `scripts/fetch-git.sh` and in `packaging/git`, and a hideGit release
  ([ADR-0011](./adr/0011-a-git-of-our-own-in-reserve.md)).
- **Universal on macOS**, built by compiling both targets and fusing them with `lipo`, rather than
  publishing two files someone has to choose between while not knowing which Mac they have.
- **`hidegit.exe` is a program with windows** and not one for a terminal, or Windows opens one behind it. So it writes
  nothing in the terminal that it is started from, `--version` and the log included, unless that goes to a file or a pipe.
  Every command that it runs and that writes to a terminal goes through `without_a_terminal`, or it would open one of its own.
- **`+crt-static` on Windows.** Without it the executable needs a Visual C++ redistributable that a
  clean Windows install does not have, and the first thing a new user meets is a missing-DLL dialog.
- **Linux builds on `ubuntu-22.04`, not `ubuntu-latest`.** A binary linked against a newer glibc will
  not start on an older distribution; the reverse is fine. The runner picks the floor, for the
  AppImage as much as for the tarball.
- **The AppImage carries the keyboard libraries and nothing that draws.** `linuxdeploy` copies what
  `ldd` reports, less a list of what has to be the host's: that leaves libxkbcommon, its X11 half and
  what they need. libwayland, libEGL and libvulkan are opened at run time and come from the
  distribution, because they have to match its drivers. Forcing them in is the classic way to produce
  an AppImage that starts on the machine that built it and nowhere else. Both of the tools that build
  it are pinned: `linuxdeploy`, and the runtime the file starts with.
- **The `.deb` and the `.rpm` name the windowing libraries by hand**
  ([`packages.sh`](../packaging/linux/packages.sh)). They are opened at run time, so the tools that
  read a binary's dependencies do not see them. The release job installs the `.deb` on Ubuntu before
  publishing, which is what catches a package name that does not exist.
- **The licences travel with the packages**, in one `LICENSES.txt`: hideGit's own, that of the fonts below,
  and the text of every library that is compiled in, which most of them ask for. `cargo run -p xtask --
  licences TARGET` writes it from `Cargo.lock`, and stops at a library whose licence it has no text for. In
  the macOS application it is in `Contents/Resources`; the `.deb`, the `.rpm` and the AppImage have it as
  `usr/share/doc/hidegit/copyright`.
- **The Linux binary carries four small fonts**, 165 KB of DejaVu cut down by
  [`subset-fonts.sh`](../scripts/subset-fonts.sh), and uses them only on a machine that has none of the
  families GPUI looks for, or no DejaVu Sans Mono for code. Without them hideGit would stop as its
  window opens. See [assets](../assets/README.md#fonts).
- **Without a GPU, hideGit draws with OpenGL.** Both drivers are then Mesa's and run on the processor.
  GPUI takes Vulkan, whose windows stay black with the Mesa of Ubuntu 22.04 and Debian 12, so hideGit
  starts itself again with no Vulkan to find. `HIDEGIT_SOFTWARE_DRIVER=vulkan`, or any variable of the
  Vulkan loader, turns that off. With Vulkan alone it stays with Vulkan. With neither it says so, on
  the terminal and in a notification, and exits with 1.
- **Without a display or a usable `git`, it exits with 1** and says which on stderr. GPUI would run on
  with no window otherwise, when neither `WAYLAND_DISPLAY` nor `DISPLAY` is set.
- **The Windows installer keeps one `AppId` for ever.** It is how a new version finds the installed
  one and upgrades it instead of sitting beside it.
- **No certificate is involved.** An AppImage is unsigned, exactly like the tarball beside it.
- **The release job runs the AppImage before publishing it.** `--version` returns before any window
  opens, so it exercises the AppRun and the extraction path on a machine with no display — which
  `linuxdeploy` exiting 0 does not.

## Why there is no Flatpak

Not cost, and not effort: **a Flatpak sandbox takes away the thing ADR-0002 chose the architecture
for.**

Every write hideGit performs is `Command::new("git")` resolved from `PATH`
(`crates/hidegit-core/src/process.rs`). Inside a Flatpak that resolves to the *runtime's* git, and
[ADR-0002](./adr/0002-git-backend-hybrid.md) lists what the user's git brings that the runtime's does
not:

| What the user configured | Where it lives | Inside the sandbox |
|---|---|---|
| Credential helpers — `libsecret`, `manager`, `!gh auth git-credential` | host binaries named in `~/.gitconfig` | **absent**, and `GIT_TERMINAL_PROMPT=0` turns that into a failed push rather than a prompt |
| Hooks — `pre-commit` running `npx`, `python3`, `husky` | host interpreters | **absent** |
| `.gitattributes` filters, Git LFS | host binaries | **absent**; an LFS checkout produces pointer files |
| SSH agent | `SSH_AUTH_SOCK`, already inherited | works, given `--socket=ssh-auth` |

Three of those four are the exact list ADR-0002 gives as the reason writes go through the CLI at all:
they "work exactly as the user has already configured them — inherited, not reimplemented". A Flatpak
that quietly cannot push over HTTPS, cannot run a repository's hooks and turns LFS files into
pointers is not a package worth shipping.

There are three ways out, and choosing between them is a maintainer's decision rather than a
packaging detail:

1. **`--talk-name=org.freedesktop.Flatpak`, and run every `git` through `flatpak-spawn --host`.**
   Restores all of it. The cost is that the sandbox then permits arbitrary host command execution —
   a sandbox in name only — and `hidegit-core` has to know it is inside a Flatpak and spawn a
   different program, which is an architectural change ADR-0002 would need to be superseded to make.
2. **Ship against the runtime's git and accept the losses.** Cheapest to build, and it contradicts
   the ADR without saying so to the person whose push just failed.
3. **Do not ship a Flatpak.** The AppImage already covers "one file, nothing to install", and it has
   none of these problems because it is not sandboxed.

Until that is decided, option 3 is what happens by default, and this section exists so the next
person to reach for `flatpak-builder` finds the reason rather than the gap.

## What is signed

**macOS** is signed with a Developer ID certificate under the hardened runtime and notarized. The
application and the `.dmg` are each notarized and stapled, so Gatekeeper has its answer offline and
after the application has been copied out of the image.

A bundle built from source with `cargo run -p xtask -- bundle-macos` is *ad-hoc* signed, which is a
different thing: it does not satisfy Gatekeeper on another Mac. It is there because **arm64 macOS
refuses to execute a Mach-O carrying no signature at all**, and `lipo` strips the one the linker
applied.

**Windows** is not signed. SmartScreen says "Windows protected your PC" — More info → Run anyway.
Reputation is per-certificate and accrues over downloads, so this does not improve on its own. What it
would take is an OV or EV code-signing certificate, or Azure Trusted Signing, plus `signtool`; EV
carries reputation immediately and OV builds it over time.

**Linux** has nothing to sign.

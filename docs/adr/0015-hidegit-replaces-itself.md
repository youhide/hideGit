# 0015 — hideGit replaces itself, when its user says so

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Up to 0.0.3 hideGit asked GitHub once a day whether there was a newer version, and offered a link. It never
installed anything. Whoever installed it from GitHub Releases, which is everybody, then had to download it again,
replace it by hand and, on Windows, accept another warning. hideTerm and hideCore both install their own updates.

What is true of each package:

| Installed as | Whose is it | What a new version replaces |
|---|---|---|
| `.dmg`, by hand or by Homebrew | The user's | `hideGit.app`, with the Git in reserve inside |
| Windows installer | The user's, in `%LOCALAPPDATA%` | The program and the folder of its Git |
| AppImage | The user's | One file |
| Linux tarball | The user's | One program |
| `.deb`, `.rpm`, a build from source | The package manager's, or nobody's | Not hideGit's to touch |

The macOS application is signed and notarized. The others are not signed.

## Decision

**hideGit installs a newer version of itself after the user presses Install, and never before.** It looks when it
starts and every hour while it runs, and the switch in Settings that stops it stays.

1. **Download**, over HTTPS, the file of the release for this kind of copy. Its size and SHA-256 have to be those
   GitHub gives for it. A file without a checksum is not offered.
2. **Check it.** On macOS the new application has to satisfy a requirement made from the signature of the one that
   is running: the same identifier and the same Developer ID team. On Linux the new program has to run and say it
   is the version it was offered as.
3. **Leave it waiting** beside the old one, on the same disk, and locked, so that another hideGit that starts
   meanwhile does not take it for one that was left behind.
4. **Put it in place on the way out**, when the user presses Restart or quits. On macOS the two applications
   exchange names in one step, on Linux the file is renamed over the old one, and on Windows the installer of the
   new version runs once hideGit is gone.

It does not happen while Git is at work.

The network half is in `hidegit-forge`, which has the HTTP client. The other half is `hidegit-app::updates`.
`hidegit-core` knows nothing of it.

An AppImage finds its own file in `APPIMAGE`, which it hands to every program it starts. So the variable counts only
when hideGit runs from the folder in `APPDIR`, where that same file is mounted: in the terminal of an editor that is
an AppImage, both are the editor's. For the same reason hideGit does not hand them on.

A copy that is not the user's to replace gets the link it had before. So does the Windows `.zip`: a program that is
running cannot be replaced there, nor can the folder of a Git that is in use, and the installer already solves it.

## Alternatives considered

**Go on with a link.** Nothing can go wrong with it, and people stay on versions with known faults.

**Install without asking.** Rejected. A program that changes by itself while it holds somebody's work has to be
asked to.

**Replace it at once, and run the new one from the next start**, as hideTerm does. hideGit starts `git`, and its own
program to ask for a password, for as long as it runs. Both would come from the new version while the old one is
still the one asking.

**Sparkle, WinSparkle and AppImageUpdate.** Three mechanisms, each with a feed and a key of its own to keep, for what
is one download and one rename.

**A signature of our own for the packages of Linux and Windows.** It would protect against somebody who can publish
a release in the repository, which the checksum does not. It needs a key that is kept apart from GitHub and used at
each release. Worth another ADR; macOS has it already through Apple's.

## Consequences

- **A release has to be right the first time.** A version that cannot start cannot replace itself either.
- **The names of the files in a release are an interface now.** Each copy finds its own by how the name ends, and
  the installer has to understand `/reopen=yes`. RELEASING.md says so.
- **On Linux and Windows the trust is in GitHub**, as it is for a download by hand.
- 0.0.3 does not know how. Going from it to the first version that does is by hand.
- Homebrew is told that the application updates itself, so that it does not go back to an older one.

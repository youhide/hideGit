# 0011 — A Git of our own, in reserve

- **Status:** Accepted
- **Date:** 2026-12-21
- **Amends:** [0002](./0002-git-backend-hybrid.md), which made an installed `git` a requirement

## Context

[ADR-0002](./0002-git-backend-hybrid.md) sends every write to the system `git` and accepted the
requirement that comes with it, because "a Git client's users have Git". The roadmap listed a bundled
Git among the things deliberately not planned.

[ADR-0010](./0010-gpui-for-the-ui.md) then aimed the window at people who want something simpler, and
they are the ones for whom that is not true:

- Windows does not come with Git.
- A Mac without Apple's command line tools has only a stand-in at `/usr/bin/git`, which offers to
  install several gigabytes when it is started.
- An installed Git can be old. Before 2.35 a stash made on `feat/graph` says it was made on `graph`,
  and 2.30 does not report a worktree whose folder is gone.

What ADR-0002 said in favour of the installed Git still holds. It has the person's system
configuration, their credential helper and the version their terminal has, so what hideGit does can be
repeated by hand.

## Decision

**hideGit runs the installed `git` when it is 2.39 or newer. The macOS and Windows packages carry
another one, which runs when there is none or it is older.** `tools.git` in `config.toml`, and the
settings, can ask for one of them always. A choice that cannot be met gives way to what there is.

**On Linux it stays the distribution's**, 2.30 or newer: the `.deb` and the `.rpm` require it, and a
package manager keeps it up to date better than hideGit would. The two limits above apply there.

**It is [dugite-native](https://github.com/desktop/dugite-native)**, at one version and checked against
hashes written in [`scripts/fetch-git.sh`](../../scripts/fetch-git.sh): Git, Git LFS and Git Credential
Manager, built to run from any folder. The credential manager is most of its size and stays. Without
one, somebody whose machine has no Git could commit and could not push over HTTPS.

On macOS the programs in it are signed again with hideGit's certificate, which notarization asks for.

## Alternatives considered

**Always the one that comes with hideGit.** One version everywhere, and nothing to choose. Rejected: it
leaves the person's system configuration and credential helper out, and what hideGit does could differ
from what their terminal does.

**Download it the first time it is needed.** Keeps the package small. Rejected: it fails for whoever is
offline or behind a proxy at the worst moment, the first start, and it makes hideGit fetch and run a
program after it was notarized.

**Raise the minimum and explain how to install Git.** Costs nothing. Rejected: it is the dead end this
is about.

**Build it ourselves.** Rejected: dugite-native already is that work, with its own releases for each
Git security fix.

## Consequences

- **A bigger download.** The two macOS builds of it add about 90 MB to the `.dmg`, which was 25 MB,
  and 270 MB to the installed application, which has to serve both kinds of Mac. The Windows installer grows by about
  45 MB.
- **Git's security fixes are ours to ship** to whoever runs the one in reserve. A Git, Git LFS or
  credential manager advisory means a hideGit release.
- **Two Gits to support on macOS and Windows.** The settings say which one is in use, and its version.
- **Its licences travel with it.** Git is GPL-2.0, which permits shipping it beside a GPL-3.0
  application that runs it as a separate program. The Windows package brings them; the macOS one does
  not, so they come from [`packaging/git`](../../packaging/git/README.txt).
- The macOS one says where its parts are through `GIT_EXEC_PATH`, `GIT_TEMPLATE_DIR` and
  `GIT_CONFIG_SYSTEM`. The last one still includes the machine's `/etc/gitconfig`.

# Architecture

How hideGit is put together, and why. Decisions summarised here are argued in full in the
[ADRs](./adr/README.md).

**Status:** M1 through M5 have landed, so everything described here is code that exists — the reads,
the working-directory writes, the remote operations, the forge integration, and history rewriting:
merge, rebase, cherry-pick, revert, reset, the reflog and the conflict resolver. **Every `GitBackend` method is
implemented** as of M6, when `blame` — the last one — landed. `NotImplementedYet` stays in the error
type for whatever a later backend cannot do, but nothing produces it.

## Contents

- [Overview](#overview)
- [Crate layout](#crate-layout)
- [The `GitBackend` seam](#the-gitbackend-seam)
- [Shelling out safely](#shelling-out-safely)
- [Concurrency model](#concurrency-model)
- [Domain model](#domain-model)
- [Commit graph](#commit-graph)
- [Forge integration](#forge-integration)
- [Error taxonomy](#error-taxonomy)
- [Configuration and state](#configuration-and-state)
- [Testing strategy](#testing-strategy)
- [Known limits](#known-limits)

## Overview

Three ideas carry the design:

1. **A hybrid Git layer.** gitoxide for reads, the system `git` binary for writes. Not a
   compromise reached reluctantly — it buys both speed and correctness. See
   [ADR-0002](./adr/0002-git-backend-hybrid.md).
2. **A domain core with no dependencies on UI or network.** `hidegit-core` can be exercised
   headless, in CI, without a window or a token. That constraint is load-bearing; it is what keeps
   the graph algorithm and diff model testable.
3. **The Elm architecture, honestly applied.** State, messages, `update` and a view. Every side
   effect is a `Task`, or an entry on the list of what should be running. Nothing blocks the UI
   thread. Ever. Those types are hideGit's own, and only the view knows which toolkit draws it: see
   [The toolkit boundary](#the-toolkit-boundary).

```
                      ┌─────────────────────────────────┐
                      │            hidegit              │  binary: wiring, config, logging
                      └────────────────┬────────────────┘
                                       │
                      ┌────────────────▼────────────────┐
                      │           hidegit-ui            │  GPUI: the window, its views
                      └────────────────┬────────────────┘
                                       │
                      ┌────────────────▼────────────────┐
                      │           hidegit-app           │  state, messages, update: no toolkit
                      └───────┬─────────────────┬───────┘
                              │                 │
              ┌───────────────▼──────┐   ┌──────▼────────────────┐
              │    hidegit-core      │◄──│    hidegit-forge      │
              │  git domain + I/O    │   │  GitHub / PR alerts   │
              └──────┬────────┬──────┘   └───────────┬───────────┘
                     │        │                      │
                  ┌──▼──┐  ┌──▼───────┐         ┌────▼─────┐
                  │ gix │  │ git CLI  │         │ octocrab │
                  └─────┘  └──────────┘         └──────────┘
```

Dependencies point downward only. `hidegit-core` depends on neither GPUI nor `hidegit-forge`, and
`hidegit-app` depends on no toolkit.

## Crate layout

| Crate | Responsibility | Must not depend on |
|---|---|---|
| `hidegit-core` | Git domain types, `GitBackend` and its hybrid implementation, commit graph layout, diff model | Any GUI toolkit, `hidegit-forge`, any HTTP client |
| `hidegit-forge` | `Forge` trait, GitHub implementation, OAuth device flow, token storage, PR polling, finding and downloading a newer hideGit | Any GUI toolkit |
| `hidegit-app` | State, messages, `update`, key bindings, the command and shortcut tables, theme colours, syntax highlighting, translations | Any GUI toolkit, even optionally |
| `hidegit-ui` | The window: the views, controls, menus and commit graph that draw all that with GPUI | — |
| `hidegit` | Binary: CLI arguments, configuration and state files, logging, panic reports, choosing a `git` | — |

The rule about `hidegit-core` is the one that will be under pressure. When a graph layout function
"just needs a colour" or a diff "just needs to know the viewport width", the answer is to return
data and let `hidegit-ui` decide, not to reach upward.

### The toolkit boundary

`hidegit-app` says what the application is and does, and `hidegit-ui` draws it. The split is what let the
window move from one toolkit to another with `update` and its tests unchanged
([ADR-0010](./adr/0010-gpui-for-the-ui.md)).

`update` is in `app.rs`, with opening and closing, what runs beside it, and what asks before something is overwritten.
A message about one repository that goes further is answered in the file of its subject under `app/`: `reading`,
`staging`, `committing`, `references`, `remotes`, `resolving`, `rewriting`, `searching` or `pulls`. `asks` has the
words of the questions, `keys` what a key does, and `work` how something blocking is run. A new message goes in the
list in `do_in_repo` and gets an arm in that file.

`update` cannot do everything itself, and what it cannot do it describes:

- **A [`Task`](../crates/hidegit-app/src/task.rs)** is a stream of messages still to come. An item is
  either a message or a `UiRequest`, for what only a window can do: put the cursor in a field, say
  whether anybody is typing, write to the clipboard, pick a folder. A request with an answer carries
  the channel to send it down, so the answer arrives like any other message.
- **`Hidegit::running`** lists what should be going on while the application looks the way it does: a
  watch per repository, and a timer per repository that polls. The window compares it with the last list
  and starts or stops the difference.
- **`Hidegit::keys`** is a value that says what a key press means now.

`hidegit-ui` gives GPUI its platform inside a wrapper, `marks`, that hands on everything and changes one thing: a
character that turns the direction of text is shaped as `⇄`. So that holds for all text, with nothing to remember in
a view.

In `hidegit-ui`, `Model` holds the application and carries all three out. tokio polls every stream, and one
channel hands what they produce to GPUI's thread in the order it arrived. `keys` binds every chord of the
shortcut table and of `[shortcuts]` to one action that carries the chord, and asks `Hidegit::keys` what it
means when it is pressed. The binary hands `Model` a `Keeper`, which is told about every message before and
after it is acted on, and about where the window is. It writes settings, recent repositories, the dividers and
the window's place.

What goes over the window is `layers`. Which layer is up stays in `hidegit-app`; the view draws the topmost
one, keeps `Tab` inside it, and gives the keyboard back to whatever had it. An `ActionSheet` becomes a menu
where the pointer asked for it, and asking for settings opens a second window.

State that only drawing needs stays with the drawing: a caret, a scroll position in pixels, which of the
column's views is up. `hidegit-ui`'s `theme` works every colour out of the few a theme is made of. The themes
somebody wrote are read and checked in `hidegit-app`.

The `fixtures` feature of `hidegit-app` holds ready-made applications — a conflicted repository, a
rebase being planned — so that the tests of `update` and the tests of a view start from the same
states.

### Third-party crates

| Crate | Version | Used for | Since |
|---|---|---|---|
| `gpui` + `gpui_platform` | =0.3.0 | GUI toolkit, pinned exactly because it breaks its API between releases | M6 |
| `image` | 0.25 | Decoding the window's icon, in the type GPUI takes it in | M6 |
| `objc2`, `objc2-app-kit`, `objc2-foundation` | see `Cargo.toml` | Naming Return in the macOS menus, which GPUI cannot — **macOS only** | M6 |
| `gix` | 0.86 | All Git read operations | M1 |
| `tokio` | 1 | Blocking pool for Git work | M1 |
| `rfd` | 0.15 | The dialog that says there is no usable `git`, before there is a window | M1 |
| `directories` | 6 | Platform config, cache and data paths | M1 |
| `serde` + `toml` | 1 / 0.9 | Configuration, and custom theme files | M1 |
| `time` | 0.3 | Commit timestamps with their recorded offset | M1 |
| `tracing` | 0.1 | Structured logging | M1 |
| `thiserror` | 2 | Error types in libraries | M1 |
| `criterion` | 0.7 | Benchmarks (dev only) | M1 |
| `notify-debouncer-full` | 0.6 | Filesystem watching behind automatic status refresh | M2 |
| `async-trait` | 0.1 | `Forge`'s async methods, which have to be dyn-compatible | M4 |
| `octocrab` | 0.54 | GitHub API, and the device flow | M4 |
| `keyring` | 4 | OS keychain access for forge tokens | M4 |
| `notify-rust` | 4 | Desktop notifications on Linux | M4 |
| `mac-usernotifications` | 0.3 | Desktop notifications on macOS | M6 |
| `tauri-winrt-notification`, `windows-registry` | 0.8, 0.6 | Desktop notifications on Windows, and who sends them | M6 |
| `open` | 5 | Handing a URL to the platform's browser | M4 |
| `futures` | 0.3 | The streams behind `Task` | M6 |
| `mimalloc` | 0.1 | On Linux, gives back the memory of a repository that is closed, which glibc keeps | M6 |
| `interprocess`, `recvmsg` | 2.4 / 1 | The named pipe that a password comes through — **Windows only** ([ADR-0019](./adr/0019-a-named-pipe-asks-on-windows.md)) | after M6 |
| `winsafe` | 0.0.29 | Which process has started the askpass — **Windows only** | after M6 |
| `getrandom` | 0.4 | The secret between the askpass and hideGit | after M6 |
| `two-face` | 0.5 | Syntax highlighting in the diff: `syntect`, with the grammars it does not ship | M6 |

Versions are pinned in the workspace `Cargo.toml` and inherited by every crate, so a bump happens
in one place. Crates whose milestone has not arrived carry no version here — recording a number
for something no code imports produces documentation that is wrong before it is used.

`gix` is taken with its default features and **no network transport**: gitoxide is the read half
only, and everything that talks to a remote shells out to `git`.

**`git2`/libgit2 is deliberately absent.** It was evaluated and rejected; see
[ADR-0002](./adr/0002-git-backend-hybrid.md). Adding it back is a decision that needs a superseding ADR.

## The `GitBackend` seam

All Git access goes through one trait. There is exactly one implementation, `HybridBackend`, which
routes each method to either `gix` or the `git` binary.

```rust
pub trait GitBackend: Send + Sync + Debug {
    fn open(path: &Path) -> Result<Self, GitError> where Self: Sized;

    // ---- read: gix ----------------------------------------------------
    fn workdir(&self) -> &Path;
    fn git_dir(&self) -> &Path;
    fn head(&self) -> Result<Head, GitError>;
    fn refs(&self) -> Result<Refs, GitError>;
    fn repo_state(&self) -> Result<RepoState, GitError>;
    fn log(&self, spec: &RevSpec, page: LogPage) -> Result<Vec<Commit>, GitError>;
    fn commit_count(&self, spec: &RevSpec) -> Result<usize, GitError>;
    /// What is written about it, without its diff.
    fn commit(&self, id: ObjectId) -> Result<Commit, GitError>;
    fn commit_with_diff(&self, id: ObjectId) -> Result<(CommitDetail, Diff), GitError>;
    fn diff(&self, target: &DiffTarget) -> Result<Diff, GitError>;
    /// `Whitespace::Shown` is `diff`; `Ignored` leaves changes of whitespace out.
    fn diff_with(&self, target: &DiffTarget, whitespace: Whitespace) -> Result<Diff, GitError>;
    /// Of some files of the working directory, out of a `status`.
    fn diff_of(&self, target: &DiffTarget, files: &[FileChange], whitespace: Whitespace)
        -> Result<Vec<FileDiff>, GitError>;
    fn read_blob(&self, id: ObjectId) -> Result<Blob, GitError>;
    fn sides(&self, target: &DiffTarget, from: &Path, path: &Path) -> Result<Sides, GitError>;
    fn untracked(&self, path: &Path) -> Result<Option<FileDiff>, GitError>;
    fn status(&self) -> Result<WorktreeStatus, GitError>;
    /// Whether that read files that did not change. Said once, until `refresh_index`.
    fn is_index_behind(&self) -> bool;
    /// The files in no commit that Git would replace, without refusing, if it did `by`.
    fn overwrites(&self, by: &Incoming) -> Result<Vec<PathBuf>, GitError>;
    fn remotes(&self) -> Result<Vec<Remote>, GitError>;
    fn stashes(&self) -> Result<Vec<StashEntry>, GitError>;
    fn submodules(&self) -> Result<Vec<Submodule>, GitError>;
    fn worktrees(&self) -> Result<Vec<Worktree>, GitError>;
    fn uses_lfs(&self) -> Result<bool, GitError>;
    fn divergence(&self) -> Result<HashMap<String, Divergence>, GitError>;
    fn blame(&self, path: &Path, at: ObjectId) -> Result<Blame, GitError>;
    fn rebase_paused(&self) -> Result<Option<RebasePaused>, GitError>;
    fn invalidate(&self);

    // ---- write: git CLI -----------------------------------------------
    fn refresh_index(&self) -> Result<(), GitError>;
    fn stage(&self, paths: &[&Path]) -> Result<(), GitError>;
    fn stage_patch(&self, patch: &Patch) -> Result<(), GitError>;
    fn unstage(&self, paths: &[&Path]) -> Result<(), GitError>;
    fn discard(&self, paths: &[&Path]) -> Result<(), GitError>;
    fn create_commit(&self, message: &str, opts: CommitOpts) -> Result<ObjectId, GitError>;
    fn checkout(&self, target: &CheckoutTarget) -> Result<(), GitError>;
    fn create_branch(&self, name: &str, from: &StartPoint) -> Result<(), GitError>;
    fn rename_branch(&self, from: &str, to: &str) -> Result<(), GitError>;
    fn delete_branch(&self, name: &str, force: bool) -> Result<(), GitError>;
    fn create_tag(&self, spec: &TagSpec) -> Result<(), GitError>;
    fn delete_tag(&self, name: &str) -> Result<(), GitError>;
    fn add_worktree(&self, path: &Path, spec: &WorktreeSpec) -> Result<(), GitError>;
    fn remove_worktree(&self, path: &Path, force: bool) -> Result<(), GitError>;
    fn prune_worktrees(&self) -> Result<(), GitError>;
    fn add_remote(&self, name: &str, url: &str) -> Result<(), GitError>;
    fn set_remote_url(&self, name: &str, url: &str) -> Result<(), GitError>;
    fn remove_remote(&self, name: &str) -> Result<(), GitError>;
    fn fetch(&self, remote: &str, opts: &FetchOpts,
             p: &dyn ProgressSink, c: &CancelToken) -> Result<FetchOutcome, GitError>;
    fn pull(&self, opts: &PullOpts,
            p: &dyn ProgressSink, c: &CancelToken) -> Result<PullOutcome, GitError>;
    fn push(&self, remote: &str, spec: &PushSpec,
            p: &dyn ProgressSink, c: &CancelToken) -> Result<PushOutcome, GitError>;
    fn stash(&self, op: &StashOp) -> Result<StashOutcome, GitError>;
    fn update_submodules(&self, paths: &[&Path], opts: SubmoduleUpdate,
                         p: &dyn ProgressSink, c: &CancelToken) -> Result<Vec<Submodule>, GitError>;
    fn merge(&self, from: &str, opts: &MergeOpts) -> Result<MergeOutcome, GitError>; // M5
    fn rebase(&self, onto: &str, plan: &RebasePlan) -> Result<SequenceOutcome, GitError>;    // M5
    fn cherry_pick(&self, ids: &[ObjectId]) -> Result<SequenceOutcome, GitError>;    // M5
    fn reset(&self, target: &StartPoint, mode: ResetMode) -> Result<(), GitError>;   // M5
    fn undo_commit(&self, id: ObjectId) -> Result<(), GitError>;
}
```

The whole surface is declared from M1 so the read/write split is visible in one file, and a method
whose milestone has not landed returns `GitError::NotImplementedYet { operation, milestone }`
rather than being absent.

**`clone` is deliberately not on the trait.** There is no repository for it to be a method *on*, and
keeping it out preserves what the trait means — the things you can ask of an already-open
repository. It is a free function, `clone_repository(url, into, progress, cancel)`.

Every write goes through one helper that does the two things a write owes the rest of the
application: it refuses to start while `index.lock` exists — reported, never deleted, because
whatever holds it may still be working — and it invalidates the read side so the next read sees what
just happened.

**Invalidating means reopening the gitoxide handle, not just clearing the walk cache.** gitoxide
reads `.git/config` when a repository is opened and caches it, so a `git` command that rewrites
config — renaming a branch, adding or removing a remote, `push --set-upstream` — leaves the handle
answering from the old file. The symptom is quiet rather than loud: a renamed branch appears to
track nothing, and its ahead/behind simply vanishes.

`divergence` is a separate read rather than a field on `Branch` because it costs a commit walk per
tracking branch, and `refs` is reread on every file save through the filesystem watcher. The UI
loads it on its own task for the same reason.

`log` is paged rather than limited because the graph only lays out the rows around the viewport. A
walk's topological order is memoised — it is the expensive part of drawing a graph and it does not
change until the repository does — and only the requested page is hydrated into full `Commit`
values. After `invalidate` the next walk looks at the commits it would begin at, and where a shallow
clone ends. While those lead to the same commits, the memo is used again: a checkout, a fetch that
brings nothing, or a branch made or deleted at a commit that others have, does not order the history
a second time. The graph keeps its rows then too, and only the names on them change. Search reads the same memo, and takes a `CancelToken`: another
letter in its field, or closing it, stops the one that is being done.

A page begins with the last commit of the one before it, which is not taken twice. Where it is another one, history was
put in order again between the two, and it is read from the top.

**The watcher covers what Git keeps, wherever that is, and leaves out what is ignored.** The branches
of a linked worktree are in the folder of the first one, so that folder is watched as well. A change
to files that are ignored is not a change, because a build writes hundreds a second.

On Linux every folder takes one of the watches that the system gives a user. So the folders of the
working tree are watched one by one there, without the ignored ones that Git has no file in, and
without the objects of a repository inside this one. New folders are added before the change that
told of them is passed on, so a file made in one meanwhile is read with it. All are gone through
again when a file that says what is ignored changes, when Git gets a file in an ignored folder, or
when the system says that it lost events. When there are not enough watches at the start, only what
Git keeps is watched: a commit made elsewhere is noticed, an edited file is not until something else
is done, and the log says so. When they run out later, the folders that came last are without one,
and the log says that too.

Two limits on Linux: a rule in `core.excludesFile` is noticed only if the folder of that file was
there when the repository was opened, and another value of that setting only when it is opened again.

**A status can lead to a write.** A file with another time than the index has and the same content is read at every
status, until the index has its time. So `git status` runs two seconds after a status that found such files, and
writes them. It is silent, gives way to whatever has the index locked, and does not follow on itself.
[ADR-0020](./adr/0020-the-index-learns-from-a-status.md) has the rules.

**Both locks around those caches recover from poisoning rather than honouring it.** A `Mutex` is
poisoned when a thread panics while holding it, and every later `lock()` fails from then on. Every
read here runs on a blocking task the UI spawned, so honouring the poison would turn one panicked
task into a repository that fails *everything* asked of it for the life of the process — and quietly,
because the UI catches each panic individually and shows a toast rather than crashing. Recovery is
sound for the reason it usually is not: the guarded values are a memo and a repository handle, this
is safe Rust so neither can be left structurally invalid, and the worst a recovered entry can be is
stale — which is what `invalidate` already exists to clear. The GitHub client handle in
`hidegit-forge` is recovered the same way and for the same reason.

**Updating hideGit is not a forge feature.** Finding and downloading a release lives in `hidegit-forge` because that is where the
HTTP client is, but it reads one fixed public repository, unauthenticated, and has nothing to do with
whether anybody is signed in. It goes through octocrab's generic `get` with hideGit's own
release type rather than octocrab's `Release`, which carries three dozen fields this does not read
and every one of which would have to be faked in a test.

Putting it in place is `hidegit-app::updates::install`, which knows the kinds of copy there are and runs the
system's own tools. [ADR-0015](./adr/0015-hidegit-replaces-itself.md) has the design.

**User-facing text is keys in the code and strings in a catalogue.** `hidegit-app::i18n` loads
`locales/<tag>.toml` from beside `config.toml`, falling back per key to the English catalogue
compiled into the binary — so a half-finished translation shows English where it is unfinished and
says how much is left, never a key and never a blank. There is no i18n crate behind it; see
[ADR-0008](./adr/0008-translations-as-toml-catalogues.md) for why, and for what would have to change
for a language with more than two plural forms.

`Catalogue::fill` puts values into a string by name, in one pass, so a branch called `{remote}` is shown
as it is spelled. The command and shortcut tables hold keys, and so does anything `update` returns
before it is known which language it will be read in. Tests keep the languages covering the same keys
and names, and keep the code and the catalogue from naming a string the other does not have.

Nothing decides what to do by reading an error's text, because that text may be translated or
reworded: `UiError::kind` says which failures `update` has to tell apart.

Two things are deliberately outside it. `hidegit-core` returns typed errors and holds no user-facing
strings at all, so the whole translation surface is one crate. And Git's own stderr reaches the user
verbatim — a paraphrase of a Git error is worse than the error, and worse again in a second language.

**A panic is written down.** `crash::install` sets a panic hook at startup that logs every panic and,
when `diagnostics.panic_reports` is on, writes a report to the data directory: version, platform,
message, location, backtrace. Nothing is sent anywhere and nothing names a repository, a branch or a
remote — a panic *message* can still carry a path if something formatted one into it, which the file
says rather than leaves to be assumed. The hook chains to the previous one, so `RUST_BACKTRACE` keeps
working.

They are called panic reports, not crash reports. A panic on a blocking task is caught and shown as a toast,
and the window stays. One on the window's own thread, or in work the window waits for, closes it. A report is
evidence of a bug, and does not say which of the two it was.

**What a repository holds must not close the window.** Two things read it with other people's code where the
window runs or awaits the work: the syntax highlighter and the picture decoders. Both go through
`hidegit_app::contained`, which catches the panic after the hook has written its report. A diff is then shown
without colours, and a picture as one that cannot be shown. A picture of more than 64 million pixels, its
frames together, is refused before it is decoded, because a file of a few bytes can ask for any size.

Catching does nothing against a parser that never returns, and the highlighter cannot be interrupted within a
line. syntect 5.3.0 goes round for ever where a grammar replaces one context with another and back without
reading a character. With the grammars of `two-face` 0.4, `a = b /* c */` in a JavaScript file was enough.
0.5.3 is known to have two left, `Scala` and `Command Help`, which `highlight.rs` refuses by name, so their
files have no colours. A new version of `two-face`, `syntect` or `fancy-regex` needs every grammar tried again:

```sh
cargo test --release -p hidegit-app every_grammar_finishes -- --ignored --nocapture
```

**Topological order is computed by hideGit, not by gitoxide.** `gix` offers breadth-first and
date-ordered traversal but not `--topo-order`, so the date-ordered walk is corrected afterwards by
Kahn's algorithm with commit date as the tiebreak. Date order alone is not sufficient: clock skew
and rebases both produce commits whose timestamps predate their children, which would draw edges
pointing upward.

### Why a trait with one implementation

Not speculative abstraction. It exists for three concrete reasons:

1. **It is the migration path.** As gitoxide lands `push` and a complete rebase workflow, methods
   move from the CLI side to the `gix` side one at a time. The trait's test suite is the contract
   that says the move did not change behaviour.
2. **It makes the split auditable.** One file answers "what do we shell out for, and why is this
   one still on the CLI side?" Without the seam, the answer is scattered across the codebase.
3. **It enables a fake.** A `FakeBackend` lets `hidegit-app` be tested against scripted repository
   states, including error states that are painful to produce with a real repository.

`fetch` sits on the CLI side despite gitoxide implementing it, because fetch and push share
credential handling and it is not worth having two authentication paths. That is a judgement call
and it is the first thing to revisit if fetch performance disappoints — though the reason it has not
been revisited is authentication rather than speed. See
[ADR-0005](./adr/0005-progress-and-cancellation.md), which records what the CLI side costs: one
human-output parser, and no structured progress.

### Repositories that are not open

A repository with others in its folders is a [workspace](./adr/0016-workspaces-are-found.md). `backend::members` finds
them and sums each up, as functions beside the trait: a `GitBackend` is a repository that somebody opened.

- `workspace_of` looks two levels of folders down, and up from a member only to the repositories it is given.
- `summary` opens two gitoxide handles. References and the upstream are read with the repository's own settings, which
  runs nothing. The status is read with a handle that takes no program from them, because a status read runs the
  filters of a file whose time changed. gitoxide has one switch for all that a repository may set, hence two.
- A repository of another user is refused as `NotOwned`, and one whose `core.worktree` leads elsewhere as
  `FilesElsewhere`.

- `fetch_one` and `pull_one` are what somebody asked for, and go through a `HybridBackend` that is opened for it, with
  the hooks and helpers that Git has there. What is left alone is an outcome with a reason, `Done::Left`, and no error.

In `hidegit-app`, `workspaces::rounds` runs one of them in all, four at a time. A round has one id: it is that of the
`Operation` in every member that is open, so that nothing else starts there and a late report finds nothing to change.

Ten repositories beside 3,660 other folders are found in 5 ms, and all summed up in 10 ms one after the other.

### Making a workspace

`hidegit_core::gather` writes what the dialog asks for, and is functions too. A `Place` is where a repository goes in a
workspace: one or two plain names of folders. It can only be made by checking them, with the rules gitoxide has for all
systems at once, so that `..`, an absolute path, `.git` in any of its spellings and the names that Windows reserves are
no places. Before anything is put there, every folder on the way is looked at, and a link or a file is refused. The
line in `.gitignore` is written first, so that the outer repository never shows the new one as something to commit.

In `hidegit-app` one that is not there yet is a `Coming`, with where it comes from and how far it is, and
`workspaces::rounds` brings it as it fetches the others.

`hidegit_core::listed` reads and writes `workspace.toml`. What it says comes from a stranger, so a `Listed` can only be
made by checking the path, the address and the branch, and only a `Listed` can be cloned by it. The clone has
`GIT_PROTOCOL_FROM_USER=0`. The rules are in [ADR-0017](./adr/0017-a-list-of-repositories-when-asked.md).

### A task in several repositories

`backend::tasks` does one repository at a time, and knows of no other: `begin_one`, `commit_one`, `push_one`. Each looks at
the repository again before it does anything, and leaves it alone with a reason when it is not as it was shown.
`workspaces::tasks` finds which members are on one branch, holds what somebody chose and wrote, and hands the work to
`workspaces::rounds`, which already does something to a few repositories at a time and keeps what came of each. Nothing
says that several were done together, because nothing can make that so
([ADR-0018](./adr/0018-one-task-in-several-repositories.md)).

`workspaces::pulls` opens a pull request in each. GitHub is asked once about every repository when the dialog opens, and
nothing polls for the task. The links are written with a second request, because the numbers are only known after the
last one was opened. They are between two comments in the text, so that they are replaced and never added twice, and what
somebody wrote around them stays.

A changed file of a member is read with `HybridBackend::open` when somebody presses it, which runs the filters that the
member's configuration names. The summary of a member still runs none.

### The areas of a repository

`GitBackend::areas` reads the index and the manifests at the root as they are staged, and parses them. No package
manager is asked, so nothing of the repository runs. For the pnpm list, which is YAML, it reads the one key it needs.

`GitBackend::log_below` is the history of one folder. It compares the id that the folder has in a commit with the one it
has in the parents, which takes the commit and one tree for each part of the path. It reads 16,384 commits at a time,
from the newest on and on four threads, and `hidegit-app` asks for the next when one has arrived. On a repository made
for this, with 100,000 commits and 40 packages, on four cores:

| | First rows | All of history |
|---|---|---|
| The package with the most commits, 30,839 | 0.14 s | 0.83 s |
| The one with the fewest, 875 | 0.07 s | 0.42 s |

`git log -- <path>` takes 1.4 s and 0.55 s there. That is why there is no index of paths: it would have to be built, kept
up to date and written somewhere, to save less than a second.

## Shelling out safely

The subprocess boundary is the most security-sensitive part of hideGit, because branch names,
paths and remote URLs come from repositories that may have been cloned from anywhere. A single
helper wraps every invocation and enforces:

| Invariant | Reason |
|---|---|
| Arguments passed as a vector; **no shell is ever spawned** | Metacharacters in a branch name or path are never interpreted |
| `--` before operands wherever Git accepts it | A ref or path starting with `-` cannot be absorbed as a flag |
| `--end-of-options` instead, on `rev-parse --verify` and `rev-list` | On those, `--` means *paths follow*, which is a different and wrong request |
| `git reset` is given a full object id, never a name | It means *paths follow* by `--` too, and as late as 2.43 it refuses `--end-of-options` |
| `GIT_TERMINAL_PROMPT=0` | A subprocess blocking on a hidden prompt is an app that appears to hang |
| `SSH_ASKPASS_REQUIRE=force` | `ssh` does not go by the row above, and asks in the terminal hideGit was started from |
| `SSH_ASKPASS` is hideGit itself, for an operation that somebody started | Git and `ssh` have somebody to ask, and the answer is in no argument, variable, log or file ([ADR-0013](./adr/0013-ask-what-git-would-ask.md), and [ADR-0019](./adr/0019-a-named-pipe-asks-on-windows.md) for Windows) |
| `GIT_OPTIONAL_LOCKS=0` for read-adjacent commands | Background invocations do not contend for `index.lock`, but for the one that [refreshes the index](./adr/0020-the-index-learns-from-a-status.md) |
| `LC_ALL=C` | Git's output does not shift under the user's locale |
| Machine formats where they exist: `--porcelain=v2`, `-z`, `--null` | Human output is not a stable interface |
| Controlled environment, not inherited wholesale | Fewer surprises from the user's shell configuration. What reaches Git is listed in `process.rs`: the SSH agent and command, who asks for a password, where credential helpers keep theirs, proxies and certificates |
| `stderr` surfaced to the user **verbatim** on failure | Git's error messages are good. Paraphrasing them destroys information |
| Every invocation logged at `debug` with its full argument vector | Bug reports become diagnosable |
| Arbitrary user text on **stdin**, or attached to its option as `--opt=value` | A commit message or a branch name can never become a separate argument, whatever it starts with |

That last row has two shapes because Git's own commands do. `git commit --file -` and
`git tag --annotate --file -` read from stdin; `git stash push --message` does not — it takes `-` as
the literal message — and `git switch --create` needs its name attached because `switch` accepts
exactly one reference after `--`. Either way the text is one element of the argument vector and can
never be reinterpreted.

The separator rows differ for the same reason. `--` is Git's *options from paths* marker, and
on a command with no paths to separate it changes what is being asked: `git reset --hard -- HEAD~1`
requests a path-scoped reset and fails with "Cannot do hard reset with paths", and
`git rev-parse --end-of-options side` without `--verify` prints the marker back as though it were a
revision. `--end-of-options` ends flag parsing and says nothing about paths, so it is what
`rev-parse --verify` and `rev-list` get; `merge`, `cherry-pick` and `revert` accept `--` and keep it.

`git reset` gets neither. It rejects `--end-of-options` on 2.30, 2.39 and 2.43 and accepts it on 2.47,
so using it there broke every reset for people on those versions. The revision is resolved to an
object id first, which cannot begin with a dash, and that is what `reset` is given. Which form a
command wants is not derivable from its signature, or from one version of Git: it is found by running
it, on an old one as well.

### Long-running commands

Progress is parsed from `--progress` output on stderr, read incrementally on its own thread, and
cancellation kills the child process. A killed `git` may leave `index.lock` behind, so cancellation
checks for a stale lock and **reports** it rather than deleting it. The full reasoning, the rejected
alternatives, and the known gap on Windows are in
[ADR-0005](./adr/0005-progress-and-cancellation.md).

**One deliberate exception to preferring machine formats.** `git push --porcelain` puts a stable
tab-separated result on stdout — and moves the failure detail off stderr with it, leaving only
`error: failed to push some refs` where plain `git push` would have written
`! [rejected] main -> main (stale info)` and a hint saying what to do. Since Git's own message is
the most useful thing hideGit has to say when a command fails, `push` reads the human summary
instead. Both `fetch` and `push` summaries are parsed by hand and fail soft: an unrecognised line
costs a summary entry, never the operation. (`git fetch --porcelain` was never an option regardless —
it arrived in 2.41, past the 2.30 minimum.)

## Concurrency model

`update` runs on the UI thread. Blocking it drops frames, so nothing blocking runs there.

| Work | Mechanism |
|---|---|
| `gix` calls (blocking) | `Task::perform` onto `tokio`'s blocking pool |
| `git` subprocesses | Run on the blocking pool, awaited off the UI thread |
| Long operations (clone, fetch, pull, push) | `Task::stream` yielding progress `Message`s and then the outcome; cancellable |
| PR polling | Schedule in `hidegit-forge`, a timer listed by `Hidegit::running` |
| Keychain reads and writes | `spawn_blocking`, always — see below |
| Filesystem watching | A debounced watch listed by `Hidegit::running`, triggering status refresh |

The flow is uniform: `Message` → `update` returns a `Task` → work happens off-thread → completion
or failure arrives as another `Message`. A repository handle is cheap to clone and moves into the
task; the UI never holds a lock across an await.

A long operation is a **`Task::stream`, not an entry in `Hidegit::running`**: it is a one-shot that
ends when the work does, whereas that list is for what outlives any single request. The bridge is
a `ProgressSink` that pushes into a channel; the sink is moved into the blocking closure, so its
sender drops exactly when the work returns, which is what tells the stream to stop waiting and
collect the result. The work is spawned when the stream is first polled rather than when the `Task` is
built, because `update` is not guaranteed to be called from inside a tokio runtime. Operations carry a monotonic id, because a cancelled one's last report can arrive
after the operation that replaced it has started and must not redraw its banner.

**The keychain counts as blocking work, and it is easy to forget that it does.** `keyring` is
synchronous, and on macOS it can raise an authorisation dialog that waits for a human — so a call
made straight from an `async fn` stops that executor thread from serving anything else. It showed up
as a repository that never opened, because the keychain prompt at startup was still up and the task
that would have opened it never ran. Every keychain touch therefore goes through a `spawn_blocking`
helper inside `hidegit-forge`, and none of those helpers is public: there is no way to reach a token
store from async code without leaving the runtime alone.

Every operation that mutates the repository ends by emitting `RepositoryChanged`, which triggers a
refresh of status, refs, remotes and the stash. One code path for "something changed", rather than
each operation remembering to update the views it happens to affect. Ahead/behind is the one
exception: it rides on its own task, because a refresh runs on every file save and it costs a walk
per tracking branch.

## Domain model

`hidegit-core` owns plain data types with no `gix` types in their public signatures. Translation
happens at the backend boundary. This is what allows a method to move from CLI to gix — or gix to
CLI — without the rest of the application noticing.

```rust
pub struct Commit {
    pub id: ObjectId,
    pub parents: Vec<ObjectId>,
    pub summary: String,
    pub body: Option<String>,
    pub author: Signature,
    pub committer: Signature,
    pub time: OffsetDateTime,
    pub refs: Vec<RefName>,   // branches/tags pointing here
}

pub struct WorktreeStatus {
    pub staged: Vec<FileChange>,
    pub unstaged: Vec<FileChange>,
    pub untracked: Vec<PathBuf>,
    pub conflicted: Vec<Conflict>,
    pub nested: Vec<PathBuf>, // those that are repositories of their own
    pub state: RepoState,  // Clean | Merging | Rebasing | CherryPicking | Reverting | Bisecting
}

pub struct Diff {
    pub files: Vec<FileDiff>,      // each with hunks, each hunk with lines
    pub stats: DiffStats,
}

/// A named remote, distinct from the remote-*tracking* branches in `Refs::remotes`:
/// one that has been added but never fetched has no tracking refs at all.
pub struct Remote {
    pub name: String,
    pub fetch_url: String,
    pub push_url: Option<String>,  // only when it differs
}

/// How far a branch has drifted from its upstream. Absent from the map entirely
/// when a branch tracks nothing, which is not the same as being level with a remote.
pub struct Divergence { pub ahead: usize, pub behind: usize }

/// One stash entry. `index` is the `n` in `stash@{n}`, which is what every stash
/// subcommand takes; `id` is a commit, which is what lets its contents be read
/// with an ordinary `DiffTarget::Commit`. `StashOp` names an entry by its `id`,
/// because another `git stash` moves every index.
pub struct StashEntry {
    pub index: usize,
    pub id: ObjectId,
    pub message: String,
    pub time: OffsetDateTime,
    pub branch: Option<String>,
}
```

`RepoState` is not cosmetic. A repository mid-rebase must not offer "commit" as though nothing is
happening — the UI reads this to decide which actions are even available.

`DiffTarget::Staged` and `DiffTarget::Unstaged` take their set of changed paths from `status`
rather than from a traversal of their own, so the staging view's file list and the diff it shows
for a file cannot disagree about what changed. The side on disk goes through the filters `git add`
would run, `core.autocrlf` among them, so both sides are what Git stores.

The working directory is read again after every save, and thousands of files can have changed in it. So its status
comes with the diffs of the file that is open and of those that are ticked in part, whose lines have to be found
again. `hidegit_app::shown_diffs` asks for the files before and after the open one next, with `diff_of`, so that going
through the list does not wait. The content of all others is `FileDiffContent::Unread` until they are opened. A file
that was opened while the status was read stays on screen as it was until its new diff is there.

### A diff without changes of whitespace

`diff_with(target, Whitespace::Ignored)` compares as `git diff --ignore-all-space` does: spaces, tabs and
carriage returns are taken out of every line, wherever they are, and then lines are compared. So a line that was
indented, or that got a Windows line end, has not changed. Neither has `a b` that became `ab`, which matters in a
language where indentation or a space in a string does. A blank line that was added or removed is still shown,
because `--ignore-blank-lines` is another option and is not taken.

- **The list of files stays the same**, in the same order. Git leaves a file out of which only whitespace changed;
  here its content is `FileDiffContent::WhitespaceOnly`. One with the same content on both sides, where only the mode
  or the name changed, is `Text` with no hunks, as ever.
- **The lines are those of the files**, never the ones that were compared. A file where something was left out is
  `FileDiffContent::Abridged`. A context line there has the text of the new side, as in `git diff`, and the numbers of
  both. Where the old side has another text, `before` has it, and `FileDiffContent::old_line` gives the one for the
  left of two columns.
- **No patch can be made of it.** `patch::serialize` and `serialize_reverse` answer `GitError::AbridgedDiff`, and
  `FileDiff::is_divisible` is false. A file where nothing was left out is `Text`, and is the very diff that is made
  without the option, so its lines can still be staged. The whole diff is kept beside this one: the lines that somebody
  left out of a commit are places in it. Staging or discarding a whole file does not look at a diff.
- What is not compared by the line is not touched: binary files, large ones, LFS pointers, submodules, and a file
  that became a link.

`tests/whitespace.rs` holds it against `git diff --ignore-all-space` for thousands of made up files. Where one change
can be written in two ways, gitoxide and Git choose differently in under 1% of them, with the option and without. When
nothing is left out of a file its lines are compared twice, which makes reading it about half as slow again:
`cargo bench -p hidegit-core --bench diff` times both.

### Building a patch

Staging part of a file means handing `git apply --cached` a patch, so a diff has to be able to
become patch text again. `hidegit_core::patch::serialize` does that, over a `Selection` of hunks
or of individual lines. Applying it in reverse is how unstaging and hunk-level discard are
expressed — one code path for all four. A patch is bytes and not a `String`: a file, or its name, is
not always UTF-8, and it has to come back as it was.

Two things there are easy to get wrong and invisible when you do. A file whose last line has no
newline needs the `\ No newline at end of file` marker, or every partial stage silently appends
one; `DiffLine::no_newline` exists to carry that through the model. And the `@@` counts are
recomputed rather than copied, because a partial selection changes them: an unselected removal
becomes a context line, an unselected addition disappears, and a skipped hunk moves the new-side
start of every hunk after it. `tests/staging.rs` applies each case with the real `git apply` and
checks the index afterwards, because a patch that reads correctly but does not apply is worth
nothing.

`staged` and `unstaged` are two different diffs, not two halves of one list: `staged` is `HEAD`
against the index — what a commit would contain — and `unstaged` is the index against the working
tree. A file modified, staged, and then edited again appears in **both**, which is correct rather
than double-counted, because the staging view offers a different action for each. `change_count()`
adds all four lists and will therefore count such a file twice, the same way
a file listed under two headings in `git status` is read twice.

Both lists are sorted by path. gitoxide computes the two halves in parallel and emits them
interleaved, so the arrival order is "whichever thread finished first" — not something a list the
user reads should inherit.

## Commit graph

The visual centrepiece and the highest-risk component. It is split deliberately:

- **`hidegit-core`** computes the layout: given a topologically ordered commit list, assign each
  commit a lane, and each parent edge a route. A pure function — same input, same output, no I/O,
  fully unit-testable.
- **`hidegit-ui`** paints the resulting layout behind the rows, and only for the rows on screen.

Target: 60fps scrolling on a 100,000-commit repository. Full algorithm, edge-routing rules and
test fixture strategy in [COMMIT_GRAPH.md](./COMMIT_GRAPH.md).

## Forge integration

`hidegit-forge` talks to hosting providers behind a `Forge` trait. GitHub is the only
implementation before 1.0; see [ADR-0003](./adr/0003-forge-github-first.md).

The trait is deliberately narrow — list pull requests, fetch one, create one, report poll state.
Anything beyond that opens the browser. Its data model is provider-neutral, so a GitLab merge
request is translated into a `PullRequest` at the boundary and `hidegit-app` never branches on
provider.

```rust
#[async_trait]
pub trait Forge: Send + Sync + Debug {
    fn id(&self) -> ForgeId;
    fn detect(remote_url: &str) -> Option<RepoRef> where Self: Sized;

    async fn authenticate(&self, flow: AuthFlow) -> Result<Identity, ForgeError>;
    async fn current_user(&self) -> Result<Identity, ForgeError>;

    /// The nearest first. Empty if it is no fork.
    async fn forked_from(&self, repo: &RepoRef) -> Result<Vec<Project>, ForgeError>;

    /// `since` carries the cursor from the previous poll.
    async fn pull_requests(&self, repo: &RepoRef, since: Option<PollCursor>)
        -> Result<PollResult<Vec<PullRequest>>, ForgeError>;
    /// Those from one branch, which a poll of the newest can miss.
    async fn pull_requests_from(&self, repo: &RepoRef, head: &RepoRef, branch: &str)
        -> Result<Vec<PullRequest>, ForgeError>;
    async fn pull_request(&self, repo: &RepoRef, number: u64)
        -> Result<PullRequestDetail, ForgeError>;
    async fn create_pull_request(&self, repo: &RepoRef, draft: NewPullRequest)
        -> Result<PullRequest, ForgeError>;

    fn web_url(&self, repo: &RepoRef, target: WebTarget) -> String;
}

pub struct PollResult<T> {
    pub data:   Option<T>,     // None ⇒ unchanged since `cursor`
    pub cursor: PollCursor,    // opaque, provider-defined; fed into the next poll
    pub budget: RateBudget,    // remaining budget and reset time
}
```

`PollResult` is shaped this way because rate limits are not a detail a provider can hide — the poll
scheduler widens its interval on the budget, so it rides on every result rather than being asked
for separately.

**A pull request is told by its repository and its branch, never by the branch alone.** Anybody can open one from a
fork with a branch called the same as yours, and hideGit writes into the text of those that it takes for yours. So
`PullRequest::is_from` compares both, with the remote that a push of the branch goes to, which can be your own fork.
One whose fork was deleted, or may not be read, is nobody's. Whether there is one is asked for by branch, because a poll
reads only the fifty that changed last, and GitHub's refusal to open a second is looked up as well
(`ForgeError::AlreadyOpen`).

**In a fork `forge::Origin` decides whose pull requests they are.** It has what the remotes name and what GitHub says
that was forked from (`Forge::forked_from`), which is asked once before the first poll and in its place.
`PrPanel::settle` applies the choice, and starts again where that is another repository: numbers, what was seen for
alerts, and polls that are still on their way are all of the one before. The branches of a task go through the same.

**`PollCursor` is opaque rather than an `ETag` string.** The GitHub implementation polls over
GraphQL, which has no conditional requests, and always returns an empty cursor; a REST-based forge
would put an `ETag` in it. Keeping the shape provider-defined is what lets both exist behind one
trait. See [ADR-0006](./adr/0006-poll-pull-requests-over-graphql.md).

`AuthFlow::Device` carries a callback rather than returning twice, because the flow is not one
round trip: the user code has to reach the screen before polling for the token starts, and the
caller is what knows how to put it there. `authenticate` still returns once, with an `Identity`, so
nothing outside `hidegit-forge` has to know the flow has two halves.

### Detecting a forge repository

`RepoRef` is read out of a remote's fetch URL, covering every shape Git writes one in: `https`,
`http`, `git` and `ssh` URLs, and the scp-like `git@github.com:owner/repo.git`. That last form is
why the parser is hand-written rather than delegated to a URL crate — it has no scheme and its
colon separates a path rather than a port, so a conforming parser rejects it.

**Remote URLs come from repositories that may have been cloned from anywhere**, and an owner or
repository name read from one is interpolated into an API request. Names are therefore held to a
narrower character set than any provider's real rule, and anything unrecognised returns `None`
rather than being sanitised into something acceptable. A path that is not exactly two segments is
refused too: a GitLab subgroup path is three or more, and silently reading its last two would name
a repository that does not exist. Any credential embedded in the URL is dropped and never reaches
a `RepoRef`, which is logged and displayed.

### Authentication and tokens

Development builds can skip the keychain entirely with `HIDEGIT_NO_KEYCHAIN=1`, which makes every
store call answer `NoKeychain` — the same state as a machine that has none, rendered honestly as
"hideGit cannot store a token on this machine". It exists because macOS ties a keychain entry's
access list to the requesting binary's code signature: an unsigned bundle gets a fresh identity on
every build, so each launch raises the authorisation dialog again. The check is inside the store's
methods rather than at construction, so it governs any route to the keychain added later.

OAuth 2.0 Device Authorization Flow ([RFC 8628](https://datatracker.ietf.org/doc/html/rfc8628)),
with a personal access token as a first-class fallback for GitHub Enterprise and restricted
environments.

**No client secret is embedded.** hideGit is open source, so anything compiled in is public; the
device flow exists for public clients that cannot hold a secret. Introducing an embedded secret
would be a security bug. The *client identifier* is compiled in and is not one — it names the
application and authorises nothing.

Tokens are stored in the OS keychain via `keyring` — never in the config file, never in logs, never
sent anywhere but the provider's own API. If no keychain is available (a headless Linux session
with no Secret Service), forge features are disabled rather than falling back to a file. A token is
a `SecretString`, which redacts in both `Debug` and `Display`, so the promise survives somebody
adding a `#[derive(Debug)]` later.

**On macOS an entry belongs to the program that made it**, known by its signature, and another one has to ask for the
keychain's password to read it. Up to 0.1.0 the entry was called `com.youhide.hidegit`, and could be from an unsigned
build, which the signed hideGit was then asked about at every start and could not remove. It is now `hideGit`, and a
debug build has its own, `hideGit (development)`. The older one is left alone, so one signs in again after 0.1.0.

### hideGit is registered as a GitHub App

Rather than an OAuth App, which is what ADR-0003 assumed without saying. The device flow, the
absence of a client secret and the personal-access-token fallback are all unchanged; two things a
GitHub App adds are not.

**Access is installation-scoped.** A valid token sees nothing in a repository the App has not been
installed on, and GitHub reports that as a `null` repository rather than as a permission error. So
"connected, but not installed here" is its own state — `ForgeError::NotInstalled`, carrying the
install URL — and the list names it. An empty pull request list would say the opposite of the
truth.

**What the App may do is given to it**, once by whoever registered it and again by whoever installed it. A permission
that is added later waits for a yes on every installation. hideGit needs these:

| Permission | Access | For |
|---|---|---|
| Metadata | Read | To find a repository. GitHub always gives it |
| Pull requests | Read and write | The list, a pull request with its reviews, opening one, and links between those of one task |
| Checks | Read | Whether the checks of GitHub Actions and other Apps passed |
| Commit statuses | Read | The same, from services that report in the older way |

Without one, `ForgeError::NotPermitted` says what for and carries GitHub's words. It is a state of the one repository, like
not being installed, and its button leads to the App's settings on GitHub. GitHub answers a GraphQL query without
permission with the same 401 as a token that is no good. The words tell them apart when they are `Bad credentials`, and
otherwise hideGit asks for the rate limit, which needs a token and no permission. Where only the checks are refused the
pull requests are listed, and the place of the checks says that hideGit may not read them. Where it may not open a pull
request, it opens the page for that in the browser, with the branches, the title and the text filled in.

**User tokens expire**, eight hours by default, and arrive with a refresh token. The keychain holds
the access token, the refresh token and the expiry together, and a token within a minute of expiry
is refreshed before it is used, whenever that is: hideGit is left open for longer than eight hours. A
refresh token is good once, so the requests of several repositories wait for one refresh. If the App has expiry turned off, GitHub issues no refresh token,
the refresh path is never taken, and nothing has to be configured for either shape to work.

**GitHub Enterprise is not wired up.** A self-hosted instance puts REST on `/api/v3` and GraphQL on
`/api/graphql` — a different layout rather than a different hostname — and there is no
configuration surface to supply a host from. `Endpoint` carries the three bases apart so adding it
is a change in one place; detection alone only ever claims `github.com`, because sending a token to
a host hideGit merely guessed was GitHub is not a guess worth making.

### Polling

A request that gets no answer for thirty seconds is given up on, and one that fails is not sent again by
itself: the schedule below says when to ask next.

Only repositories currently open in hideGit are polled. **One GraphQL query per repository per
poll** returns every field the list and every notification need — review decision, check rollup,
mergeable state — whatever the number of open pull requests.

This replaces an earlier design that used conditional REST requests and free `304`s. It had to go
because a check run completing does not modify the pull request it belongs to, so an `ETag` on the
pull request stays valid across the entire life of a CI run and `ChecksFailed` would never fire.
The full reasoning and the rejected alternatives are in
[ADR-0006](./adr/0006-poll-pull-requests-over-graphql.md), which also records why the query's
nested page sizes are a rate-limit decision rather than a display one.

| Condition | Interval |
|---|---|
| Default | 5 minutes |
| Window focused, PR panel open | 60 seconds |
| Application in background | 15 minutes |

The budget is read from the `rateLimit` block inside each response: below 20% remaining the interval
widens, below 5% polling stops until reset and says so in the UI. A refusal says nothing hideGit
reads about when to come back, `Retry-After` included, so it is treated like a network failure. Those back off exponentially from 30s to a 30-minute ceiling with jitter, and
never produce a notification — a failed poll updates a status indicator.

**The scheduler lives in `hidegit-forge`; the timer that drives it is `hidegit-app`'s to ask for.**
An interval is arithmetic and a transition is a comparison — neither needs a window, and both are
miserable to test through a toolkit. It is the same split `hidegit_core::watch` and
`hidegit-app`'s `watcher` already use for the filesystem. The interval is part of the timer's
identity, so a failure or a thin budget replaces the timer rather than being noticed on the next
tick.

Notifications fire on *transitions*, not on state, and the first poll after startup establishes a
baseline silently so launching the app never produces a burst of alerts for things already known.
Signing in as a different account resets that baseline for the same reason: every role changes, and
the change is not news about the pull requests. What happened while hideGit was closed is therefore
not told: nothing about the pull requests is kept from one start to the next. Events and their defaults are listed in
[UI_SPEC.md](./UI_SPEC.md#pull-requests).

**An ending arrives as an absence.** The poll asks only for open pull requests, so a merge and a
close both look like a row disappearing — and `PrMerged` and `PrClosed` are different events. Each
disappearance of a pull request *you wrote* therefore costs one extra request to read its state.
That is a handful a day rather than one per poll, and it is the alternative to reporting both as
the same thing. If that request fails it is made again after the next poll.

**An alert is given once.** A poll reads the fifty pull requests that changed last, so one of many
leaves the page and comes back; what was known about it is kept, and it is not new. An answer that
arrives after the answer to a later poll is dropped. When GitHub no longer accepts the token, polling
stops and that is said once, because alerts that have stopped look like no news.

**Delivery is behind a `Notifier` trait.** Nothing in CI can receive a notification — a Linux runner
has no notification daemon and a macOS runner has no bundle to send from — so everything that
*decides* to notify is tested against a recorder, and what a click shows is tested without one. What sends is
a library for each system ([ADR-0021](./adr/0021-a-notification-library-for-each-system.md)), on a thread of its own. A
failure is logged and nothing else. To see a real one, press **Send Test Notification** in the settings; on macOS that takes the
bundle, `cargo run -p xtask -- bundle-macos`.

**What is on screen is not told.** `App::notify` leaves out the pull request that is selected in the repository in front
while the window has the focus, and has its details read again instead.

**A burst is counted over all repositories.** Each is polled by itself, and all of them after signing in, so a limit for each
poll would let five open repositories show fifteen. `Burst` shows at most three within ten seconds, and what comes on top
of them ten seconds later: as one summary, or one by one if it is three or fewer.

**A click comes back as a message.** `Notifier` is given a `Subject` with each notification: a repository and a number, not
an index, because repositories open and close meanwhile. `Running::Clicks` waits for them, and
`Message::NotificationClicked` finds the place.

## Error taxonomy

Libraries use `thiserror` and return typed errors. `hidegit-core` never returns a stringly-typed
error, because the UI needs to distinguish "this is recoverable and here is the button that fixes
it" from "report this".

```rust
pub enum GitError {
    NotARepository(PathBuf),
    GitNotFound,                                   // no `git` to run — actionable, not a crash
    GitTooOld { found: Version, required: Version },
    RefNotFound(String),
    Conflict(Vec<Conflict>),                       // expected outcome, not a failure
    IndexLocked(PathBuf),
    Auth(AuthError),
    Cancelled { stale_lock: Option<PathBuf> },     // what was asked for, not a failure
    Command { argv: Vec<String>, status: Option<i32>, stderr: String },
    Gix { context: &'static str, source: Box<dyn Error + Send + Sync> },
    Io(#[from] std::io::Error),
    NotImplementedYet { operation: &'static str, milestone: &'static str },
}
```

Some of these deserve emphasis:

- **`Conflict`** is a normal outcome of merge and rebase, not an error condition. It routes to the
  conflict resolution UI. Conflicts arising from a pull or a stash apply are the same: those methods
  return them as an *outcome* rather than as this error, because a wall of stderr in front of a state
  the user has to work in is the wrong shape.
- **`GitNotFound`** is checked once at startup, with a clear message pointing at the requirement,
  rather than surfacing as a mystery failure the first time someone pushes.
- **`Cancelled`** is what was asked for, so the UI reports it silently — unless `stale_lock` is set,
  which names an `index.lock` the killed `git` left behind. hideGit never deletes one.
- **`Auth`** is produced by classifying a failed network command's stderr, which is how a missing
  credential becomes an actionable message instead of a wall of text. It tells seven things apart: no
  password to give, a wrong one, a refused SSH key, one whose passphrase nobody can ask for, a server `ssh`
  does not know, one whose key changed, and a certificate nobody vouches for. The interface says what to
  do about each, with the command to run where Git can ask, and shows Git's own words below. Matching on Git's wording is a
  real maintenance cost, and anything unrecognised falls back to the verbatim `Command` error: a
  phrase we stop recognising degrades to "here is exactly what git said" rather than to a confident
  wrong diagnosis.
- **`TooLarge`** is a file over 20 MB, which `sides` and `untracked` do not read into memory.
- **`NotUndoable`** is `undo_commit` refusing: the commit is no longer where `HEAD` is, a remote branch
  points at it, or it does not have exactly one parent.
- **`Command`** carries the argument vector and raw stderr so a bug report contains what is needed
  to reproduce it. `status` is `None` when the process was killed by a signal.
- **`Gix`** boxes its source and names the operation, because gitoxide has no crate-wide error type
  — each operation defines its own.

## Configuration and state

`config.toml` is edited **in place** when the settings screen changes something: the document is
parsed with `toml_edit`, the handful of keys that screen owns are set, and everything else — comments,
key order, tables hideGit knows nothing about — is written back untouched. Round-tripping through
`serde` would strip every comment the first time somebody toggled a checkbox, and the file is meant
to be hand-edited and carried between machines. A file that will not parse is left alone rather than
replaced, because somebody is probably mid-edit.

Paths come from `directories`, so each platform gets its conventional location.

| What | Location | Format |
|---|---|---|
| Settings, repository list, alert preferences, `[tools]` | Config dir | TOML — `AlertPrefs` is defined in `hidegit-forge`, so config and UI share one definition |
| Window geometry, recent repositories | Data dir | TOML |
| The repositories being opened | Data dir | One path a line, and gone once they are open |
| **Tokens** | **OS keychain** | Never a file |

Configuration is human-editable TOML on purpose. No hosted sync service: no server to run, and no
question about what hideGit does with your data — it does not have it.

Every config value has a working default. A missing or partially corrupt config file produces
defaults plus a warning, never a failure to start.

**Nothing but the window's place waits for a quiet moment, and nothing waits only for the exit.** A kill or a
panic never gets to one. The recents list is written when it changes, a divider when its drag ends, a setting as
it is made. Where the window is arrives per frame while it is
dragged, so it is written half a second after it stops, and on the way out if that has not passed. Every write
stages to a sibling file and `rename`s over the target, because a write that happens while the application runs
is a write that can be interrupted part-way.

**What is being opened is in a file of its own**, `being-opened.txt` beside the state, until it has been open for
three seconds. hideGit opens the last repository by itself, so one that ends hideGit would end every start. The file
is locked while it says something: that is how a start tells a hideGit that is no more from one that is still open.

The window's place is its size, its position and **which display** it was on, because macOS measures a position
from its own display. A position that no display would show any more is dropped, and the window opens in the
middle.

## Testing strategy

| Layer | Approach |
|---|---|
| `hidegit-core` | Unit tests against fixture repositories created by a test helper. Every `GitBackend` method covered including error paths. Graph layout tested against handwritten expected layouts. |
| `hidegit-forge` | HTTP mocked. No test touches the network or needs a real token. |
| `hidegit-app` | State transitions and message handling, with no toolkit at all. |
| `hidegit-ui` | GPUI's test context: a window without a display, driven with real clicks and keys, starting from `hidegit-app`'s fixtures. What is asserted is what was sent and what was drawn where, not pixels. |
| Cross-platform | CI runs the suite on Linux, macOS and Windows, because the subprocess boundary genuinely differs. |

Fixture repositories are built programmatically rather than committed as binary blobs, so a test
reads as a description of the history it exercises.

## Known limits

Stated plainly, because a reader should meet these here rather than discover them mid-task.

1. **A `git` binary is needed.** gitoxide does not implement `push`, and merge/rebase have plumbing
   without a complete workflow layer. The installed one is used, and on macOS and Windows one that comes
   with hideGit steps in when there is none or it is older than 2.39 (`hidegit_core::program`).
   Everywhere else 2.30 is the minimum, checked at startup with an actionable message. Before 2.35 a
   stash made on `feat/graph` says it was made on `graph`, and 2.30 does not report a worktree whose
   folder is gone.
   ([ADR-0002](./adr/0002-git-backend-hybrid.md), [ADR-0011](./adr/0011-a-git-of-our-own-in-reserve.md))
2. **Subprocess output is a parsing surface.** Mitigated by preferring machine-readable formats and
   pinning a minimum Git version, but it remains a real maintenance cost, and Git's porcelain formats
   do occasionally gain fields. Three places read *human* output deliberately: `--progress` on
   stderr, which has no machine form, and the fetch and push summaries, where
   [ADR-0005](./adr/0005-progress-and-cancellation.md) records why. All three fail soft — an
   unrecognised line costs a summary entry, never the operation.
3. **Cancelling a network operation is only tested on Linux and macOS.** `git` starts others for the
   connection, and they are stopped with it: on Unix as one group, which is asked first so that `git`
   takes away its locks and half-written packs, and killed after three seconds. Windows has no such
   request, so there `taskkill` ends them all at once, and nothing in the suite runs that.
   ([ADR-0005](./adr/0005-progress-and-cancellation.md))
4. **Credentials are tested against servers of our own, on Unix.** `crates/hidegit-core/tests/network.rs`
   starts OpenSSH and `git http-backend` with throwaway keys and passwords: a passphrase from the agent and
   from `SSH_ASKPASS`, a credential helper with the right password, a wrong one and none, unknown and
   changed servers, cancelling, a hook that refuses. The SSH part skips itself where OpenSSH is missing.
   Nothing in it runs on Windows or reaches a hosting service, HTTPS differs from HTTP only by the
   certificate, which was checked by hand, and `AuthError` still goes by the words of Git and `ssh`.
   A helper or a proxy that never answers is waited for until Cancel, as Git itself does.
   What Git and `ssh` ask is tested through the real binary, in `crates/hidegit/tests/asking.rs`. What of that needs
   no server is in `askpass.rs` next to it and runs on Windows too, with the shell and the `ssh-keygen` of Git
   there. OpenSSH before 8.4 still asks in the terminal that hideGit was started from, and on Windows in one that
   nobody sees. A security key that waits to be touched does not say so.
   Signing is in `crates/hidegit-core/tests/signing.rs`, with a program that fails at a chosen signature.
   GnuPG is only tested without anything that could ask: its window is its own.
5. **GitHub is the only forge, and will be until 1.0.** That is
   [ADR-0003](./adr/0003-forge-github-first.md)'s decision — GitHub only *before* 1.0, behind a
   `Forge` trait from the start — not the end of the subject. A second provider is expected after
   it, and `CONTRIBUTING` says how to start one early if somebody wants to.

   The trait earns its place either way: it is the seam that keeps `hidegit-core` free of any
   network dependency, and it is what makes the UI's data model provider-neutral, so a GitLab merge
   request becomes a `PullRequest` translated at the boundary rather than a branch in the interface.
   What it is *not* is a finished boundary. A trait designed against one implementation almost never
   survives contact with the second unchanged, so anyone adding one should expect to revise it
   rather than slot in underneath — which the ADR lists as an anticipated cost rather than a
   surprise.

   **GitHub Enterprise is not wired up either** — a self-hosted instance puts REST on `/api/v3` and
   GraphQL on `/api/graphql`, which is a different layout rather than a different hostname, and
   there is no configuration surface to name a host from. `Endpoint` carries the three bases apart
   so adding it is a change in one place.

   (This entry used to say "no second one is planned", which reversed the ADR it links to. Three
   documents expect a second provider — the ADR, `CONTRIBUTING` and the provider-neutral data model
   itself — and this was the one that had drifted.)
6. **Pull request alerts have not been verified against a real account.** Every forge test mocks
   HTTP, which is what keeps the suite hermetic — and it means the milestone's own bar, a real
   review request producing a real notification, is a manual check. So is a full day of running
   without a rate-limit warning.
7. **A reply inside an existing review thread does not notify.** `PrCommented` watches a count of
   issue comments plus review threads, and a reply changes neither. Catching those would mean
   reading every thread on every pull request on every poll, which is the N+1
   [ADR-0006](./adr/0006-poll-pull-requests-over-graphql.md) exists to avoid.
8. **GPUI is pre-1.0**, and breaks its API between releases. The version is exact and is upgraded on purpose.
   Its types stay in `hidegit-ui`, which keeps the blast radius to one crate.
9. **Opening a very large repository takes over a second.** Ordering 100,000 commits topologically
   measures at 1.19s, and it happens before the first screen can be drawn. Scrolling is fast once
   open — laying out a visible window costs 52µs — but the initial pass is real. It is no longer
   silent: opening reports five named steps, and "Counting commits…" is this one. Numbers and method
   in [COMMIT_GRAPH.md](./COMMIT_GRAPH.md#performance).

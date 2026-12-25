# UI Specification

Screens, state, and interaction. State, messages and `update` live in `hidegit-app`, and `hidegit-ui`
draws them with [GPUI](https://gpui.rs); see
[The toolkit boundary](./ARCHITECTURE.md#the-toolkit-boundary).

Layout sketches are structural, not visual design.

## Contents

- [Principles](#principles)
- [Screen inventory](#screen-inventory)
- [Application state](#application-state)
- [Main window](#main-window)
- [Changes](#changes)
- [History](#history)
- [Commit composer](#commit-composer)
- [Layers over the window](#layers-over-the-window)
- [Diff view](#diff-view)
- [Opening things elsewhere](#opening-things-elsewhere)
- [Conflict resolver](#conflict-resolver)
- [Rebase plan](#rebase-plan)
- [Pull requests](#pull-requests)
- [Menu bar](#menu-bar)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Measurements](#measurements)
- [Theming](#theming)
- [Interaction rules](#interaction-rules)

## Principles

1. **One question at a time.** The bar answers which repository, which branch and what to do next. The
   column says what changed or what happened. The rest of the window shows the one thing that is
   selected. Somebody who has never opened hideGit can commit and push without being shown anything else, and what
   it can do beyond that is one click further in.
2. **Git's own vocabulary.** `stash`, `rebase`, `ref`, `HEAD`. Renaming Git concepts teaches people
   something they cannot use anywhere else.
3. **Never lie about state.** A repository mid-rebase does not offer "commit" as though nothing is
   happening. Disabled actions explain why they are disabled, except in the menu bar, where an entry is
   only greyed out.
4. **Destructive actions are distinguishable.** Discard, hard reset and force push are visually and
   textually distinct from everything else, and say exactly what will be lost.
5. **Keyboard-complete.** Every action reachable by mouse is reachable by keyboard.
6. **Never block on I/O.** What takes a while says that it is under way. What talks to a remote says how far it is,
   and can be cancelled.

## Screen inventory

| Screen | Purpose |
|---|---|
| No repository | Open or clone one. Only when none is open |
| Changes | The changed files, the diff of the open one, and the commit composer |
| History | The commits with their graph, and the selected one's message, files and diffs |
| Repository list, branch selector | Panels of the bar that find a repository, branch, pull request, tag, stash, remote, worktree or submodule |
| Diff view | One column or two; staging by file, hunk and line |
| Blame | Every line of a file with the commit that last touched it |
| Conflict resolver | Ours, theirs, and the result between them |
| Rebase plan | The commits an interactive rebase would replay |
| Pull request | One pull request, as the forge has it |
| Settings | A window of its own: what `config.toml` keeps, except the shortcuts, and the GitHub account |
| About | A small window of its own: the version, who makes hideGit, and where to find and support it |

## Application state

A sketch of `hidegit_app::state`; the code has the rest.

```rust
struct App {
    repos:       Vec<OpenRepo>,        // one is shown at a time
    active:      Option<usize>,        // none offers to open one
    theme:       Theme,
    toasts:      Vec<Toast>,
}

struct OpenRepo {
    backend:     Arc<dyn GitBackend>,
    head:        Head,
    refs:        Refs,
    state:       RepoState,            // Clean | Merging | Rebasing | CherryPicking | …
    graph:       GraphView,            // commits + computed layout + viewport
    status:      WorktreeStatus,
    stashes:     Vec<StashEntry>,
    remotes:     Vec<Remote>,          // configured, whether fetched or not
    divergence:  HashMap<String, Divergence>,   // ahead/behind, its own task
    selection:   Option<Selection>,    // WorkingDirectory | Commit | Stash | PullRequest
    detail:      DetailPane,
    pending:     Option<Operation>,    // one at a time, cancellable
}
```

`pending` is one operation rather than a list: two fetches racing for the same refs is not a state to
support. It carries a monotonic id, because a cancelled operation's last report can arrive after the
one that replaced it has started and must not redraw its progress.

`divergence` is a separate map loaded by its own task rather than a field on each `Branch`, because it
costs a commit walk per tracking branch and a refresh runs on every file save through the watcher. A
branch that tracks nothing is **absent** from it, which is different from being level with a remote and
renders differently.

`RepoState` is consulted before rendering any action. It is the single source of truth for what is
currently legal.

A message is what somebody did or what a task brought back, `Message` for the application and
`RepoMessage` for one repository. **`RepositoryChanged` is the refresh mechanism.** Every operation that
mutates the repository ends by emitting it, and it reloads status and refs. One code path for "something
changed", rather than each operation remembering which views it invalidated.

## Main window

```
┌──────────────────┬────────────────┬────────────────┬──────────────────────────┐
│ ☰  hidegit     ▾ │ feature/graph ▾│ Push 2 commits▾│              ⌘   ⎇ 1   ⚙ │
├──────────────────┼────────────────┴────────────────┴──────────────────────────┤
│[ Changes ]History│ src/graph.rs  +4 −5      [Not staged|Staged]  [Stage file] │
│ Filter files     ├────────────────────────────────────────────────────────────┤
│ ▣ 3 changed files│ @@ -18,9 +18,10 @@ impl Lanes {  Discard hunk… [Stage hunk]│
│ ☑ README.md    M │ 18 18   /// The lane a commit is drawn in.                 │
│ ☐ notes.txt    ? │ 20    − let lane = self.free.pop();                        │
│ ▣ src/graph.rs M │    20 + let lane = self.reserved(commit.id);               │
│                  │                                                            │
│ Summary          │                                                            │
│ Description      │                                                            │
│ ☐ Amend ☐ Sign   │                                                            │
│ [ Commit 2 files]│                                                            │
└──────────────────┴────────────────────────────────────────────────────────────┘
```

**The bar is the title bar.** It moves the window, and a double click does what the platform does with one, and some
of it is empty however narrow the window is. The window can be made 900 by 560 pixels small, and then the three cells
are narrower: the first gives up most, and the third least. A compositor that makes the window narrower all the same
cuts off the end of the bar. Where the system draws no buttons to minimise, maximise and
close, hideGit does, over a dialog too, and gives the settings a title bar where they have none. On Windows the system
acts on them, so nothing in hideGit stops a press there. On Linux it then also draws a shadow of 12 pixels round
the window, a line of one pixel, and round upper corners. The shadow is where a press resizes. A side that is maximised or
tiled has none of it, and a corner there is square, so the corner of the close button closes.
A press on the bar moves the window there once the pointer has gone 4 pixels, because a window that is being moved no
longer hears of the second click. On Wayland a window is opened at nine tenths of the largest display at the most.

**The first cell is the repository.** It lists the open ones under *Repositories*, then the recent ones, up to a hundred, and opens or
clones another, or begins a workspace. An open one says its branch, how far it is from its upstream, and has a dot when
something is not committed. The right button closes an open one and takes a recent one off the list. `Cmd+1` … `Cmd+9` go to
an open one.

In a [workspace](#workspaces) the cell says which one, and the list has the repository around the others first and its
members under it, each with its branch, how far it is from its upstream, and a dot when something is not committed.
The ones that are not open are there too, and open when they are chosen. The open ones that are in no workspace are under
*Other repositories*.

**Every workspace that something known is in is in the list**, whether anything of it is open or not, and also the next time
hideGit starts: a repository opened before is under its workspace and not under *Recent*. They are in the order of their names. Two
of one name have the folder they are in before it. One that nothing is open of is taken off the list with the right
button on its heading, and is back when something of it is opened. It is read when the list is opened, so its dots and numbers can
come a moment after it.

**A heading of that list folds what is under it**, with a press, or with `Enter` when the arrows are on it, and says how
many there are. The workspace of the repository on screen begins open and the other workspaces folded, each time the
list is opened. *Other repositories* and *Recent* stay as they were left until hideGit ends. A folded heading has the
dot when something in it is not committed. A search looks into the folded ones too, and the name of a workspace finds
all that is in it. With a single group in the list nothing folds.

**hideGit opens where it was left**: the repository that was on screen last, or the one before it if its folder is
gone or no repository any more. Paths given on the command line open one each instead, in that order, and the last
is on screen. When the last run ended while it was opening that repository, or within three seconds of it, hideGit
opens none and says which.

**The second is the branch**, or the operation that owns it: *Rebasing*, *Merging*. It opens the
[branch selector](#branch-selector).

**The third does the next thing** and says what that is: Fetch, Pull, Push with how many commits,
Publish, or adding a remote. A branch that is both ahead and behind is offered the pull, because its push
would be refused. The arrow beside it opens the rest, force push among them. One press never rewrites
what is on the remote.

**A cell stays lit while what it opens is open**, and so do the buttons of the bar. A name that is cut is in a tooltip
as a whole.

**A pull that finds commits on both sides asks which way**, merge or rebase, with both branches named. Git refuses
such a pull until `pull.rebase`, `pull.ff` or `branch.<name>.rebase` says what to do, and where one of them does,
it is done without a question.

**An operation in flight takes the third cell over**: the phase, a real unit (*"Receiving objects
42/100"*), a progress bar, and Cancel. The unit stays where the phase is cut. A ring turns beside them. Until a total is known the bar runs from side to side, and then it glides to how far the work is. One operation at a
time per repository.

**Cancel only asks.** The worker notices, kills the subprocess, and reports back like any other
ending, so the progress goes in exactly one place; clearing it on the click would claim the operation
had stopped before it had. Afterwards a cancellation is silent, because it is what was asked for —
unless the killed `git` left `index.lock` behind, which is named, because hideGit will not delete it.

At the end of the bar are the search, the pull requests with how many await your review, and the
settings. On Windows and Linux the [menus](#menu-bar) are in a button at its start.

**A repository in the middle of something** — a merge, a rebase, a cherry-pick — has a banner across the
window with Continue, Skip and Abort. It cannot be dismissed, because the repository genuinely is in that
state and hiding it is how people lose work. Continue is off, with the reason, while there are conflicts. A merge
has nothing to skip. While Git is at one of the three, all of them are off.
Bisecting is named and not driven.

**Opening or cloning a repository** has a banner in the same place, also when no other is open. It names the repository and the step — *"Counting commits…
hideGit"* — because two paths given on the command line open at the same time. Opening has named steps and
no bar: nothing knows how long counting a hundred thousand commits will take, and the walk that orders
them measures **1.19 s**. It has no Cancel either: the read is already off the UI thread, and stopping half
way would leave a repository neither open nor closed. A clone says how far it is in words, and can be cancelled.
The banner clears **after** the repository is on screen.

**The column** switches between Changes and History, and the [Overview](#workspaces) of a workspace, by selecting
something that belongs to each, so the two sides of the window never show different things. A stash or a pull request
belongs to neither and leaves the column where it was. In a column too narrow for their names the
views are icons, with the name in a tooltip.

**The two dividers can be dragged**: the column against the rest, and a commit's files against its diff.
Each is one pixel with a wider area to take hold of. A double click puts it back where it shipped, which is
why resizing needs no settings entry. Both are pixels and not a fraction, because they hold names, and a
name does not get longer when the window does. The defaults are 300px and 280px, and neither can be dragged
out of existence. Nor can what is beside them: the column leaves 460px of the window, and a commit's files leave 240px
to the diff. That holds in a window that got smaller as well, where a pane is drawn narrower than it was left, and is
as it was when there is room again.

**Where they end up is written to `state.toml`, not to `config.toml`.** It is state, like the window's
size and position — written when the drag ends, and clamped again on the way back in, so a hand-edited file
cannot open hideGit with a column wider than the window.

### Workspaces

A repository with others in its folders is a [workspace](./adr/0016-workspaces-are-found.md). Nothing has to be set up,
and a repository without any looks as it always did.

**The control at the top of the column gets a first view, *Overview*, and a workspace opens on it.** It has a row for
each member: its branch or the operation that is not finished, the number of files not committed, commits to push and
to pull, and when it was last fetched. A click goes there. `Cmd+0` comes back from any member. The outer repository has
no row, because it is in the bar, and its own changes are one view further. The commit box is there and not beside the
overview, where it would be taken for one that commits to all of them. In a column that is too narrow for the three
words they are icons, which a tooltip names.

Where the table is narrow, the name of the repository keeps its room: the column that says when it was fetched is left
out first, then the branch is cut, and then what there is to push and to pull is left out. A heading is there when its
column is.

The line above the table counts repositories, not commits: how many have changes, how many have something to push and
how many something to pull. A branch the remote does not know counts as something to push. Each part narrows the table
to those it counts, and again shows all of them.

- What is not known is said to be: *Unknown* where nothing tells when it was fetched, *Gone* for a branch whose
  upstream was deleted, *No remote* where there is nowhere to push to.
- A member that cannot be read says why in its row. The others are not affected.
- The rows are read again when the window gets the focus, and that of a member after a fetch, a pull or a push. A
  member that is open is shown as it is open.

***Fetch all* and *Pull all*** are beside the title, in the command palette and in the menus. Four repositories are
worked on at a time, each row says how far it is, and *Cancel* stops them all. The outer repository takes part if it
has a remote, and has a row for as long as there is something to say of it.

Pull all moves a branch forwards and does nothing else, whatever `pull.rebase` says. Every repository is fetched first.
One that has changes, commits of its own, no upstream or an operation that is not finished is left as it was, and its
row says which it is. So is one where the pull would write over a file that Git ignores. A failure says in its row what
Git said, without a toast, and holds nothing else up. What came of it stays until it is dismissed or the next one
begins. What was cancelled is counted as that, and not as failed.

A member that is open shows the operation in its bar too, and can be cancelled there alone. One where something else is
under way is left out.

There is no push for all and no commit to all.

**A new workspace is made in a dialog**, from the list of repositories, the menus or the command palette. It takes a name
and a folder, which is the one of the repository that was worked on last unless another is chosen, and the repositories:
an address each, or one that is on this machine. hideGit makes the outer repository, with a line for each in
`.gitignore` and a short README, and opens it. The repositories are rows of the overview from then on, and arrive there.
One that is still being cloned is no member: Git makes its folder first, and nothing in it can be read before the end.
While the button that goes ahead is off, a line beside it says what is missing. The dialogs of a task do the
same, and so does the column of a task in which no repository is marked.
The first commit is for the person to make, and a line above the table says so.

One that is on this machine is **cloned anew from where it comes from, and its folder stays as it is**. The dialog says
what stays only there: the number of files that are not committed and of commits that are not pushed. A switch moves the
folder instead, with everything in it. That is one step for the file system, and refused where it would not be, on
another disk, and where something knows the repository by its path: a worktree, a submodule, or another worktree of it. An
open one is closed first.

*Add a repository*, the button after *Pull all*, does the same for the workspace that is there. The line for
`.gitignore` is added at the end, and only if the rules that are there do not cover the folder already.

A repository that fails keeps its row, with what Git said, *Try again*, and a way to take it off. Two with the same name
get a number. What is in the way is never written over.

**The list of the repositories** is `workspace.toml` in the outer repository ([ADR-0017](./adr/0017-a-list-of-repositories-when-asked.md)).
*Save the list of repositories*, a button below the table while one of them is not in it, a menu and the palette, adds
those that are not. A note says that it is there to be committed, and which ones were left out for having no address that
others can use. What the list has and the folder does not is a row with its address, its branch if it names one, and
*Clone*. With two or more a line above the table offers *Clone all…*, which shows every address in a dialog before
anything is cloned. The dialog is about what it shows: if the file changes while it is open, an entry that is not the same
any more stays where it is.

What the list may not say is in a warning, with the path and the reason, the first three of them. A file that cannot be
read is one too, with what is wrong with it.

**One task in several repositories** ([ADR-0018](./adr/0018-one-task-in-several-repositories.md)). Members that have the same
branch checked out, other than the one that others are merged into, are a task, and the column beside the overview shows
it. Without one it offers to start one.

- **Starting one** asks for the name of the branch and which repositories take part. Each row has what its branch starts
  from, `origin/main` or whatever the remote says, and a list to choose another from. What is in the way is said there
  before anything runs: files that are not committed and go along, a branch of that name to go to, an operation that is
  not finished, in which case there is nothing to tick.
- **The column** has the branch, and below it each repository with its changed files. Its checkbox is whether anything is
  done in it. With something staged in a repository only that goes into the commit, and the other files are quieter. A
  file shows its diff in place of the table, without opening the repository. It is there to be read: staging a part of a
  file is done in the repository. `↑` and `↓` go through the files of all of them. *Overview*, the cross or `Esc` brings
  the table back.
- **Committing** lists what goes where first, and says that each is a commit of its own. What came of it is in the row of
  each, as for *Fetch all*. The message is kept until it is in all that were chosen, and those that did not go through are
  what the button is about then. A repository whose files changed after they were listed is left as it was.
- **Pushing** sends the branch under its own name in those that are chosen, and never by force.
- **Pull requests** are one title and one text for all, which start as the message that was committed last. The dialog has a
  row for each repository: what goes into what, a pull request that is there already, commits that were not pushed, or
  that no remote is on GitHub. What hideGit may not open, or nobody is signed in for, has a button that opens the page in
  the browser with everything filled in. When all have their numbers, the text of each gets links to the others at its
  end, below what is there. A switch turns that off, because a link names a repository that others may not know of. While
  it is on, one that is open already has a mark that leaves it out of the links, and the row says which it is. The
  dialog stays, and says what came of each.
- **Their checks and reviews** are a line under the repository's name, which opens the pull request in the browser. A
  repository that is open has them from its own polling. The others have what was read when the dialog was opened, or
  with *Refresh pull requests* in the menu beside the branch.

### Branch selector

One panel with a search field over several lists: branches, pull requests, tags, stashes, remotes, and the
worktrees and submodules of a repository that has any. The keyboard stays in the field: `↑` and `↓` move
through the rows, `Enter` takes one, `Esc` clears the field and then closes. The right button, or the `⋯` of a row, opens what else can
be done to it, and so do `Shift+F10` and the menu key for the row that is marked. The arrows also stop at a row that
cannot be chosen and has a menu, such as the branch that is checked out, where `Enter` does nothing. Under a list is the way to make what it holds.

| List | Choosing one | Its menu | Under it |
|---|---|---|---|
| Branches | Checks it out. A remote's becomes a local branch that tracks it | Show its last commit, check out in a new worktree, new branch, rename, merge, rebase, delete | New branch |
| Pull requests | Shows it | Open on GitHub, copy link | See [Pull requests](#pull-requests) |
| Tags | Shows its commit | Check out, new branch, push, delete | New tag, new annotated tag |
| Stashes | Shows it | Apply, pop, drop | Stash, with or without untracked files |
| Remotes | Changes its URL | Fetch, change its URL, remove | Add a remote |
| Worktrees | Opens it | Remove, or clear the registration when its folder is gone | |
| Submodules | Does the one thing it needs | | |

**A branch only a remote has is under that remote's name**, with nothing in its menu but its last commit, and one a
local branch tracks is left out, because it is the same line of work. A remote that has been added and never fetched
says so in its own list.

**A new branch follows the branch of a remote it was started from only if it has the same name.** Git makes it
follow in any case and then refuses to push it there; hideGit pushes to what a branch follows, and a `topic`
started from `origin/main` would have gone into `main`. It is published under its own name instead.

**A push goes where the branch comes from, and to the branch it follows there.** When that one has another
name, because the branch was started from it in a terminal or was renamed since, a sheet asks: publish it under
its own name, which it then follows, or push into the other, named in full. Git refuses to push there at all.
With `push.default` set to `upstream` nothing is asked, because then that is what was asked for.

`branch.<name>.pushRemote` and `remote.pushDefault` send it to another remote, a fork, under its own name. The
arrows still count against the branch it follows, so after a push to a fork they say what the project does not
have, and not what the fork does not.

**Ahead/behind has three states that must stay distinct.** A branch that tracks nothing shows nothing
at all, because `↑0 ↓0` would claim an upstream that does not exist. A branch level with its upstream
also shows nothing — the absence *is* the "no news" state, and a column of zeroes is noise. Only real
drift gets arrows, and only the non-zero side of it.

**The branch a worktree holds is the load-bearing half of that row.** A branch checked out in one
worktree cannot be checked out in another, so a branch held elsewhere cannot be chosen, and says why.
The rest of its actions stay. A worktree whose folder is gone is **listed, not hidden**: it still holds its
branch until its registration is cleared, and hiding it would leave the refusal with no visible cause.

**Worktrees are listed only when there is more than one.** Every repository has one, the one on screen.
The **main** one, the **current** one and a **locked** one have no menu: Git will not remove the first two,
and locking the third is how somebody said "leave this alone". Removing one asks first, and says that its
branch stays.

**A worktree is made from a branch**, because it is made *out of* one. hideGit asks for a folder with the
platform's own picker and checks out into a new one inside it, named after the branch's last segment:
checking out straight into a folder chosen for other reasons is how a home folder acquires a `.git`. Where the
system has no picker, as a Linux without `xdg-desktop-portal`, a toast says so and how to open a repository
without one.

**A tag is made at the current commit.** Under the list of tags are *New tag…*, which asks for a name, and
*New annotated tag…*, which asks for a name and a message and needs both. Which of the two it is gets decided
before the question, and not by whether a message was typed. The new tag is on this machine only. Its menu
pushes it to the default remote, which it names, and has no such entry in a repository without a remote.
Deleting asks first, and says that a remote that already has the tag keeps it. A repository without a commit
offers no tag.

**A stash is offered only when it would take something.** *Stash changes…* is there when a tracked file
changed, and *Stash with untracked…* when there is an untracked one. Both are under the list of stashes and
behind the button at the right of the count over the list of changes. Each asks for a message that may be left
empty, and then Git writes its own. Neither is there in a repository without a commit, or while files are in
conflict: Git refuses both. Choosing a stash shows it like a commit, and its menu applies it and keeps it,
applies and removes it, or drops it, which asks first.

**A stash that stays is said.** Popping one that conflicts keeps it, and so does a rebase, a merge or a pull
whose autostash conflicts when it is put back. Git calls the last three done, and so they are: the message
says that, that there are conflicts, and that the stash is still there to be dropped.

Applying or popping one brings everything back as not staged, whatever was staged when it was made. That is
Git's default. `--index` would bring that back too, and is refused as a whole where the index has moved on.

**Every configured remote is in the list of remotes**, fetched or not, with its URL at the end of the row. One
that no branch has come from says *never fetched*, and one that pushes somewhere else says where first.
Choosing it asks for a new URL, with the present one filled in. Its menu fetches, which is always every remote,
changes the URL, or removes the remote. Removing asks first and says what goes with it: its remote-tracking
branches, and what the local branches that track it know of it. *Add a remote…*, under the list, asks for a
name and a URL. It is in the sync cell's menu as well.

**The three rebases are three entries.** Which one runs must not depend on a switch nobody noticed, and the
one that squashes fixups rewrites more commits than the plain one. Its confirmation says so. The reordering
is Git's own `--autosquash`, so the result is what the same person gets in a terminal. Merge and rebase name
both branches: "Merge" alone leaves the direction to be guessed.

**A submodule says its state, and offers one thing or nothing**: to be set up when it has no checkout, or to return to the
recorded commit when it has moved. Neither is marked destructive: `git submodule update` refuses rather than
discarding when the nested checkout has uncommitted work, and the commits it moves off stay in the nested
repository's own reflog. **An update that succeeded and changed nothing is reported**, because
`git submodule update` exits 0 for a submodule it left exactly as it found it.

## Changes

**One list of files, each with a checkbox: ticked goes into the next commit.** Half ticked when only some of
its lines do, and pressing that takes the rest too. The checkbox above them all does the same for every file shown,
which with a filter on is only those.

- **Everything is ticked to begin with**, and one takes out what is to wait. Nothing is written for that: with nothing
  in the index a tick is a note in hideGit, and the files are staged as part of the commit. If a hook refuses it, they
  are taken out of the index again. What was left out of a commit has no tick after it either. A file that turns up
  later has one. The notes go when hideGit closes.
- **With something in the index, that is what the ticks show**, and pressing one stages or unstages. That is so after a
  `git add` in a terminal, while the last commit is amended, and during a merge or a rebase. Once the index is empty the
  notes are back.
- **A tick changes when it is pressed**, and does not wait for `git`. One `git` runs at a time, and what is pressed
  meanwhile goes to the next one together. A commit asked for before they are done waits for them. If one fails, the
  window says so and shows what is really in the index.

- **Conflicts come first**, because nothing else can be finished until they are resolved. They have no
  checkbox: staging one tells Git it is resolved. Opening one opens the
  [resolver](#conflict-resolver).
  When nothing was open, the first of them is what a repository opens at.
- **A file is one row**, though Git may keep two entries for it. A file that is staged in part has two
  different diffs — `HEAD` against the index, and the index against the working tree — and a switch over the
  diff goes between them. It opens on what is not staged, which is the part still to be decided.
- `Esc` in the filter above the files clears it, and leaves it when it is empty. The one above a commit's files does
  the same.
- **A rename is one row** too, rather than a deletion and an addition to pair up.
- Status is carried by a letter (`A`/`M`/`D`/`R`/`C`/`T`/`?`/`!`) as well as by colour.
- Where a path does not fit, it is cut at its start, because long ones begin alike. What is left begins where the
  others do. Resting on the row shows
  all of it and what the letter means, and resting on a checkbox says what pressing it does.
- A folder with nothing but new files in it is one row, with a slash after its name, and its tick is for all of
  them. One that holds only what Git ignores, or other empty folders, is not listed.
- An untracked file shows what it holds, with every line as added. One over 20 MB is not read, and a
  symbolic link is not followed.
- Everything that scrolls here, the files, a diff and a blame, has a thin bar over its edge while the pointer is over it.
- The right button opens the file's menu: put it in the commit or leave it out, ignore it, copy its path, whole or as
  it is in the repository, the ways to [open it elsewhere](#opening-things-elsewhere), and discard. `Cmd+Backspace`
  discards the open one. The row it was opened for stays lit. What is staged survives a discard, so a file that is in
  the index whole has nothing to discard.
- Ignoring adds a line at the end of the `.gitignore` at the top of the repository: for this file, for all that end
  alike (`*.log`), or for every file of the name when it begins with a dot (`.DS_Store`). A new folder that is one row
  is ignored as a folder. The name is written as what it is and never as a pattern, nothing is added for what is
  ignored already, and there is no question first, because the line is a change like any other. A file that Git has
  already is not ignored whatever `.gitignore` says, so it is off there and says why.
- Discarding a new file deletes it, and Git has no copy. So its menu says *Delete…*, and the question says that it is
  deleted and that Git cannot bring it back. A new folder that is one row goes with all that is in it, except what Git
  ignores. A renamed file gets its old name back.
- **All of it can be discarded at once**, with the bin beside the stash on the line above the files, from that line's
  own menu, or by name. The files listed go back to the last commit: what is staged goes too, and a new file is
  deleted. The question says so, lists them, and says that a stash would keep them. What a filter hides stays, and the
  button says how many files it is about. There is none in a conflict, or in the middle of a merge or a rebase, where
  what is there is not only one's own: giving that up is *Abort*.
- A submodule, and any other repository inside this one, has no discard: Git does not reach into it. Among
  several files it is left out, and the question says so.
- Staging or committing a repository that is not a submodule asks first. Git records the commit
  that is checked out in it and none of its files, and whoever clones this one gets nothing there.

**With nothing to commit, the window says so and suggests what applies**, at most four things: publish,
pull or push the branch, open a pull request from it, or review one that awaits you. Under them are the ways
to open the repository elsewhere. While something runs in the repository, that is said in place of the button that would
publish, pull or push.

## History

The commits with their graph, in the column with two lines to a commit, or widened over the whole window
with one line and a column each for author, hash and date. Only the rows on screen are laid out and drawn.
How the lanes are laid out and drawn is in [COMMIT_GRAPH.md](./COMMIT_GRAPH.md).

- Which form is open is remembered. A double click on a commit of the wide one goes back to the column with
  that commit beside it.
- A branch or a tag is a badge on its commit. The column shows one of them, the branch that is checked out before
  any other, and how many more there are; the wide form shows four. **A branch dragged onto another** offers to merge or rebase.
  A tag cannot be dragged: nothing merges or rebases onto one.
- A commit's menu has cherry-pick, revert and the three resets, each under its own name: the difference
  between them is the difference between keeping work and losing it. A merge is picked or reverted against its
  first parent, and that is asked first. While a merge or a rebase is in progress the menu opens with all of it off
  and the reason beside each, because every one of them moves `HEAD`.

**The scrollbar is draggable, and it takes the click before the rows do.** A strip wider than the bar it
draws answers to a press — an 8px target is one people miss, and missing it would select a commit. Dragging
past the bottom edge keeps scrolling. Clicking the track brings the thumb under the pointer and then drags
from its middle. The thumb has a minimum height: at a hundred thousand commits its proportional size is
under a pixel.

**A commit** shows its message, author, date and hash, then its files beside the diff of one of them. The hash copies
when pressed, and then says "Copied" in its place for two seconds. The committer is named when they are not the
author or committed it at another time, as after a rebase, and a merge names its parents. A file can be blamed, and
opened elsewhere.

**The file list has a filter**, as the list of changes has. Every word typed has to be somewhere in the path, in
any order and in either case. Rows address the
commit's own list and not the filtered one: an index taken from the visible list would open whichever file
happened to sit there. The filter is cleared when another commit is selected, since most of its files would
be hidden with nothing on screen saying why. Nothing matching says so. `Esc` empties the filter, and then
goes to the list. The list is one stop for `Tab`, and in it the arrows go through the files that are shown.

**The reflog takes the place of the commits in the column**, from the button beside the search field, the *View* menu or
the command palette. It is everything `HEAD` was, the newest first. An entry has the summary of the commit, what was done
in Git's own words, and when. The commit of the one that is chosen is on the right as always, so that one can be read
before it is brought back.

- **What no branch, tag or `HEAD` leads to is marked "on no branch"**, and a switch above the list leaves only those. That
  is what a reset, a rebase or a deleted branch left behind, and what the reflog is mostly opened for.
- A commit's menu is the same as in the history. It begins with *New branch here…*, which brings a commit back
  without moving anything.
- Git deletes such commits some weeks later. Their entries stay, say so, and do nothing.
- It has one form, the column. What was chosen stays chosen when the repository changes, and `Esc` or choosing a commit
  elsewhere closes it.

### One package of several

A repository with several packages has **areas**, which are their folders. The tracked files say which: the `members` of
a Cargo workspace, the `workspaces` of npm and Yarn, and `pnpm-workspace.yaml`. Without one of those they are the
folders at the top that have a manifest of their own. A repository with fewer than two looks as it always did.

- **Changes** has the files of each area below a heading, whose checkbox is for all of them. Paths begin inside the
  area. One with a conflict comes first, and what is in no area last.
- A button beside the count narrows the changes to one area. Its list has only the areas with changes. The button in
  History does the same there, and offers all of them. The two do not follow each other.
- **The history of one area is a list, without the graph**: two commits that follow each other in it have others
  between them, and a line would hide that. It has the commits that changed something in the folder as it is called
  now, and a merge only when it differs from all of its parents. Rows appear while the rest is read, and the line says
  how far that is, in a narrow column below the button. Choosing a commit from somewhere else that is not in the list
  leaves the area.
- What is about to be committed can touch more than one area. A line above the button names them, and nothing is
  held up by it.

## Commit composer

Under the list of files, because it is about the whole commit rather than about whichever file is open.
Subject and description are separate fields; `Enter` in the subject commits, as does `Cmd+Enter` from either.

- **The button says how many files it will take**, and is off when none is ticked.
- **Amend** starts from the message it is replacing, the way `git commit --amend` opens an editor
  already holding it, and stays available with nothing staged — rewording the last commit is a
  real thing to want.
- **Sign off** appends the trailer Git itself would.
- It is off without a message, during an operation and while there are conflicts, and says so for the last two.
- A failed commit keeps the message. A rejected hook must not cost the user what they wrote.
- **The last commit can be undone.** A line under the Commit button names the
  commit just made and offers Undo, which moves the branch back to its parent, leaves the changes
  staged and puts the message back in the composer, unless another has been begun there. It is
  offered only for a commit made here in this session, while it is still where `HEAD` is, no remote
  branch points at it and nothing is in progress. Where `HEAD` is, and that no remote has it, are
  checked again when it runs. The first commit of a repository has no parent to go back to, so
  undoing it is refused.

## Layers over the window

A question, a prompt, a menu or a panel that finds something. The topmost one has the keyboard, `Tab` stays
inside it, and closing it gives the keyboard back to what had it. A toast that comes while a question is up can be read
and pressed, and the question keeps the keyboard. Where the two meet, in a small window or with a long toast, the
question is on top: its buttons can always be pressed.
No card is higher than the window. In a low one the list in it gets shorter, and its title and its buttons stay.

A **confirmation** is modal and names what will be lost — *"Changes to doomed.txt will be lost.
This cannot be undone."* — never a generic "are you sure?". Its accept button carries the verb
("Discard", or "Delete" for a file that is new), not "OK". New and changed files together are counted and named
apart. Cancel comes first and unemphasised, because the safe choice should not be
the one that takes aim. The accept button is red, except where nothing is lost: applying or reverting a merge, and
staging a repository inside this one, are asked about because they do something else than one may think. While it is up it owns the keyboard: `Esc` cancels, `Enter` accepts, and
nothing else reaches the screen behind it.

A **menu** is the list of things that can be done to one item, opened beside it with the right button or its
`⋯`. `↑` and `↓` move through it, `Enter` takes the one that is marked, and `Esc` closes. It opens with nothing
marked, so `Enter` alone does nothing: a list one of whose items may be "Delete" must have no default.
Destructive items are distinguishable by colour *and* by a sign. What a commit offers, and what a branch
dropped on another offers, are menus too.

A **finder** is the command palette or the commit search: a field over the list of what it finds. The search says
that it is looking from the first letter. What an earlier word found stays in the list until then and is marked no
longer, so `Enter` goes to nothing that was not asked for. The arrows and the pointer move one mark, as in a menu.
A list that goes on ends in the middle of a row.

A **prompt** is a modal that collects text before acting — a branch name, a remote's URL, a stash
message. It is a sibling of the confirmation rather than a variant of it, because a confirmation's
action is fixed and an action that depends on what the user types cannot be. `Esc` dismisses, `Enter`
accepts, and its primary button is the accent rather than the danger colour, so that creating a branch does
not wear the red of discarding one. Every field is required except a stash's message, which Git
will invent, and the description of a pull request, whose label says so.

A **toast** reports a failure and keeps Git's own stderr verbatim rather than paraphrasing it,
because that text is the most useful thing hideGit has to say when a command fails. Success is
silent: the refresh that follows an operation is its result, and a toast per click is noise. There is
one exception — a push that was *partly* refused says so, because a push that appears to have worked
and did not is exactly the lie the silence rule exists to avoid.

What hideGit has to say itself, such as what to do about a refused key, is a sentence between the title and
that text, in the font of the interface. Git's words are monospaced below it, so that the two cannot be taken
for each other. **Copy details** takes all of it.

A **note** is a toast for what nothing else on screen would tell when nothing failed: a stash that was kept, commits
a rebase left out, a missing `git-lfs`, a newer hideGit, a sign-in that ran out. It has the accent and not the
danger colour, reads as a sentence and not as output, and has no **Copy details**. That of a newer hideGit has
buttons, and goes through these:

| Stage | Says | Buttons |
|---|---|---|
| Found | The version, and the one that is running | **What is new**, **Install** |
| Found, and this copy is a package manager's | That it is updated the way it was installed | **What is new** |
| Downloading | How much of how much | **Cancel** |
| Ready | That it takes the place of this one on a restart or on quitting | **Restart** |
| Failed | What the system or the network said, and that nothing changed | **What is new**, **Copy details**, **Try again** |

**Restart** opens the repositories that were open, and waits for Git to finish first. Closing the first one means
no more of that version until a newer one is out. **Check for updates…**, in the application's menu and in the
palette, always answers, also when there is nothing newer.

A question that names files puts each on a line of its own, five at most and then how many more.

## Diff view

Two modes, toggleable and remembered per user: **unified** and **side-by-side**.

Side by side needs 700px for the diff, whatever the window has: less, and each half has under forty letters to a line.
Below that it is drawn in one column, the button for it is off and its tooltip says why, and the choice stays as it is.
`Cmd+D` does nothing there either, and the palette and the menu bar do not offer it.
At 724px the two columns are back. The line at the top, the hunk and the lines that are picked stay the same.

```
┌─────────────────────────────────────────────────────────────────┐
│ crates/hidegit-core/src/patch.rs          +91 −0     [⇄] [⊞]    │
├─────────────────────────────────────────────────────────────────┤
│ [✓] @@ -0,0 +1,24 @@                          [Discard hunk…]   │
│ [✓] + pub struct Patch {                                         │
│ [✓] +     pub file:  PathBuf,                                    │
│ [✓] +     pub hunks: Vec<Hunk>,                                  │
│ [✓] + }                                                          │
└─────────────────────────────────────────────────────────────────┘
```

- **A changed line has a checkbox that means what the one of its file does**: ticked goes into the commit. Pressing the
  margin changes one, dragging changes a run, and the checkbox of a hunk is for all of its lines. The file header
  offers to discard the lines that are left out. When the file changes on disk, a line that was left out still is,
  wherever it is now
- **While something is in the index** there are two halves to go between, *Not staged* and *Staged*. In those the margin
  picks lines for a button instead: hunk headers carry stage and discard, or unstage, the file header stages or unstages
  the whole file, and with lines picked it offers those, and their hunk nothing, because acting on the whole hunk would
  silently include what was left out
- Where the file's name and all that can be done with it do not fit beside each other, the choice between the two
  halves and the buttons are in a second line. It is there before lines are picked too, so that picking them does
  not move them
- The right button copies a line, its hunk, or the lines that are picked
- The `⋯` of the file header blames the file, copies its path, whole or relative, and opens it elsewhere. A file with
  no earlier version has nothing to blame
- Blame names a commit once for the lines in a row that came with it: its hash, who made it and how long ago. In a pane
  under 540px it is the hash alone, and the rest is in its tooltip. The `×` goes back to the diff
- A changed line has a checkbox in the margin, and a chosen one has it ticked and its number in the colour of
  text. The background stays what it was, because that says whether the line was added or removed
- `J`/`K` step between hunks, highlighting the one they land on
- Word-level intra-line highlighting on modified lines
- `Enter` goes from the files into the lines, where they can be taken. There `↑` and `↓` go from one changed line to
  the next, `Space` ticks it or takes the tick away, and with `Shift` the next line gets the same answer, as when the
  pointer is dragged. The line has its number on the colour of a selection. `PageUp`, `PageDown`, `Home` and `End`
  scroll, and `Esc` goes back to the files. Where nothing can be taken, the arrows scroll
- **Changes of whitespace can be hidden**, from the `⋯` of the file header and from the palette, for all files of the
  repository until it is closed. A file of which something is hidden says so in a line above it, with the way to show it
  again, and its lines have no checkboxes: a part of what is not all there cannot be staged, ticked or discarded. What
  was ticked goes into the commit as before. A file without such changes is as it always is
- **A character that turns the direction of text is drawn as `⇄`**, in a diff as in the name of a file or a branch, a
  message, and a field. Without a look of its own it has what comes after it drawn in another order than Git and a
  compiler read it in. These are U+202A to U+202E and U+2066 to U+2069. It is copied, and goes to Git, as it is. Hebrew
  and Arabic letters are drawn from right to left as ever. The menu bar of macOS and the title of the window are drawn
  by the system, and have no such mark
- Large-file and binary-file placeholders rather than a hang
- **A file stored with Git LFS gets a placeholder too, and says what it can.** What Git stores for an
  LFS-tracked file *is* the pointer — three lines naming an object and a size — so a diff of one is a
  diff of the plumbing. hideGit recognises the pointer and reports the size instead: `1.0 KiB →
  4.0 KiB` when both sides are pointers, `unchanged` when the object is the same, `changed` when two
  different files happen to be the same length, and "now tracked by LFS" / "no longer tracked by LFS"
  when a file moves into or out of it — a change of *storage* rather than of content, which a
  three-line pointer diff would say neither of. This needs no `git-lfs` installed: the pointer is a
  text file, and recognising it is reading, not tooling
- **Opening a repository that uses LFS without `git-lfs` installed raises a toast naming the tool.**
  Said on the way in, because the symptom arrives before the question does: pointer text where the
  content should be reads as corruption, and naming what is missing is the whole fix. Read once, at
  open — neither half of the question changes while a repository is on screen, and a toast that came
  back on every file save would be worse than what it reports
- **A picture is shown, not described**: before and after side by side, or the one
  version there is when it was added or deleted. Either version over 20 MB is left unread, and the pane
  says so. One of more than 64 million pixels, or that no decoder can read, says that it cannot be shown

## Opening things elsewhere

A repository or a file opens in the editor, the terminal or the file manager, from
the file's menu, the command palette or the suggestions for a clean working directory.

- hideGit looks for the editors and terminals it knows and offers the ones installed. Settings, under
  **Programs**, chooses between them, and `config.toml` keeps the choice:

  ```toml
  [tools]
  editor = "zed"
  terminal = "ghostty"
  ```

  An empty or missing value takes the first one found.
- Where hideGit comes with a Git of its own, the same section chooses between it and the installed one,
  and says which is in use and its version. `git = "installed"` or `"bundled"` keeps one of them; without
  it, the installed one is used when it is 2.39 or newer. A change applies to the next command
  ([ADR-0011](./adr/0011-a-git-of-our-own-in-reserve.md)).
- Each program is started directly, with the absolute path as one argument. No shell reads it.
- *Open with default program* is for files. It is off for one that could run, by its ending, and refuses one that is
  marked as a program or is a link to one: a repository may come from anybody.
- hideTerm is offered from the version after 0.1.17, the first that can be told where to start.

## Conflict resolver

The component that decides whether people trust
hideGit with a rebase.

```
┌──────────── OURS ────────────┬─── RESULT ───┬─────────── THEIRS ───────────┐
│ fn merge(&self) -> Result {  │  (editable)  │ fn merge(&self) -> Outcome { │
│     self.strategy.apply()    │              │     self.apply_strategy()    │
│ }                            │              │ }                            │
├──────────────────────────────┴──────────────┴──────────────────────────────┤
│ conflict 2 of 5   [Take ours] [Take theirs] [Take both]         ‹ prev  next ›│
├────────────────────────────────────────────────────────────────────────────┤
│ Start over                                                  Mark resolved   │
└────────────────────────────────────────────────────────────────────────────┘
```

Rules:

- Per-conflict resolution, not per-file. Files with many conflicts are the common hard case.
- Both sides show up to two lines of the file before and after the conflict, fainter than it, to say where it is. The
  lines of the conflict have a bar at their left. A long line goes on below, as in the result.
- The result is directly editable — resolution is not limited to the three preset choices.
- **Taking a side goes on to the next conflict without a decision**, and from the last of them to one further up. The
  keyboard stays on the button, so a whole file can be decided without the pointer. With none left it stays, and
  **Mark resolved** turns on. Until then the line beside that button says how many are missing. Choosing again for a
  conflict that had a decision moves nothing, and neither does typing, which has no last letter.
- `Cmd+Z` takes the last decision back and goes to its conflict. In the result it is the field's own.
- The number of conflicts that are left, at the top, is a button that goes to the next one without a decision.
- Continue stays disabled until every conflict in every file is resolved, and says how many remain.
- **Abort restores the repository to exactly its prior state**, and says so before doing it.
- Navigation between conflicts and between files never loses a partial resolution.
  Decisions are kept per file until the operation ends.
- **Mark resolved** never writes over a file that changed on disk since it was read. It says so, and
  reading it again keeps the decisions about the conflicts that are still the same.
- Text typed into the result takes the file's own line endings, and never joins the line after it.

**What has no lines to choose between is settled whole.** A picture, another binary file, a link, a
submodule, and a file that one side deleted or renamed show what each side has, a picture as a
picture, and offer to take ours, take theirs, or delete the file. What an editor or another program
left on disk can be used as it is, unless it still has conflict markers. A text file gets there with
**Whole file…**, which is how a lock file is settled. One that is not UTF-8 is always settled here,
because choosing between its lines would write other bytes back.

A side is not offered when Git filled it with conflict markers, as it does with a file both sides
renamed: taking it would commit them. Before Git 2.34, a file whose name became a directory on the
other side cannot be settled here. Taking a file where there is a folder is refused on any version,
because Git would delete the folder with everything in it.

The changes column stays, because it lists the files in conflict. The result is always a text field, and **Start
over** takes a decision back. Aborting, skipping and continuing are in the banner over the window. When fewer than
840px are left of the column, the result goes under the two sides.

## Rebase plan

The commits a rebase would replay, **oldest first**, which is the order of Git's todo list and the
reverse of the graph's. Nothing has run while it is open, so closing it asks nothing.

- Merges are not in the list, and a line under the title says how many there are. Git leaves them out of
  its own: it replays what each side brought, and not the merge, nor a conflict solved in it.
- A row is dragged to its place, or moved there with the keyboard. It moves as it is dragged.
- What can happen to the selected commit is above the list, and stays there whatever is chosen. What that does, and
  the message of a `reword`, are below it.
- `squash` and `fixup` are indented under the commit they join. A dropped commit stays in the list,
  struck through, to be found and kept after all.
- A `reword` is typed in the plan, and starts from the message there is. The rebase does not stop for
  it: hideGit gives the commit its message when Git gets there and goes on. If that commit conflicts,
  it gets its message when the operation is continued **from hideGit**. Continued in a terminal, or
  after hideGit was closed, it keeps the old one, or the rebase stops there as for an `edit`.
- **Start** is disabled while Git would refuse the plan, and says why.

## Pull requests

A list of the branch selector. The button at the end of the bar opens the selector on it, below that button and with
the other lists beside it. The transport is described in [ARCHITECTURE.md](./ARCHITECTURE.md#forge-integration).

- Open PRs where you are author, reviewer or assignee, grouped by role
- Per PR: number, title, review state, CI state, conflict state
- Choosing one shows it in the window; opening it goes to the browser
- A stale-data marker when the last poll failed — a status indicator, never a dialog

A row's menu opens it on GitHub or copies its link. Under the list is the next action: sign in, install, or a new
pull request, which is offered once the branch is on the remote and has none open. Outside a fork it goes into `main`,
`master`, `trunk` or `develop`, the first of them that the remote has, and is not offered where it has none of them. Refresh
and who is signed in are beside it. A ring turns in place of the refresh icon while the list is read, and pressing it
then does nothing. The description is shown as it was written, Markdown and all; the page renders it.

**A pull request is listed once, under its strongest role** — author, then reviewer, then assignee — because listing
one you wrote *and* were assigned to under two headings would count it twice. Having already reviewed something
keeps it under *awaiting your review*: otherwise approving it drops it the instant you act, and there is nowhere
left to see that checks later failed on it.

**Check and review state are glyphs in fixed positions, not colours.** Passing and failing would
otherwise differ only in hue. "No checks configured" shows nothing at all, which is a different
thing from "no check has reported yet" and must not get the same marker. A conflict marker appears
only when a pull request is *known* to conflict — GitHub computes mergeability lazily, and marking
its "still checking" answer would be a guess the user acts on.

**The list says so when no remote names a forge repository**, and offers nothing. A repository whose only remote is
a path on disk has no pull requests to have, which is not the same as having none — and every remote
in hideGit's own test suite is exactly that. Where several remotes qualify, `origin` wins.

**In a fork the pull requests are those of the project it was forked from**, and a new one goes there, into the branch
that GitHub calls its default. That holds for a fork under one's own account, and for any other that has a remote called
`upstream` for the project. A fork that a team went on with by themselves shows its own. Either can be changed for a
repository, and stays in `config.toml`:

```toml
[pull_requests.forks]
"owner/name" = "own"    # or "project"
```

In a fork the list says whose pull requests are in it, in a line above them, with a button that shows those of the
other. It is there whatever else the list says, also where hideGit is not installed on the project. The dialog for a new
one names the repository that it goes to.

GitHub is asked once what a repository was forked from. Where it does not say, because hideGit may not see the
repository, the remote called `upstream` is believed. Going from one to the other closes the pull request that is open,
because its number means another one there. Alerts carry the name of the repository that the pull requests are of, and
silencing goes by that name: a fork that shows the project is silenced as the project.

A pull request from a branch that is pushed to another remote, a fork of that one, says whose it is:
`owner:branch`. If there is one between the two branches already, it is shown, and a note says that what was typed is
not in it.

**Signing in is a page of the settings, GitHub account**, and whatever asks for it opens the settings there. It has
the browser first and a field for a personal access token under it. While GitHub waits for the code, the code, the way to
its page and *Cancel* take their place. A refusal is said there, in GitHub's words, beside the ways to try again.
Signed in, it says as whom and has *Sign out*, which does not ask: nothing is lost by it. The token leaves its field as
it is sent. The main window goes on working all along.

**Five states that look alike as an absence, and mean opposite things**, so each gets its own
words and its own next action: not signed in → the account in the settings; signed in but the app is not installed on this
repository → Install, with the URL; installed, but not allowed to read pull requests → its settings on GitHub, with GitHub's
words; installed with nothing open → "no open pull requests"; the last
poll failed → a stale marker *above the previous result*, which stays on screen. A network blip must
not read as every pull request having been closed.

**No keychain, no forge features.** On a machine with no credential store there is nothing to retry
and nothing to dismiss, so it is not a toast — the list says so where somebody would look for pull
requests, which is where the question comes up.

Notifications are native OS notifications, individually toggleable, with per-repository enable and
quiet hours. They come from hideGit, by name and icon, with a sound unless that is switched off.

**None is about what somebody is looking at**: the window has the focus, that repository is in front, and that pull request is
selected. Its view is read again instead. Everything else is told, also while hideGit is in front.

**A click brings hideGit to the front, and shows what it was about.**

| The notification is about | A click shows |
|---|---|
| A pull request in the list | It, in its repository. In the one in front, if that is open more than once |
| One that was merged or closed | Its page on GitHub, as the list has only open ones |
| Several of one repository | The list of its pull requests |
| Several repositories, one that was closed meanwhile, or the test | Only hideGit |

The settings have them on a page of their own, **Notifications**: the switch for all, with a line on when they come; **Play a
sound**; under *Notify me* a switch for each event; quiet hours; the muted repositories; and under *Try it* **Send
Test Notification**, which sends one at once, whatever is switched off and whatever the hour is.

Preferences live in `config.toml` under `[alerts]`, and every value has a working default, so the
section need not exist:

```toml
[alerts]
enabled = true          # the master switch; the panel keeps working either way
sound   = true          # whether they may be heard; the system can still keep them silent
muted   = ["owner/noisy"]   # repositories to stay silent about, by owner/name

[alerts.events]
checks_passed = true    # off by default; see the table below

[alerts.quiet_hours]
enabled = true
from = 22               # local hours, `from` inclusive and `to` exclusive
to   = 8                # `from > to` wraps midnight, which is the usual case
```

Toggles are named fields rather than a map keyed by event name, so a misspelled setting is an error
rather than one that silently turns nothing on.

| Event | Fires when | Default |
|---|---|---|
| `ReviewRequested` | You are added as a reviewer | on |
| `ReviewSubmitted` | Someone approves or requests changes on your PR | on |
| `PrCommented` | A new comment, or a new review thread, on your PR | on |
| `ChecksFailed` | CI transitions to failing on your PR | on |
| `ChecksPassed` | CI transitions to passing on your PR | off — every other event needs your attention; a build going green is the *absence* of a problem |
| `PrConflicting` | Your open PR becomes conflicted | on |
| `PrMerged` / `PrClosed` | A PR you authored is merged or closed | on |

Actions you take yourself never notify you. At most three are shown within ten seconds, over all repositories. A poll
with more than three events is one summary, and what is too much after that waits ten seconds and is one too.

The title of a pull request is somebody else's text. It is shown on one line, without control characters and without those
that turn the direction of text, up to 120 letters, and never as markup.

**One gap worth knowing about.** `PrCommented` fires on a change in the number of issue comments
plus review threads, so a *reply inside an existing review thread* does not produce a notification.
Catching those would mean reading every thread on every pull request on every poll, which is the
N+1 that [ADR-0006](./adr/0006-poll-pull-requests-over-graphql.md) exists to avoid. A new comment
and a new review thread both do notify.

## Menu bar

**At the top of the screen on macOS, and in a button at the start of the bar elsewhere.** Both are
built from `hidegit_app::menus`, which says what is in each menu, what an entry is called, which
shortcut runs it and whether it is on. What only a Mac has, such as Services and Hide, is left out of
the button. See [ADR-0012](./adr/0012-menus-drawn-by-gpui.md).

Undo, Cut, Copy, Paste and Select All act on the field that had the keyboard, and are off when none
did. macOS adds its list of open windows only to a menu called "Window", so in
Portuguese that list is missing.

```
hideGit   File   Edit   View   Repository   Pull Requests   Window   Help
```

**Every entry is a command id from the same table the command palette reads.** An item's title, the
message it sends and the shortcut beside it come from `commands::COMMANDS`, so a menu item
that disagreed with the palette would have to disagree with itself. Adding a command to that table
does not add it to a menu — that is a deliberate choice about where it belongs, and a test holds
that every id a menu names exists. The one thing a menu adds is "…" after what opens a dialog or a
window to ask for more, as Settings and Clone do: the palette leaves it out.

**The shortcut shown is the user's own.** `[shortcuts]` in `config.toml` moves a command, and a menu
accelerator is taken by the operating system before the window ever sees the key — so a menu showing
the default chord of a moved command would resurrect the binding they replaced, not merely describe
it wrongly.

**An entry is greyed out exactly when its command has nothing to do.** Push with no repository open is one case,
and Commit without a message another. It is the same rule that decides whether the palette's own entry does
anything: the item cannot be enabled and inert. Every command is off while a question or a panel is up,
because nothing runs behind one.

**Cut, Copy, Paste, Undo, Minimise and Quit are the platform's own items**, not hideGit messages
wearing their names. Editing belongs to the operating system's machinery, and reimplementing it
would get its behaviour subtly wrong in every text field at once.

**About hideGit is a small window of its own**, of one size except on Linux, where it can be made larger: the icon,
the version, one line on what hideGit is, who makes it, the documentation, the repository, a way to support it, and
the licence. A click on the version copies it. The licences of what hideGit is built with open from there too, where
the package has that file. Asked for again, the same window comes to the front. `Esc` and `Cmd+W` close it and leave
hideGit running, and closing the main window ends hideGit with it open. A link the system cannot open is said in the
main window.

**Nothing lives only in the menu.** But for About, every command in the bar is still reachable by chord, from the
command palette, or from a control on screen.

## Keyboard shortcuts

`Cmd` on macOS, `Ctrl` elsewhere.

| Key | Action |
|---|---|
| `Cmd+O` | Open repository |
| `Cmd+Shift+O` | Clone repository — checked before the unshifted `O`, or it would open a picker |
| `Cmd+0` | The overview of the workspace, from any repository in it |
| `Cmd+1` … `Cmd+9` | Go to an open repository. Past the last one does nothing rather than clamping to it |
| `Cmd+,` | Settings |
| `Cmd+Shift+E` | Open in the editor |
| `Cmd+Shift+T` | Open in the terminal |
| `Cmd+/` | This table, on screen. Modified deliberately: a bare `?`, which terminal tools use, would hit the same hazard `Space` did and open the reference instead of typing the first character of a commit message |
| **Navigation** | |
| `↑` / `↓` | Move through the files or the commits, whichever the column shows. In the list of a commit's files, through those |
| `PageUp` / `PageDown` | Move by twenty |
| `Tab` / `Shift+Tab` | Go through the controls, in the order they are drawn |
| `Cmd+F` | Search commits — also a toolbar button, since a shortcut is how you use a thing you already know exists |
| `Cmd+P` | Command palette. Substring match over the command titles, not fuzzy: a fuzzy match that puts "Discard changes or delete a new file" under `push` because the letters appear in order is worse than no match, and the list is short |
| `G` then `W` | Go to Changes |
| **Working directory** | |
| `Space` | Stage / unstage the open file |
| `Cmd+Enter` | Commit |
| `Cmd+Shift+Enter` | Commit and push |
| `Cmd+Backspace` | Discard (always confirms) |
| **Remotes** | |
| `Cmd+Shift+F` | Fetch every remote, pruning |
| `Cmd+Shift+P` | Pull |
| `Cmd+Shift+U` | Push |
| **Diff** | |
| `J` / `K` | Next / previous hunk |
| `Cmd+D` | Toggle unified ⇄ side-by-side |
| **Conflicts** | |
| `Cmd+]` / `Cmd+[` | Next / previous conflict |
| `Cmd+Z` | Take back the last decision about a conflict |
| `Cmd+Shift+.` | Continue operation |
| **Rebase plan** | While it is open |
| `↑` / `↓` | Move the selection |
| `Cmd+↑` / `Cmd+↓` | Move the commit up / down |
| `P` / `R` / `E` / `S` / `F` / `D` | Pick, reword, edit, squash, fixup, drop: the letters of Git's own todo list |
| `Cmd+Enter` | Start the rebase |
| `Esc` | Close without rebasing |

The three that reach a remote carry a modifier deliberately: they are wanted while a commit message is being
written, and a text field keeps every bare key for itself. They are matched case-insensitively, because with
Shift held the character is the shifted one on most layouts.

**Focus.** `Tab` and `Shift+Tab` go through the controls, and the one with the keyboard has an accent edge. The
edge changes only its colour, never its width: text that reflows as focus moves is worse than no ring. In the overview, the settings and
the lists of dialogs what `Tab` goes to is scrolled into view, and such a list has a scrollbar for as long as there is
more of it than is in view. `↑` and `↓` move whichever list the column shows, unless the list of a commit's files has the keyboard. `Space` does nothing on a file in
conflict, because staging it tells Git it is resolved.

`Enter` goes from the list into what is open on the right, and `Esc` comes back out. A second `Esc`
leaves a pull request, a stash or a file of a task for what the column shows. The two sides of a conflict, a whole file
and a pull request take the keyboard themselves, and the arrows, `PageUp`, `PageDown`, `Home` and `End`
scroll them. When the control with the keyboard goes away or turns off, `Tab` goes on from the part of
the window it was in.

**Chords.** `G` on its own arms the next key and does nothing else. A binding function that maps one
press to one message cannot remember the press before it, so the pending prefix is state: `G` returns
a message that records it, and the key after resolves against it. Anything that does not complete a
chord **cancels** rather than falling through to its ordinary binding — after `G`, a stray `J` must
not step a hunk and leave the chord armed for the key after that. The prefix is cleared only by the
key that completes or cancels it, never by an unrelated message, so a poll landing between `G` and
`W` does not eat the chord. `G` is bare, so it is guarded by the same rule as `J` and `K`: typing
"Go to sleep" into a commit message arms nothing.

**A key is bound before it is pressed, and its meaning is asked for when it is.** GPUI has to know which chords to
listen for, so every chord of the table and of `[shortcuts]` is bound to one action that carries it.
`Hidegit::keys` then says what it means now: which layer is up, which chord is pending, whether a field has the
keyboard. Every text field introduces itself to the model for that last question, so typing a space in a commit
message does not stage a file.

**Remapping.** `[shortcuts]` in `config.toml` maps a command to a chord:

```toml
[shortcuts]
push = "Cmd+U"
refresh-pull-requests = "Cmd+R"    # a command that ships with no chord at all
```

The commands are the ones the command palette lists, by name. That boundary is deliberate:
navigation — the arrows, `Tab`, `J`/`K`, `Space`, the chord prefix and the keys a panel owns while it
is up — stays fixed, because those are how you get *out* of things, and a file that can strand you
inside a panel can lock you out of the application.

Rebinding a command **moves** it: its default chord stops working, or both would fire and the remap
would look ignored. An explicit line beats a built-in binding, and taking one is reported rather than
done in silence — losing `J` with nothing to connect it to is worse than being told. Two commands
cannot share a chord; the first wins and the second is told why, so the order of a TOML table is not
load-bearing. A name that is not a command and a chord that will not parse are reported on screen and
ignored, never fatal. Both the reference and the palette print the chord a command answers to *now*.

**This table is on `Cmd+/`, and a test keeps the two in step.** The reference panel is a table in
`hidegit_app::shortcuts` rather than prose, and a test parses every chord in it, feeds each to the
binding function, and compares the two sets **in both directions** — a row for a binding that does
not exist fails, and so does a binding added without a row. A reference that drifts is worse than
none, because it is believed.

Each palette row carries the chord that also runs it, and a second test asserts every chord the
palette prints is one the reference lists — so the palette teaches shortcuts rather than competing
with them. A command with nothing to act on is absent from the list rather than present and inert:
a row that does nothing when pressed reads as the application being broken. So *Continue* is there only while
something is in progress and nothing is in conflict, *Push* with somewhere to push to, *Undo the last commit* and
*Discard* with something to take back, and *Commit* when the button is on. It does what the button would.

That test found three bindings nobody chose. `↑`, `↓`, `PageUp`, `PageDown` and `Tab` were matched
on the key alone, so `Cmd+↑` moved the selection and `Cmd+Tab` cycled panes — on macOS both mean
something else entirely. And a panel that owns the keyboard only owned the unmodified half of it, so
`Cmd+Esc` closed the search and `Cmd+Enter` jumped to a commit from inside it. All of them are now
guarded; a panel that owns the keyboard owns all of it.

## Measurements

The controls are hideTerm's, with its measurements, and are in `crates/hidegit-ui/src/components.rs`: buttons,
icon buttons, toggles, checkboxes, segmented controls, key chips, badges and tooltips. A view uses one of them
rather than drawing its own. `cargo run -p hidegit-ui --example gallery` shows all of them.

What holds for all of them, and is drawn in one place:

- **Words that do not fit are cut, and then a tooltip has all of them** (`Cut`). Where nothing is cut there is no tooltip
  to be in the way.
- **The row that `Enter` would take** in a menu or a panel has a bar in the accent at its left (`marked`). That is not the
  row that is selected, which has the selection's colour.
- **An entry that is off says why**, in ink as strong as that of the entries that are on. Only its name is faded. Where
  all of a menu is off for one reason, that is one sentence above them. A screen reader has the reason with each.
- **A switch has a white knob**, and a track in the accent when it is on. When it is off its edge is `control`, and in the
  light theme that of its knob too, which would not be seen otherwise.
- **A long entry of a menu goes on in a second line.** What tells two of them apart can be at the end.
- **A menu opens below its button**, level with it, whether the pointer or the keyboard opened it. It stays inside the
  window.
- **The keyboard's ring** is an accent outline, and a ring outside what is filled, where an outline would not be seen.
- **What scrolls has a thin bar over its edge** while the pointer is over it or something was just scrolled
  (`scroll::bar`). It takes no room. Lists of a fixed height end in half a row where there is more.

A number that belongs to one thing is a named constant beside it: a file's row is 28px, the bar 52px, a line of
code 20px at 12px of type. Space between things comes from GPUI's own steps of 4px. Type is 14px, and 12px in rows
and controls, in the system's own font. Hashes, diffs and blame are monospaced.

Icons are one-colour drawings on a 16px grid, embedded and tinted where they are used, and the same on every
system. No emoji and no icon font: each system draws those its own way, or not at all.

**What is only drawn does not exist for a screen reader**, so all that somebody has to know has a role and its
words: `spoken` and `reads` draw a text that is read too. A row says in one piece what is drawn in several: a file
with what happened to it and whether it is staged, a commit with its branches, author and age, a line of a diff
with its number and whether it was added or removed. A list says how many it has, and only the rows on screen are
in it.

- The keyboard is in the window, and what a reader is told has it is the selected file, commit or menu item. The
  arrows put it there from any button. In a finder the keyboard stays in the field, and the row that is marked is
  read out.
- What appears by itself is read out: a toast, an operation that starts, a banner, a search that ends, the hunk
  that `J` and `K` go to.
- A reader costs about half a millisecond a frame while a history of 100,000 commits scrolls, of the 16.7 there are.

Still missing: the text of a field is read as a whole and not by the letter under the caret, a button that is off
is not told apart on Linux, because the toolkit's adapter calls every button enabled, and the lines of the graph
are not described.

**An `IconButton` has a label, always.** It is what a screen reader says and what the tooltip shows. Every
control and list row carries its role and its name for assistive technology.

## Theming

**Dracula, and Alucard as its light half**, which hideGit's siblings share. `theme.name = "system"`, the default,
follows the system. `hidegit-dark` and `hidegit-light` choose one of the two, and are the names they had before.

A theme is a foreground, a background and sixteen ANSI colours, the shape hideTerm's have. **Everything else is
worked out.** The neutral surfaces are the background moved toward the foreground by a fixed amount, so one
formula serves a dark theme and a light one: from 4.5% for the column to 25% for the edge of a menu. Of the sixteen,
4 is the accent, which is purple in both, 1 is danger and removed lines, 2 is success and added lines, and 3 is a
warning. `Tokens::new` in `crates/hidegit-ui/src/theme.rs` has all of it.

- **Every promise about contrast is tested, for both themes.** Text meets WCAG AA (4.5:1) on every surface it is
  written on, code on the background of an added, removed or selected line, and ink on a filled button. A colour
  that falls short is moved toward white or black only as far as it takes. The words in an
  empty field are text like any other, because some fields have no other name.
- **Graph lanes stay apart** under deuteranopia and protanopia, and stand out from the window and from the
  selected row. Their order was chosen by measuring. A graph that is unreadable for 8% of men is a broken graph.
- **Colour is never the only carrier of meaning.** Added and removed lines, checks and conflicts all have a sign
  or a shape as well.
- What is behind a dialog is dimmed, and a panel, a menu or a dialog has a shadow, so that what floats is told from
  what is under it in either theme.
- Code is syntax-highlighted, and held to the same contrast — see below.
- Custom themes are TOML files dropped in a `themes` directory beside `config.toml`, one per
  theme. A malformed theme is skipped with its reason shown on screen; it never prevents startup.

A theme is named by its file — `themes/zinc.toml` is `theme.name = "zinc"` — so two files cannot
claim the same name, and a file may not take a name that ships. Colours are `#rrggbb`, or
`#rrggbbaa` where something sits over what is behind it:

```toml
# themes/zinc.toml — every key is optional.
based_on = "hidegit-light"    # defaults to hidegit-dark
accent = "#0550ae"
selection = "#e9eaed"
lanes = ["#0550ae", "#1a7f37", "#8250df", "#106e75", "#bf3989", "#b8410a"]
```

The keys are those of the themes hideGit had before it had sixteen colours. The ones a file names go where they
are used now, and the rest are worked out from them.

Every colour not named is inherited from `based_on`. Requiring all of them would make changing the accent a
twenty-line file with as many chances to be rejected over a colour the author never cared about. `lanes` is all six
or none — accepting four and repeating them would quietly change how many lines the graph can tell apart.

An unrecognised key is an error, not a shrug: a file with `acccent` in it and no complaint looks
exactly like hideGit ignoring the setting, which is the failure the settings screen exists to stop.
The shipped palettes are not overridable in place; `based_on` is how you start from one.

**Syntax highlighting** is syntect, driven directly and a line at a time. A diff is
not a document — it is two documents interleaved — so there are **two parsers, one per side**: the
old side sees context and removed lines, the new side sees context and added ones. Feeding one
parser a removed line and then the added line replacing it leaves both wrong.

It is approximate at the top of a hunk, deliberately. A hunk starts where the diff starts, not at
the top of the file, so a line inside a block comment that opened fifty lines earlier reads as code.
Fixing that means reading every blob of every commit anyone clicks on. The colours are a reading
aid; the text is the truth.

Every colour is lifted to 4.5:1 against the row it sits on. Syntax themes dim comments on purpose, below what
this document guarantees for text. Rather than drop the guarantee for the pane people read longest, each
colour that falls short is moved along lightness until it clears, and no further. Code in the dark theme is
coloured by Dracula too. Which syntax theme is used follows the background's luminance, not the theme's name, so
a custom theme gets the right one.

Context lines lose their muting, because every line now carries its own colours. What separates
added from removed is the marker glyph and the row background — which is what has to carry it
anyway, since colour alone never does. A file whose extension syntect does not know, a diff over
4,000 lines or 200,000 bytes, or with a line of more than 20,000, or a file the highlighter fails on, renders
plain.

**Colouring never holds the window.** It runs on another thread, because the slowest grammars take 18 ms for
each thousand bytes and up to a quarter of a second the first time they are used. The window waits 8 ms for it,
which is enough for a small diff, and past that draws the text plain and the colours when they come.

## Interaction rules

**Destructive actions.** Discard, hard reset, force push, branch delete, tag delete, remote removal and stash drop
each name what will be lost — "Changes to 3 files will be lost. This cannot be undone." — and never rely on a generic
confirmation. Force push is `--force-with-lease --force-if-includes`: a lease alone holds again after any fetch,
also one made only to look. Its confirmation says what the lease protects. No control offers a plain `--force`.

**What Git would replace without a word is asked about first.** It refuses to touch an untracked file, except
in a hard reset, and it replaces an *ignored* one in every operation: a switch, a merge, a rebase, a
cherry-pick, a revert, a stash, a pull, and going on with or back from one that stopped. Neither is in any
commit. So hideGit looks up what the operation brings and names up to five of the files, and how many more
there are: in the question that a hard reset or a rebase asks anyway, and in one of its own for the others,
which otherwise ask nothing. A file that already is what it would become is not named. A pull fetches first,
because only then is it known what comes.

What an update of a submodule would replace *inside the submodule* is not looked up. Git refuses there what it
refuses anywhere, and replaces an ignored file without a word.

**What Git and `ssh` would ask in a terminal is asked in a dialog**: a user name, a password or token, the
passphrase of a key, whether to trust a server, and anything else that wants a text. That goes for a checkout too,
when Git LFS has to fetch the files. Its title is the operation
that somebody started, with the remote. hideGit's own words are above the field, and what Git or `ssh` says is
below it, monospaced and in a box, because part of that can come from the server.

- Only a user name is legible while it is typed. The other fields cannot be copied from, have no undo, and give
  a screen reader dots.
- After a wrong answer it asks again and says that the last one was not accepted.
- Escape and *Cancel the operation* do that. Enter answers, but it does not trust a server: that takes the button,
  after the fingerprint, which is shown in full.
- A server whose key has *changed* is refused, and no button accepts it.
- An operation that ends takes its question away. Two repositories that ask at once are asked about in turn.
- Only what somebody started asks. A credential helper comes first, and Git Credential Manager has a window of its own.
  An `SSH_ASKPASS` that was set already is what asks in hideGit's place, and Git Bash on Windows sets one.
  See [ADR-0013](./adr/0013-ask-what-git-would-ask.md) and [ADR-0019](./adr/0019-a-named-pipe-asks-on-windows.md).

**What Git is set up to sign is signed, whoever makes it**: a commit, an amend, a merge, a rebase, a cherry-pick,
a revert, a tag with a message. A locked SSH key asks for its passphrase in the same dialog, and GnuPG in a window
of its own. When it cannot be signed, hideGit says whether the key is locked, is not there, or its program is not,
and nothing is lost: the message stays in its box and the index as it was, there is no tag without its signature,
and a merge or a rebase that has stopped goes on with Continue. A tag without a message is only a name for a
commit, and has nothing to sign.

**A refusal is surfaced, never worked around.** Deleting an unmerged branch is refused by Git and the
refusal is shown; hideGit does not retry with `--force` behind the user's back. A checkout blocked by
local changes fails with Git's own message naming the files; hideGit does not stash on the user's
behalf, because that moves their work somewhere they never asked for. Losing commits is always
something the user chose.

**An action that cannot work is absent, or off with the reason beside it**, at the right of an entry of a menu.
Delete is not offered for the branch you are standing on, nor for the only branch in the repository. Checking out
is off in the middle of a rebase, and the list of branches says so.

**Long operations.** What talks to a remote shows its progress with a real unit (objects, commits, bytes) and a
cancel button, in the third cell of the bar. Cancellation kills the subprocess and then reports honestly if the
repository was left mid-operation — including a stale `index.lock`, which is reported rather than silently
removed. See [ADR-0005](./adr/0005-progress-and-cancellation.md).

A commit, a merge, a rebase, a reset and the like are done on this machine. After 300 ms the same
cell says which of them it is, without a number, because Git gives none, and without a cancel button, because
one that is stopped half way leaves files of both sides behind. A checkout is said by the cell of the branch, which
names the one it goes to, and a commit by its own button. It is said until the window shows the outcome, and
meanwhile nothing else that writes can be started.

**Motion says that something is under way, or where something came from.** A ring turns while something is fetched,
pulled, pushed or read. The mark of a row of choices and the knob of a switch glide to the new place. A menu, a
dialog and a toast fade in over 180 ms and come the last 4 to 8 pixels. What appears can be used from its first
frame, and what closes is gone at once. All of it is made in `hidegit-ui/src/motion.rs`, and nothing else moves by
itself. With *Reduce motion* everything is where it ends up at once, and the ring stands still beside its words. That
is a switch in the settings, `window.reduce_motion` in `config.toml`, off by default. On macOS the system's own setting
of that name does the same. Windows and Linux are not asked for theirs.

**Anything whose length nobody chose scrolls, and is capped before it does.** A commit message takes at most
180px before it scrolls, so that a long one cannot push the diff out of the window. A toast's details take as
much, so that a refused push cannot carry the toast's own buttons away. When something cannot be read, all Git
said about it is shown in its place, and scrolls inside the pane.

**What Git said is shown once.** The title of a toast is the command that failed, or what hideGit makes of it, and
Git's words are under it. Toasts take the height between the bar and the bottom, the newest first, and scroll
where there are more.

**Errors.** Recoverable errors appear inline where the action was attempted, with the action that
fixes them. Unexpected errors become a toast with a **Copy details** action containing the argument
vector and Git's own stderr — or, for a forge failure, the provider's own message. Git's error
messages are good; hideGit shows them rather than paraphrasing. Copying does not dismiss the toast.
A button that copies says **Copied** for two seconds, because nothing else shows it.

**Empty states** carry the next action, not just an absence. With no repository open: open or clone one. The recent
ones are in the bar. With nothing to commit: [what applies to the branch](#changes). With no pull requests: the
[reason](#pull-requests) and its way out. An action is offered only when it exists.

A filter that matches nothing says so, and something that is still being read says that it is, because an empty
list and an unread one mean opposite things.

**Drag and drop** on the graph performs merge and rebase. Drag a branch badge onto another and a
menu opens naming both branches on every entry; nothing runs until one is chosen. The
discoverability of the gesture is the point, but not at the cost of an unintended rebase.

What falls out of that:

- The badge under the pointer has an accent edge, and the one that is dragged stays below it, so that both names can be
  read before letting go.
- A press only becomes a drag once the pointer has travelled more than two pixels, so clicking a badge still
  selects its commit. Without the threshold, a slightly unsteady click would arm a merge.
- Both operations act on the branch that is **checked out**, so the direction of the drag does not
  change what is on offer — only which two branches were named. The title records the drag as it
  happened; the entries name both branches in full, because a gesture is exactly the thing whose
  direction people misread.
- Dropping between two branches neither of which is checked out says so rather than checking one out
  silently. Tags are not draggable at all: no operation merges or rebases onto one, and offering the
  gesture would promise it.
- While a merge or a rebase is in progress no menu opens, and a note says to finish or abort that first.

# Committing changes

**Changes** lists every file that is different from the last commit. Choose one to see what changed in it.

## Choose what goes in

Ticked files go into the next commit. Every file starts ticked, so take the tick from what should wait. The button says
how many go in: **Commit 5 files**.

The checkbox at the top ticks all of them or none. A half-ticked file goes in without some of its lines.

What you leave out of one commit stays without a tick for the next.

| Letter | The file is |
|---|---|
| `M` | Changed |
| `A` | Added |
| `D` | Deleted |
| `R` | Renamed |
| `C` | Copied |
| `T` | Another kind of file than it was |
| `?` | New, and not known to Git yet |
| `!` | In conflict |

## Commit part of a file

![A diff with a checkbox beside each changed line and each block of them](../../site/assets/lines.png)

Two unrelated changes in one file can be two commits:

- **Some lines:** take the tick from those that should wait. Drag down the margin to do several at once.
- **A block of changes:** the checkbox above it is for all of its lines.
- **With the keyboard:** press `Enter` to go into the diff, `↑` and `↓` to go from line to line, and `Space` to tick one
  or leave it out. Hold `Shift` to do the same to the next lines. `Esc` goes back to the files.

To see what really changed in a file that was only indented again, press `⋯` above the diff and choose
**Hide changes of whitespace**. While some are hidden you cannot tick single lines of that file.

A `⇄` that is not in your editor stands for a character that you cannot see, and that has the text after it shown in
another order. Look twice at a line with one.

## If you use `git add` too

What you stage in a terminal shows up here. While something is staged, only that is ticked, and ticking a file stages
it. That is also so when you **Amend**, and in the middle of a merge or a rebase.

A file that is staged in part has two halves then. **Not staged** and **Staged** above the diff go from one to the other,
and buttons stage or unstage a block, or the lines you pick.

## Write the message

**Summary** is the line everybody sees. **Description** is for the reasons, and is optional. `Cmd+Enter` commits,
and `Cmd+Shift+Enter` commits and pushes.

- **Amend** changes the last commit, and does not make a new one. Use it for a file you forgot, or a typo in the message.
- **Sign off** adds the `Signed-off-by` line that some projects ask for.

If your Git is set up to sign commits, hideGit signs them too.

## Undo a commit

Just after a commit, a line under the button names it and offers **Undo**. The commit goes, the changes stay
staged, and the message is back where you wrote it. That works until you push or close hideGit.

For an older commit, see [Undo something](./history.md#undo-something).

## Discard changes

Click a file with the right button and choose **Discard changes…**, or press `Cmd+Backspace`. A hunk can be
discarded too, from the diff, and so can the lines you left out.

To discard everything at once, press the bin above the files, or click that line with the right button and choose
**Discard all changes…**. All files go back to the last commit, and new files are deleted. If a filter hides some of
them, only those you see are discarded.

**A discarded change is gone.** It was never committed, so Git cannot bring it back. hideGit always asks first and says
what goes. For one file, what is staged in Git is kept; for all of them it goes too. To have your changes back later,
stash them instead, with the button beside the bin.

## Keep a file out of Git

Files that your system or your tools leave behind, such as `.DS_Store` or logs, do not belong in a commit. Click one
with the right button:

- **Ignore file** ignores this one. For a new folder it is **Ignore folder**.
- **Ignore all .log files** ignores every file with that ending. For a name that begins with a dot it is
  **Ignore every .DS_Store**, in all folders.

hideGit adds a line to `.gitignore`, which then shows up in the list. Commit it, and it is ignored for everybody.

This is for new files. One that is in Git already stays there, and hideGit says so.

## Open a file, or copy where it is

The same menu opens the file in your editor, shows it in its folder, or opens it with the program your system has for it.
**Copy path** copies the whole path, and **Copy relative path** the one inside the repository.

Files that could run something, such as `.exe` or `.command`, are not opened from here.

## Put changes aside

A stash keeps your changes for later and gives you a clean folder. Press the tray at the right of the count of
changed files, and choose **Stash changes…**, or **Stash with untracked…** to take new files too.

To get them back, press the current branch and go to **Stashes**. **Pop** brings the changes back and removes the
stash. **Apply** brings them back and keeps it.

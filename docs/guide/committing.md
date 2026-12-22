# Committing changes

**Changes** lists every file that is different from the last commit. Choose one to see what changed in it.

## Choose what goes in

The checkbox of a file is Git's staging area. Ticked files go into the next commit. With none ticked, all of them
do, and the button says which: **Commit 2 staged files** or **Commit all 5 files**.

The checkbox can be half ticked. That means part of the file is staged.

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

![A diff with a checkbox beside each changed line, and buttons to stage or discard each hunk](../../site/assets/lines.png)

Two unrelated changes in one file can be two commits:

- **A block of changes:** press **Stage hunk** above it.
- **Some lines:** tick them, and press **Stage lines**.

When a file is staged in part, **Not staged** and **Staged** above the diff go from one half to the other. To take
something back out, choose **Staged** and unstage it the same way.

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

Click a file with the right button and choose **Discard changes…**, or press `Cmd+Backspace`. A hunk and picked
lines can be discarded too, from the diff.

**A discarded change is gone.** It was never committed, so Git cannot bring it back. hideGit always asks first, and
what is staged is kept.

## Put changes aside

A stash keeps your changes for later and gives you a clean folder. Press the tray at the right of the count of
changed files, and choose **Stash changes…**, or **Stash with untracked…** to take new files too.

To get them back, press the current branch and go to **Stashes**. **Pop** brings the changes back and removes the
stash. **Apply** brings them back and keeps it.

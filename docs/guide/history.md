# History

![The history, with a coloured line for each line of development, and the selected commit on the right](../../site/assets/history.png)

**History** lists the commits, newest first. Each line of development has its own colour, so you can see where a
branch began and where it was merged. The names on the rows are the branches and tags.

Choose a commit to see its message, its files and what changed in each. A click on the hash copies it.

The button beside the search field shows the history over the whole window, with the author, the hash and the date.
A double click on a commit goes back.

## Find a commit

Press `Cmd+F` and type part of the message, the author's name or the hash. `↑` and `↓` move through the results,
and `Enter` goes to one.

## Read a diff

- `Cmd+D` changes between one column and side by side.
- `J` and `K` go to the next and the previous change.
- Pictures are shown before and after.
- Files in Git LFS show their size.

## See who wrote a line

Open a file in a commit, and choose **Blame** in the `⋯` menu above the diff. Each line shows the commit it came
from, as the file was at that commit.

## Undo something

Click the commit with the right button:

| Choose | What happens | Use it when |
|---|---|---|
| **Revert** | A new commit takes back what this one did | The commit was pushed |
| **Reset, keeping the changes staged** | The commits after it go. Their changes stay, staged | You want to commit them again, differently |
| **Reset, keeping the changes** | The same, with nothing staged | You want to choose again what goes in |
| **Reset, discarding the changes** | The commits after it go, and so do your uncommitted changes | You want to be exactly here again |

The last one asks first, because uncommitted changes cannot be brought back.

## Get back a commit you lost

After a reset, a rebase or a deleted branch, the commits are still there for some weeks:

1. Press the clock beside the search field. This is the reflog: every place your branch was, the newest first.
2. Choose **Not on a branch**, to leave only the commits that nothing leads to any more.
3. Choose one to see what is in it.
4. Click it with the right button and choose **New branch here…**. The commit is in that branch now.

## Copy a commit to this branch

**Cherry-pick onto this branch**, in the commit's menu, applies what it changed as a new commit here. The original
stays where it is.

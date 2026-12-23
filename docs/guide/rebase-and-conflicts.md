# Rebase and conflicts

## Tidy up before you share

An interactive rebase lets you put your commits in order before others see them. In the menu of the branch you
started from, usually `main`, choose the rebase that says **interactively**.

![The rebase plan: four commits, each with what will happen to it](../../site/assets/rebase.png)

The oldest commit is at the top. Drag them into another order, and choose what happens to each:

| Choose | Key | What happens |
|---|---|---|
| **pick** | `P` | The commit stays as it is |
| **reword** | `R` | It gets the message you type here |
| **edit** | `E` | The rebase stops after it, so that you can change it |
| **squash** | `S` | It joins the commit above, and both messages are kept |
| **fixup** | `F` | It joins the commit above, and its message is lost |
| **drop** | `D` | It is left out |

**Nothing changes until you press Start rebase.** `Esc` closes the plan and leaves everything as it was.

A rebase gives your commits new hashes. If they were on the server already, the next push has to be
[forced](./branches.md#when-a-push-is-refused). Do not do that to a branch other people work on.

## Resolve conflicts

A conflict is when both sides changed the same lines, and Git cannot know which to keep. The files in conflict come
first under **Changes**, with a `!`. Open one:

![The conflict resolver: our side, their side and the result below](../../site/assets/resolver.png)

1. Compare the two sides, and press **Take ours**, **Take theirs** or **Take both**. Or type in **Result** what
   belongs there.
2. Taking a side goes on to the next conflict. `Cmd+]` and `Cmd+[` go to the next and the previous one, and `Cmd+Z`
   takes the last decision back.
3. When all are decided, press **Mark resolved**.
4. When no file is left, press **Continue** at the top of the window.

**Start over** takes back what you decided about the conflict on screen. For a picture, a lock file or a deleted file, there is no line
to choose: **Whole file…** takes one side as it is.

### Which side is ours

| You are doing | Ours | Theirs |
|---|---|---|
| A merge | Your branch | The branch you are merging |
| A rebase | The branch you are rebasing onto | Your own commit |
| A cherry-pick | Your branch | The commit you are copying |

In a rebase they are the other way round from a merge. That is how Git names them, and hideGit reminds you there.

## Give up safely

While a merge or a rebase is in progress, a banner across the window has **Abort…**. It puts the repository back
exactly where it was before you began. A rebase can also leave out the commit it stopped at, with **Skip this commit**.

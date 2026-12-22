# Branches and syncing

![The branch panel, with a search field and tabs for branches, tags, stashes and remotes](../../site/assets/branches.png)

Press the current branch at the top to see them all. Type to find one, and press `Enter` to go to it.

## Work on a branch

- **Make one:** **New branch…**, at the bottom of the list. It starts from where you are.
- **Go to one:** choose it. A branch that is only on the server becomes one of yours that follows it.
- **Rename or delete one:** click it with the right button, or press its `⋯`.

If changing branch would overwrite your work, Git refuses and hideGit shows which files. Commit or stash them first.

## Pull, push and publish

The third button at the top always offers the next step:

| It says | It means |
|---|---|
| **Fetch** | Nothing to send or receive. Ask the server whether that is still so |
| **Pull 3 commits** | The server has commits you do not |
| **Push 2 commits** | You have commits the server does not |
| **Publish branch** | This branch is only on your computer |

The arrow beside it has the other ways to sync.

When both sides have new commits, hideGit asks how to join them. **Merge** keeps both lines and joins them with a
commit. **Rebase** puts your commits after theirs. If your Git is already set up for one of them, it is not asked.

### When a push is refused

Somebody else pushed first. Pull, and push again. After a rebase of commits that were already on the server, the
push has to be forced: choose **Force push with lease…** in the arrow's menu. It still refuses if there is a commit
there that your branch never had.

## Merge

Go to the branch that should receive the work, and choose **Merge** in the other one's menu. The menu names both,
so there is no doubt about the direction. In the history, you can drag a branch onto another.

If both changed the same lines, see [Resolve conflicts](./rebase-and-conflicts.md#resolve-conflicts).

## Tags

Under **Tags**, **New tag…** marks the current commit, and **New annotated tag…** gives it a message. A new tag is
only on your computer until you choose **Push** in its menu.

## Remotes

A remote is a server your repository knows. Under **Remotes** you can add one, change its URL or remove it.
Removing it changes nothing on the server.

## Two branches at once

A worktree is a second folder of the same repository, on another branch. Choose **Check out in a new worktree…** in
a branch's menu, and a folder for it. It opens as a repository of its own, so you can review one branch and keep
working on another.

## Submodules

A repository with submodules has a tab for them. Each one offers what it needs: to be set up when its files are not
there, or to return to the commit your project records.

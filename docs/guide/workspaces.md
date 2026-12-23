# Several repositories together

A product is often more than one repository: `api`, `app` and `docs`, each with its own history, in one folder. When
that folder is a repository too, hideGit shows them together. It calls this a **workspace**.

There is nothing to set up. Open the outer repository, and hideGit finds the ones inside it, up to two folders deep.
Submodules and worktrees do not count: they belong to the repository that has them.

## The overview

![The overview of a workspace with five repositories, and a task in three of them on the left](../../site/assets/workspace.png)

**Overview**, beside **Changes** and **History**, has a line for each repository:

| Column | It says |
|---|---|
| **Branch** | The branch it is on, or what is not finished in it, such as a rebase |
| **Changes** | How many files you have not committed |
| **Remote** | How many commits there are to push `↑` and to pull `↓` |
| **Fetched** | When it last asked the server. The numbers of **Remote** are from then |

Press a line to open that repository. `Cmd+0` brings you back from any of them.

Above the table is what there is to do: **3 with changes**, **2 to push**, **1 to pull**. Press one to see only
those, and again to see all.

## Go from one to another

Press the name at the top left. The list has each workspace as a group. The one you are in is open, and the others are
folded until you press them. Type the name of a workspace to find everything in it.

A dot means that something is not committed. On a folded group, it is in one of its repositories.

A workspace stays in the list after you close it, and the next time you start hideGit. To take it off, press the right button on
its name and choose **Remove from the list**. Nothing is deleted, and it is back when you open it again. While one of its repositories
is open, it cannot be taken off.

## Fetch and pull them all

- **Fetch all** asks every server for news, and changes none of your files.
- **Pull all** fetches, and then brings in what is new wherever nothing of yours is in the way.

Pull all never merges, rebases or stashes. A repository with changes, with commits of its own to bring together, or
in the middle of something is left as it was, and its line says why. If one fails, the others go on.

There is no button to push or commit in all of them. For a change that belongs together, there are
[tasks](#one-task-in-several-repositories).

## One task in several repositories

A change often takes a branch in `api` and one in `app`. When repositories of a workspace are on a branch with the same
name, hideGit shows them as one task, to the left of the overview.

### Start it

1. Press **Start a task…**.
2. Type the name of the branch, and mark the repositories that take part.
3. Press **Start**.

The branch starts from the main one, as it was last fetched. Press **from origin/main** to choose another. hideGit says
beforehand if a repository has files you did not commit, which go along, or a branch of that name, which it goes to.

A task you began in a terminal is there too. All it takes is the same name.

### Commit

The task has the changed files of each repository. Press one to read what changed, and **Overview** to go back.

Write one message and press **Commit in 2 repositories…**. hideGit lists what goes where, and makes a commit in each once you
agree. What you left without a tick in a repository that is open
stays out, and if something is staged in one, only that goes in. To leave a repository out, clear the box beside its name.

They are separate commits. If one is refused, by a hook for instance, the others stay. Its line says why, your message is
kept, and pressing the button again is only about that one.

### Push and open the pull requests

**Push** sends the branch of each repository that is marked.

**Pull requests…** opens one in each repository on GitHub, with the same title and text, and links from each to the others.
Turn **Link them to each other** off if one of the repositories is private and another is not, because a link has its name.
Where hideGit may not open one, **Open in the browser** has the page ready with everything filled in.

Below the name of each repository you then see its pull request, its checks and its review. For those that are not open
in hideGit, choose **Refresh pull requests** in the menu beside the branch.

Merge each on GitHub when it is ready. hideGit does not merge them together, because the order can matter.

## Make a workspace

1. Press the repository's name at the top, and then **New workspace…**.
2. Give it a name, and choose the folder it goes in.
3. Add the repositories. Paste the address of each and press **Add**, or choose one with **From this computer…**.
4. Press **Create**.

hideGit makes the outer repository and clones the others into it. It also writes a `.gitignore`, so that the outer
repository leaves the others alone, and a short README. The first commit is yours to make.

A repository from your computer is cloned again, and its folder stays where it is. What you have not committed or
pushed stays only there, and the dialog says how much that is. To take the folder itself, with everything in it, turn on
**Move the folder here instead**.

If one cannot be cloned, its line says what went wrong. Press **Try again** once it is settled.

### Add a repository

Press **+** in the overview. It works in the same way.

## Clone the whole workspace somewhere else

Whoever clones the outer repository gets an empty workspace, because Git does not record what is in the others' folders.
A list solves that:

1. Press **Save the list of repositories**, below the table.
2. Commit the new file, `workspace.toml`, and push it.

Whoever clones it then sees every repository in the overview, with a **Clone** button. **Clone all…** shows all the
addresses first, and clones them once you agree.

The file is text, and you can edit it:

```toml
[[repository]]
path = "api"
url = "https://git.example/team/api.git"

[[repository]]
path = "docs"
url = "git@git.example:team/docs.git"
branch = "next"             # optional
```

hideGit adds to it when you press the button again, and changes nothing that is there. It leaves passwords out of the
addresses.

Look at the addresses before you clone a list that somebody else made. hideGit clones nothing by itself, and refuses an
entry that would leave the folder or run a program. It then says which one, and why.

# Several repositories together

A product is often more than one repository: `api`, `app` and `docs`, each with its own history, in one folder. When
that folder is a repository too, hideGit shows them together. It calls this a **workspace**.

There is nothing to set up. Open the outer repository, and hideGit finds the ones inside it, up to two folders deep.
Submodules and worktrees do not count: they belong to the repository that has them.

## The overview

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

## Fetch and pull them all

- **Fetch all** asks every server for news, and changes none of your files.
- **Pull all** fetches, and then brings in what is new wherever nothing of yours is in the way.

Pull all never merges, rebases or stashes. A repository with changes, with commits of its own to bring together, or
in the middle of something is left as it was, and its line says why. If one fails, the others go on.

There is no button to push or commit in all of them.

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

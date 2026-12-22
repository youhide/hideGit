# 0017 — A list of a workspace's repositories, when somebody asks for one

- **Status:** Accepted
- **Date:** 2026-12-22
- **Adds to:** [ADR-0016](./0016-workspaces-are-found.md)

## Context

A workspace is found, not declared: the repositories in the folders of another one are its members. That says nothing on
a machine where they are not. Whoever clones the outer repository gets a README and a `.gitignore`, and has to find out
from them, or from somebody, what goes into which folder.

The outer repository is the place to write it down, because it is what everybody has. What is written there comes from
whoever can push to it, though, or from an archive that somebody unpacked. A list that says "clone this address into that
folder" is a list of instructions from a stranger.

## Decision

**`workspace.toml` in the outer repository can list the members.** hideGit writes it when somebody asks for *Save the list
of repositories*, and otherwise never. Without the file everything is as ADR-0016 has it, and with it too: what is in the
folders is what the workspace is. The list only adds what is missing.

```toml
# The repositories of this workspace, for whoever clones it.

[[repository]]
path = "api"
url = "https://git.example/team/api.git"

[[repository]]
path = "site/docs"
url = "git@git.example:team/docs.git"
branch = "next"
```

- **TOML**, because people edit it by hand, a comment in it survives, and a line that changed is a line in a diff.
  `branch` is optional, and is the one to check out instead of the remote's own. The name has no `hidegit` in it: nothing
  in the file is about hideGit.
- **Saving adds the members that are not in the list** at its end. Nothing that is there is changed, reordered or taken
  out. If the rules of the outer repository ignore the file, a line that lets it through is added to `.gitignore`.
- **A password or a token is never written.** They are taken out of the address, which works for whoever has their own. A
  member without an address that others could use, such as one that was cloned from a folder, is left out, and hideGit
  says so.
- **A repository with a list and no members is a workspace too.** That is what a fresh clone of one is.

**Nothing in the list happens by itself.** A member that is missing is a row of the overview with its address, and is
cloned when somebody presses *Clone* there. *Clone all* shows every address first.

What the list may say:

| | Rule |
|---|---|
| `path` | One or two plain names of folders, by the rules for all systems at once: no `..`, nothing absolute, no `.git` in any spelling, no name that Windows reserves, and no two in the same folder or in each other. Before a clone, no folder on the way may be a link, and nothing may be there |
| `url` | `https`, `http`, `ssh`, `git`, or `user@host:path`. No path or `file:` address, no helper such as `ext::`, no name, password or query for HTTP, nothing that is not visible ASCII |
| `branch` | A name that Git allows for a branch |

An entry that breaks a rule is not offered, and the overview says which one and why. The clone goes the way every clone
does: arguments in a vector, `--` before the operands, and `GIT_PROTOCOL_FROM_USER=0`, with which Git refuses what it only
allows for an address that a person typed. Submodules are not cloned along.

## Alternatives considered

**`.gitmodules`.** It has the fields. It also has a meaning, which is that the outer repository records a commit of each,
and tools act on it.

**A list that decides what the workspace is.** Then the file and the folders can disagree, and one of them has to win. A
file that somebody forgot to edit would hide a repository that is there.

**Reading it from the last commit instead of the folder.** It would not be safer, because the commit is from the same
stranger, and somebody who edits the file would not see what it does.

**Cloning everything when the workspace is opened.** It is what the list is for, and it would connect to addresses that
nobody has looked at.

## Consequences

- There is a file format to keep. It has three keys, and unknown ones are let through for a later version.
- Two people can both save the list, and Git merges it like any text.
- `file:` addresses are refused, so a list cannot be tried out against a folder on the same machine.

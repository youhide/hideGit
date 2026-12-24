# 0020 — The index learns from a status

- **Status:** Accepted
- **Date:** 2026-12-24
- **Adds to:** [ADR-0002](./0002-git-backend-hybrid.md), by which gitoxide reads and `git` writes. Until now reading wrote
  nothing.

## Context

The index has the time and the size of every file, and a file that has both is not read. A checkout to another branch and
back, a formatter that finds nothing to do, or a copy of the folder give files another time and the same content. Those are
read, and compared, at every status, until something writes the index. `git status` does that by the way. hideGit did
not, so whoever only uses hideGit had it read them after every save.

20,000 such files of 9 KB make a status take 210 ms instead of 15, and larger ones more.

## Decision

**When a status has read files that did not change, hideGit has `git` write their times to the index**, two seconds later.

- **By `git status`**, without untracked files, submodules and renames. It compares first, and takes the lock only
  to look at the index against `HEAD` and to write it: 17 ms for those 20,000 files.
- **It gives way.** If the index is locked it does nothing, and says nothing. If hideGit itself is about to write, that waits
  for a refresh that has begun, and none begins until it is over.
- **It ends.** What was written makes the watcher tell of a change, and the status after that finds no such file. If it
  does, the next refresh is due after 5 seconds at the earliest, then 10, up to 60.
- **It starts nothing that the repository names**, but the filters of those files, which the status has run as well
  ([ADR-0016](./0016-workspaces-are-found.md)). Hooks are off for it.
- **Where `core.fsmonitor` is set, it is left to Git.** Git keeps what the monitor said in the index, and would lose it.
- Only for a repository that is open. A member of a workspace that is summed up is read and nothing else.

## Alternatives considered

**gitoxide can write the index itself**, and knows the new times already. It would be the one thing that gitoxide writes
in a repository, and has to keep what it does not know in the index of every version of Git.

**`git update-index --refresh`** says what it does, and has the lock while it reads the files. A `git add` in a terminal
would fail for as long.

**Remembering it in hideGit** writes nothing. It is gone when hideGit closes, and helps nobody else who reads the
repository.

## Consequences

- A `git` command in a terminal can meet the lock, as with any program that runs `git status`. It is held for
  milliseconds, and only when there is something to write.
- What the overview of a workspace does in a member goes through a handle of its own, and does not wait for a refresh in
  the tab where that member is open. It would have to fall into those milliseconds to be refused.
- The index does not grow by it: one time takes the place of another.
- A hook `post-index-change` does not hear of it.

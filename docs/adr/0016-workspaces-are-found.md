# 0016 — A workspace is found, not declared

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

A product is often several repositories. One way to keep them together is a small repository around them, which
versions what they share, such as a README and instructions, and ignores the folders the others are cloned into:

```
product/          a repository, whose .gitignore has /api/ and /app/, or /* and then !/README.md
  api/            a repository
  app/            a repository
```

Opened in hideGit, `product` said "Nothing to commit", which is true and useless: whether something is uncommitted or
unpushed anywhere in the product took opening each of them.

Three things were looked at before deciding:

- **Nothing in Git says that `api` belongs to `product`.** It is ignored, so neither `git status` nor gitoxide's status
  names it.
- **Looking for them is cheap.** Two levels of folders take about a millisecond in a product of ten repositories.
- **A status read can run a program.** gitoxide passes a file whose time changed through the filter its attributes
  name, and the command comes from `filter.<name>.clean` or `.process`, which `.git/config` can set, by itself or
  through an `include`. This was tried: a script named there ran on a plain status read. It is what Git does too, and
  it is right for a repository that somebody opened. It is not for one that hideGit found by itself in, say, an
  archive that was unpacked. gitoxide does not know `core.fsmonitor`, and hooks do not run on a read.

## Decision

**A repository with other repositories in its folders is a workspace, and they are its members.** There is nothing to
set up, and hideGit writes nothing about it, in the repository or anywhere else. Where somebody asks hideGit to make
one, or to add to one, it writes the line in `.gitignore` that they would.

- **A member is a folder with a `.git` folder of its own**, one or two levels down. A `.git` *file* is a worktree or a
  submodule. One the index of the outer repository records is a submodule too, whatever its `.git` is. Both are shown
  as that already.
- **The search does not go into** a member, a link, `.git`, `node_modules` or `target`.
- **From a member, the way up is only to a repository that hideGit knows**, because it was opened before. A home
  folder that is a repository should not turn everything below it into a workspace.
- **The list of repositories has the workspaces of everything hideGit knows**, found again at every start and not
  written down. Finding one reads folders and one index. Its members are only summed up when the list is on screen.
- **A member is summed up, not opened**: what is checked out, how many files changed, how far it is from its upstream
  and when it was last fetched. No watcher, no history and no pull requests until it is chosen, and then it is a
  repository like any other. At most four are read at a time, on the blocking pool.
- **A summary runs nothing that belongs to the member.** Of the configuration, what the repository itself sets is not
  trusted with programs. A member that belongs to another user is not read, unless `safe.directory` lists it, as
  Git has it.
- **Fetch all and Pull all go through `git`**, with everything that `git` does in each: its hooks, its configuration,
  its credentials. Somebody pressed a button that says so. Pull all only fast-forwards, and leaves a member alone when
  that is not simple. There is no push and no commit for all.

## Alternatives considered

**A file that lists the members**, as other tools have. It says exactly what is meant, and has to be written, kept
and agreed on. The folders already say it.

**Submodules.** They are Git's own answer, and another one: the outer repository records a commit of each. Whoever
wants that has it already, and hideGit shows it. The point here is that the repositories go on separately.

**Opening every member**, each in a tab. Ten watchers, ten histories and ten rounds of polling for a glance at ten
numbers. It also runs what their configuration says.

**`git status` in each**, in place of gitoxide. It knows `core.fsmonitor`, which is one more program that a repository
can name.

## Consequences

- Any repository with others in its folders gets the overview, whether or not its owner thinks of it as a workspace.
  Without any, nothing changes.
- **A filter that only the repository's own configuration names is left out of a summary**, that of `git-crypt` among
  them. A file whose time changed and whose content did not may count as changed until the member is opened. Git LFS
  is not affected where `git lfs install` wrote to the user's configuration, as it does by default.
- **When it was last fetched is the time of `FETCH_HEAD`.** A clone does not write one, and a fetch that fails leaves
  it empty. hideGit then says that it does not know.
- Deeper than two levels is not found. Going deeper costs every repository without members, at every start.

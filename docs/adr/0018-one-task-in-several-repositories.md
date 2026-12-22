# 0018 — One task in several repositories is several commits

- **Status:** Accepted
- **Date:** 2026-12-22
- **Adds to:** [ADR-0016](./0016-workspaces-are-found.md), which has no push and no commit for all of a workspace. That
  stays so for the workspace. This is about what somebody does in some of its repositories, chosen one by one.

## Context

A change to a product often takes a change in several of its repositories: a field in `api`, its use in `app`, a page in
`docs`. Today that is the same branch name typed three times, three messages, three pushes, three pull requests, and links
between them that somebody has to remember.

**It cannot be made one step.** A commit is an object in one repository, and a reference moves in one repository. Git has
a transaction for several references of one repository, and none across two. Between the first and the second commit
hideGit can be closed, a hook can say no, a key can be locked, and what was made in the first is there. The same goes for
pushes to two servers, and for pull requests, which is where others see it at once.

It could be made to look like one step by taking back what was done. A commit can be undone while nobody has it, and only
if no hook did anything with it. A push cannot be, once somebody fetched. And a pull request that was opened has sent its
mails. A tool that promises all or nothing would keep that promise until the day it matters.

## Decision

**hideGit does each repository by itself, and says of each what came of it.** Nowhere does it say that they are one.

- **A task is a branch name.** The members that have the same branch checked out, other than the one that others are merged
  into, are one task. Nothing is written down about it, so a task that was started in a terminal is one too, and it ends
  when they go to other branches. Two are needed: one repository on a branch is what it always was. The outer repository
  counts as one of them here.
- **Which branch others are merged into** is what `refs/remotes/<remote>/HEAD` says, and else the first of `main`,
  `master`, `trunk` and `develop` that there is.
- **Starting one** makes the branch in each member that was chosen, from that branch as it was last fetched, or from
  another that was chosen for it. Before anything runs, each row says what is in the way: what is not committed, and would
  go along, an operation that is not finished, a branch of that name that is there and would be gone to.
- **A commit takes one message to every member that was chosen, as one commit in each.** What goes where is listed first:
  what is staged in it, or every file if nothing is, which is the rule that *Changes* has. If a repository is not as it was
  shown any more when its turn comes, it is left alone. Hooks run in each as always, and may refuse in one.
- **A push sends the branch**, under its own name, in each that was chosen. Never by force.
- **A pull request is opened in each that is on GitHub**, with one title and one text. When all numbers are known the text
  of each gets links to the others. That can be turned off, because a link names a repository, and it can be private
  while the other is not.
- **Merging is not offered for all of them.** The order can matter, and only the people who wrote it know it.

**When it stops halfway**, what is done is done, and stays. The row of each says so: committed, refused by a hook with what
the hook said, left alone and why. The message is kept, and those that did not go through are still chosen, so pressing the
button again goes on with only them. The same holds for pushes and for pull requests: one that is there already is not opened
twice, and gets its links. It is one from this branch in the repository that it is pushed to. Somebody else's, from a
fork with a branch of the same name, is not, and nothing is written into it.

**What GitHub does not let hideGit do** is done in the browser, on a page with the branches, the title and the text filled
in. One press for each, not a window for each at once.

**No poll of its own.** The state of the checks and the reviews comes from the polling of the repositories that are open.
For the others it is what was read when the pull requests were looked at, and it is read again when somebody asks.

## Alternatives considered

**Undoing the commits that went through when one is refused.** It throws away what worked for what may be a misspelled word,
and it is not all or nothing either: a `post-commit` hook has run.

**Checking first whether all of them would go through.** There is no way to ask a hook without running it, and what it says
can depend on what it did before.

**A file or a reference that says which repositories belong to a task.** It would have to be kept right by everybody who
works on it, with or without hideGit. The branch name is what people agree on already.

**One commit of the outer repository that records the others**, which is what submodules are.

## Consequences

- Members that are on a branch of the same name by chance, such as `fix`, are shown as one task. Nothing is done to them
  unless somebody chooses them.
- A reviewer who merges one of the pull requests and not the others leaves the product with half of the change. The links
  make that visible, and do not prevent it.
- Opening a diff of a member runs what its configuration names, as opening the member does. Somebody pressed it.

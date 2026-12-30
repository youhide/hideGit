# Architecture Decision Records

An ADR records a decision that was genuinely contested — what was chosen, what was rejected, and
what it costs — at the moment it was made. It is not documentation of how the system works
(that is [ARCHITECTURE.md](../ARCHITECTURE.md)); it is the reasoning that would otherwise be lost
and re-litigated every six months.

## Index

| # | Decision | Status |
|---|---|---|
| [0001](./0001-gui-toolkit-iced.md) | Use iced as the GUI toolkit | Superseded by 0010 |
| [0002](./0002-git-backend-hybrid.md) | Hybrid Git backend: gitoxide for reads, `git` CLI for writes | Accepted, amended by 0011 |
| [0003](./0003-forge-github-first.md) | GitHub first, behind a `Forge` trait; device flow, no embedded secret | Accepted |
| [0004](./0004-license-gpl3.md) | License under GPL-3.0 | Superseded by 0014 |
| [0005](./0005-progress-and-cancellation.md) | Progress and cancellation by parsing stderr and killing the child | Accepted |
| [0006](./0006-poll-pull-requests-over-graphql.md) | Poll pull request state over GraphQL, not conditional REST | Accepted |
| [0007](./0007-rebase-plan-through-the-environment.md) | Drive interactive rebase by handing the plan through the environment | Accepted |
| [0008](./0008-translations-as-toml-catalogues.md) | Translate through TOML catalogues, with no i18n runtime | Accepted |
| [0009](./0009-native-menu-bar.md) | A native menu bar on macOS, built from the command palette's table | Superseded by 0012 |
| [0010](./0010-gpui-for-the-ui.md) | GPUI for the interface, and the identity hideGit's siblings share | Accepted |
| [0011](./0011-a-git-of-our-own-in-reserve.md) | A Git of our own, in reserve on macOS and Windows | Accepted |
| [0012](./0012-menus-drawn-by-gpui.md) | The same menus on every platform, through GPUI | Accepted |
| [0013](./0013-ask-what-git-would-ask.md) | Ask what Git and ssh would ask in a terminal | Accepted, amended by 0019 |
| [0014](./0014-mit-or-apache-license.md) | License under MIT or Apache-2.0, like the rest of the family | Accepted |
| [0015](./0015-hidegit-replaces-itself.md) | hideGit replaces itself, when its user says so | Accepted |
| [0016](./0016-workspaces-are-found.md) | A workspace is found, not declared, and its members are summed up | Accepted |

## Conventions

- Filename: `NNNN-short-kebab-title.md`, numbered sequentially from 0001.
- **Never edit an accepted ADR to change its decision.** Write a new one that supersedes it, and
  mark the old one `Superseded by NNNN`. The record of what was believed at the time is the point.
- Correcting a typo or adding a link is fine. Rewriting the reasoning is not.

**Status** is one of: `Proposed` · `Accepted` · `Superseded by NNNN` · `Deprecated`.

## Structure

```markdown
# NNNN — Title

- **Status:** Accepted
- **Date:** YYYY-MM-DD

## Context
What forced a decision. Constraints, facts, and what was actually verified.

## Decision
What was chosen, stated plainly.

## Alternatives considered
Each option, and the specific reason it was not chosen.

## Consequences
What this buys, what it costs, and what has to be revisited later.
```

## When to write one

Write an ADR when a choice is expensive to reverse, when a reasonable engineer would ask "why not
the obvious thing instead", or when a constraint drove the decision and that constraint will not
be visible from the code.

Do not write one for choices that are conventional, cheap to reverse, or self-evident from the
code itself.

If you want to change a decision an ADR recorded, **open an issue proposing a superseding ADR
before writing code.** The decision may well be wrong — [ADR-0002](./0002-git-backend-hybrid.md)
in particular is expected to be superseded — but it should be reversed deliberately, not in
passing.
| [0017](./0017-a-list-of-repositories-when-asked.md) | A list of a workspace's repositories, when somebody asks for one | Accepted |
| [0018](./0018-one-task-in-several-repositories.md) | One task in several repositories is several commits | Accepted |
| [0019](./0019-a-named-pipe-asks-on-windows.md) | A named pipe asks on Windows | Accepted |
| [0020](./0020-the-index-learns-from-a-status.md) | The index learns from a status | Accepted |
| [0021](./0021-a-notification-library-for-each-system.md) | A notification library for each system | Accepted |

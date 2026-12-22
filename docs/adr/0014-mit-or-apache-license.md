# 0014 — License under MIT or Apache-2.0, like the rest of the family

- **Status:** Accepted
- **Date:** 2026-12-22
- **Supersedes:** [0004](./0004-license-gpl3.md)

## Context

[ADR-0004](./0004-license-gpl3.md) chose GPL-3.0 when hideGit stood alone. Since
[ADR-0010](./0010-gpui-for-the-ui.md) it shares its toolkit, its design and part of its drawings with hideTerm
and hideCore, which are both MIT OR Apache-2.0. Code can move from them to hideGit. It cannot move back without
being licensed again each time.

What was checked before changing it:

1. **Who holds the copyright.** Every commit on `main` is the maintainer's. Nobody else has to agree.
2. **Nothing copied from Zed**, the GPL-3.0 application GPUI was written for. On 2026-12-22 every run of five
   lines in `crates/` was compared with Zed's source: the only match is the usual way to read a hexadecimal
   digit. No icon shares a shape with Zed's.
3. **Dependencies.** None requires the GPL. Four are MPL-2.0, which asks for changes to their own files to stay
   open and nothing of hideGit's.

## Decision

License hideGit under MIT **or** Apache-2.0, at the user's option, from the first version after 0.0.3.
Contributions are accepted under both.

## Alternatives considered

**Keep GPL-3.0.** It guarantees that a fork stays open, which was the reason for choosing it. Rejected because
the family sharing code is worth more to the project now than that guarantee.

**GPL-3.0 for all three.** It keeps the guarantee and lets code move. Rejected because it takes from hideTerm and
hideCore a permission they already give.

## Consequences

- **Code moves freely between the three projects.**
- **A fork can be closed.** This is what ADR-0004 set out to prevent, and it is accepted here.
- **GPL code can no longer be copied in**, which GPL-3.0 allowed. Zed's is the likely source of such a mistake:
  studying it is fine, copying is not.
- **Versions up to 0.0.3 stay under GPL-3.0** for whoever has them. That grant cannot be withdrawn.
- **The Git in the macOS and Windows packages stays GPL-2.0**, with its licence beside it
  ([ADR-0011](./0011-a-git-of-our-own-in-reserve.md)). hideGit runs it as a separate program, so its licence does
  not reach hideGit's code.

# Contributing to hideGit

Thanks for considering a contribution. hideGit is early — foundational decisions are still open
to argument, and a well-reasoned objection to an [ADR](./docs/adr/README.md) is as valuable as code.

By participating you agree to the [Code of Conduct](./CODE_OF_CONDUCT.md).

## Before you start

Read these first. They will answer most "why is it done this way" questions:

- [ARCHITECTURE.md](./docs/ARCHITECTURE.md) — crate boundaries, the `GitBackend` seam, concurrency model
- [ROADMAP.md](./docs/ROADMAP.md) — what is in scope right now versus deliberately deferred
- [The ADRs](./docs/adr/README.md) — the reasoning behind each major technical decision

If you want to change something an ADR decided, **open an issue proposing a superseding ADR**
before writing code. The decision may well be wrong; it just should not be reversed silently in
a pull request.

## Development environment

| Requirement | Notes |
|---|---|
| Rust 1.88+ | `rustup toolchain install stable` |
| `git` 2.30+ on `PATH` | Not optional — hideGit shells out to it. See [ADR-0002](./docs/adr/0002-git-backend-hybrid.md) |
| A GPU with Vulkan, Metal or OpenGL 3.3 | iced renders via `wgpu` |

On Linux you will also need the usual windowing and font development packages
(`libxkbcommon-dev`, `libwayland-dev`, `libfontconfig1-dev` or your distribution's equivalents).

No C toolchain is required. That is a deliberate consequence of choosing gitoxide over libgit2.

```sh
git clone https://github.com/<owner>/hideGit
cd hideGit
cargo run                       # opens the welcome screen
cargo run -- /path/to/a/repo    # opens a repository straight away
```

Set `HIDEGIT_LOG` to change what is logged — `HIDEGIT_LOG=hidegit=debug,hidegit_core=debug` logs
every `git` invocation with its full argument vector, which is usually what you want when
something behaves unexpectedly.

## Repository layout

```
crates/
  hidegit-core/    Git domain model and the GitBackend implementation.
                   No UI, no async runtime, no network. Testable headless.
  hidegit-forge/   Forge trait + GitHub implementation. Auth, PR polling.
  hidegit-app/     State, messages, update, key bindings, theme colours and
                   translations. No toolkit.
  hidegit-ui/      iced views and widgets, the commit-graph canvas.
  hidegit/         Binary. Wiring, configuration, logging.
docs/              Architecture, roadmap, feature specs, ADRs.
```

Dependencies point in one direction only: `hidegit` → `hidegit-ui` → `hidegit-app` →
`hidegit-forge` → `hidegit-core`. **`hidegit-core` depends on neither iced nor
`hidegit-forge`.** A pull request that adds a UI or network dependency to `hidegit-core` will be
asked to move that code somewhere else — keeping the core free of both is what makes it testable
without a window or a token. For the same reason **`hidegit-app` depends on no GUI toolkit**, not
even an optional one.

## Checks your pull request must pass

Run these locally before pushing; CI runs the same set on Linux, macOS and Windows.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
```

`--locked` because the release workflow uses it. Without it here, CI would pass on whatever the
resolver picked that afternoon while the release builds `Cargo.lock`, and the first place the two
could disagree is a tag.

CI runs three more jobs you do not need locally, but which a pull request has to clear:

| Job | What it catches |
|---|---|
| `rust 1.88 (the declared floor)` | Code that needs a newer compiler than `Cargo.toml` promises. Clippy's `incompatible_msrv` catches a standard-library call that is too new; it says nothing about whether the crate graph compiles on 1.88 at all |
| `release build` | `lto = "thin"` and the optimiser, which nothing built until a tag — so a release-only break used to surface at the release |
| `benchmarks` | See [COMMIT_GRAPH.md](./docs/COMMIT_GRAPH.md#performance); a ratio, not a time |

To reproduce the floor:

```sh
rustup toolchain install 1.88.0
RUSTUP_TOOLCHAIN=1.88.0 cargo check --workspace --all-targets --all-features --locked
```

**`RUSTUP_TOOLCHAIN`, not `rustup run`.** `rust-toolchain.toml` at the repository root pins
`channel = "stable"`, and rustup honours a directory override above both the default *and*
`rustup run` — so `rustup run 1.88.0 cargo check` quietly compiles with stable and tells you the
floor is fine. Only the environment variable outranks the file. The CI job sets it for the same
reason; without that line it installed 1.88, said so, and then checked everything with stable.

Clippy warnings are errors. If a lint is genuinely wrong for a piece of code, `#[allow(...)]` it
narrowly with a comment explaining why, rather than loosening the workspace configuration.

Anything touching the commit graph layout or the read backend should also be checked against the
benchmarks, which build a 100,000-commit repository and time the layout:

```sh
cargo bench -p hidegit-core
cargo run -p xtask -- bench-check
```

The numbers to beat are recorded in [COMMIT_GRAPH.md](./docs/COMMIT_GRAPH.md#performance), measured
on a known machine — comparing your laptop against them says as much about your laptop as about your
change.

CI runs the benchmarks too, and gates a **ratio** rather than a time: `bench-check` fails if laying
out a visible window with checkpoints is less than 50× faster than laying it out without them. Two
benchmarks from the same run divide the machine out, which is what makes them worth failing a build
over. Absolute times are not gated, because a shared runner is two to three times slower on a bad
minute and a gate that trips on noise is one people learn to re-run until it passes.

If you change `assets/icon.svg`, regenerate everything derived from it and commit the result — the
Windows build reads the generated `.ico` at build time, so a checkout has to contain it:

```sh
cargo run -p xtask -- icons
```

See [assets/README.md](./assets/README.md) for what that produces and why each format exists.

## Testing expectations

| Layer | What is expected |
|---|---|
| `hidegit-core` | Unit tests against fixture repositories built by a test helper. Every `GitBackend` method has coverage, including the error paths. |
| `hidegit-forge` | HTTP interactions mocked. No test may reach the network or require a real token. |
| `hidegit-app` | State transitions and message handling, in the test module of the file they belong to — `app.rs` for `update`. States other tests start from go in `fixtures.rs`. |
| `hidegit-ui` | Laying the interface out goes in `render.rs`, which builds each screen state through `iced_test` against a real headless renderer. Rendering is not asserted pixel by pixel. |

A `view` that panics ends the process, so a state that can be reached needs a test that lays it out.
`render.rs` asserts on text a user would look for rather than only on the absence of a panic: a
`view` that silently rendered nothing would lay out perfectly happily, and a test that checked
nothing else would pass against it.

**A message whose whole job is to reach the backend is tested by running its `Task`.** `app/tests/drive.rs`
executes one to completion and returns the messages it produced, so a test can assert the operation
happened rather than that a button carried the message that would have caused it — the strongest
assertion available before it existed. Reach for it whenever `update` answers with `blocking(…)` and
the state that comes back says nothing about what was asked for.

Anything touching the commit graph layout needs a test. It is the component most likely to regress
subtly and the one users notice first — see [COMMIT_GRAPH.md](./docs/COMMIT_GRAPH.md).

## Working on the Git layer

Everything that reads a repository goes through `gix`. Everything that writes to a remote or
rewrites history goes through the system `git` binary. When adding a shell-out, follow the
invariants in [ARCHITECTURE.md](./docs/ARCHITECTURE.md#shelling-out-safely) — in particular:

- Never build a command by string concatenation. Pass arguments as a vector.
- Set `GIT_TERMINAL_PROMPT=0`. A subprocess that blocks on a hidden prompt is an app that hangs.
- Parse machine-readable formats (`--porcelain=v2`, `-z`), never human output.
- On failure, surface `stderr` to the user verbatim. Do not paraphrase Git's error messages.

## Adding a new forge (GitLab, Bitbucket, Gitea…)

Implement the `Forge` trait in `hidegit-forge`.
[ARCHITECTURE.md](./docs/ARCHITECTURE.md#forge-integration) documents the trait, what a new
provider must supply, and the constraints on authentication — most importantly that **no OAuth
client secret may be embedded in the binary**, because it would not be a secret in an open source
application.

New forges are post-1.0 by default. If you want to land one earlier, open an issue first so we can
agree the trait is stable enough to build against.

## User-facing text

New strings go in `crates/hidegit-app/locales/en.toml` with a key, not inline at the call site. The
code reads them through `app.text.get("some.key")`; see
[ADR-0008](./docs/adr/0008-translations-as-toml-catalogues.md).

The application is **not yet fully converted** — the catalogue landed with the settings panel moved
across to prove it, and roughly 690 literals elsewhere are still inline. That is work in progress
rather than a pattern to copy: if you are adding text, add a key.

Two things never go in the catalogue: Git's own output, which reaches the user verbatim on purpose,
and anything that came out of a repository — branch names, paths, remote URLs, commit messages.

## Commits and pull requests

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/):

```
feat(core): add rename detection to diff
fix(ui): keep graph scroll position after fetch
docs(adr): supersede 0002 with gix-native push
```

Scopes match crate names (`core`, `forge`, `ui`, `app`) or `docs`, `ci`, `build`.

For pull requests:

- One logical change per PR. Split refactors from behaviour changes — it makes review possible.
- Describe what a reviewer should check, not just what you did.
- Update the relevant document in `docs/` in the same PR. Documentation that lags the code is
  worse than no documentation, because people trust it.
- Draft PRs for work in progress are welcome, especially for anything architectural.

## Licensing of contributions

hideGit is [GPL-3.0](./LICENSE). By submitting a contribution you agree it is licensed under
GPL-3.0. Do not paste code from a proprietary product or from a project under an incompatible
license — including code produced by an AI assistant that you have reason to believe reproduces
such a source.

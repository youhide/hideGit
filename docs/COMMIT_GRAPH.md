# Commit Graph

The commit graph is what hideGit draws that no control draws for it, and the highest-risk component: the one most
likely to regress subtly, and the one users notice first when it does.

Ships in [M1](./ROADMAP.md#m1--scaffold--read-only-viewer).

## Contents

- [The split](#the-split)
- [Data model](#data-model)
- [Lane assignment](#lane-assignment)
- [Edge routing](#edge-routing)
- [Rendering](#rendering)
- [Performance](#performance)
- [Testing](#testing)
- [Known hard cases](#known-hard-cases)

## The split

| | Where | What |
|---|---|---|
| **Layout** | `hidegit-core` | Commits in, geometry out. Pure function. No I/O, no colours, no pixels. |
| **Rendering** | `hidegit-ui` | Geometry in, painted lanes out. Theme, colours, interaction. |

The boundary is what makes this testable. Layout is compared against handwritten expected output
in unit tests that read as descriptions of a history — no window, no GPU, no screenshots.

`hidegit-core` assigns lane **indices**, not colours. Mapping index → colour is a theme concern and
belongs in `hidegit-ui`.

## Data model

```rust
/// Layout for one screenful (plus overscan) of history.
pub struct GraphLayout {
    pub rows:  Vec<GraphRow>,
    pub width: usize,          // max lanes in use — drives horizontal reservation
}

pub struct GraphRow {
    pub commit:   ObjectId,
    pub lane:     usize,          // column this commit's node sits in
    pub kind:     NodeKind,       // Normal | Merge | Root | Boundary
    pub incoming: bool,           // a lane was already descending into this commit
    pub edges:    Vec<Edge>,      // everything drawn in this row's vertical band
}

pub struct Edge {
    pub from: usize,              // lane at the top of this row's band
    pub to:   usize,              // lane at the bottom
    pub role: EdgeRole,
}

pub enum EdgeRole {
    Continue,   // straight through: from == to, commit not involved
    Parent,     // this commit down to a parent
    Merge,      // an additional parent of a merge commit
    Close,      // a lane terminating here (its awaited commit arrived)
}
```

`incoming` exists because edges describe what *leaves* a node. Without it the top half of a node's
own lane has nothing describing it, and a renderer would leave a gap above every commit that is not
a branch tip.

`Boundary` marks a commit whose parents are outside the loaded window — it is drawn with a fade
rather than a line into nothing, so a partially loaded history does not look like a truncated one.

## Lane assignment

Commits arrive in display order: newest first, topologically ordered with a date tiebreak (`gix`
provides this; the layout does not re-sort).

The algorithm keeps a vector of **active lanes**, where each active lane holds the `ObjectId` of the
commit it is waiting to reach:

```
lanes: Vec<Option<ObjectId>>
```

For each commit `c`, in order:

1. **Claim a lane.**
   Find every lane awaiting `c`. If there are none, `c` is a tip: allocate the leftmost free lane
   (reusing a `None` slot before growing the vector, so the graph does not drift right forever).
   If there are several, the **leftmost becomes `c`'s lane** and the others close into it — this is
   a commit that several branches descend from, and each closing lane emits a `Close` edge.

2. **Route the first parent.**
   The first parent inherits `c`'s lane. `lanes[c.lane] = Some(first_parent)`, and a `Parent` edge
   runs straight down. Keeping first-parent history in a single column is what makes a mainline
   readable as a vertical line.

3. **Route additional parents** (merge commits only).
   For each remaining parent `p`:
   - If some lane already awaits `p`, emit a `Merge` edge from `c.lane` to that lane. Do not
     allocate.
   - Otherwise allocate the leftmost free lane, set it to await `p`, and emit a `Merge` edge to it.

4. **Emit pass-through edges.**
   Every lane still active and not otherwise involved in this row emits a `Continue` edge from its
   lane to itself, so the renderer can draw the row's full vertical band without looking at
   neighbouring rows.

5. **Free the lane if `c` is a root.**
   No parents: `lanes[c.lane] = None`. The slot becomes available to the next tip.

### Worked example

```
history                  lanes after each row       row output

●  A   (tip)             [A]                        A: lane 0
│                        [B]
●  B                     [C]                        B: lane 0
├─┐                      [C, D]                     C: lane 0, merge edge 0→1
● │  C                   [E, D]                     C: lane 0
│ ●  D                   [E, E]  ← both await E     D: lane 1
├─┘                      [E]                        E: lane 0, close edge 1→0
●  E                     [ ]                        E: lane 0
```

Row `C` is a merge: first parent `E` stays in lane 0, second parent `D` takes lane 1. Two rows
later, both lanes await `E`; `E` claims lane 0 (leftmost) and lane 1 closes into it.

### Properties this guarantees

- **Deterministic.** The same commit list always produces the same layout. Required for both
  testing and for a stable view across refreshes.
- **First-parent continuity.** A branch's mainline holds one column for as long as it exists.
- **Compact.** Lanes are reused as soon as they free, so width tracks actual concurrency rather
  than growing with history length.
- **Local.** Each row depends only on the lane state carried in — which is what makes incremental
  and windowed layout possible at all.

### Lane colouring

`hidegit-app` maps lane index to a colour, cycling through the theme's `lanes` palette. Because lane
indices are reused, colour is not a stable identifier for a branch — it is a visual aid for
following a line across a screen. The palette must remain distinguishable under deuteranopia and
protanopia; see [UI_SPEC.md](./UI_SPEC.md#theming).

## Edge routing

Rendered geometry, all within a single row's vertical band:

- **Straight** — `from == to`. A vertical line through the band.
- **Diverging** — a merge to a lane on the right: leaves the node horizontally, then curves down
  into the target lane within the same band.
- **Converging** — a lane closing into the node: descends its own lane, then curves in.

Corners are quadratic curves rather than right angles — at typical row heights, right angles read
as visual noise at the density a graph reaches.

Edges are drawn **before** nodes, so nodes sit on top. Within a row, `Continue` edges draw first,
then `Parent`, then `Merge` and `Close`, so the lines that carry meaning are not obscured by
pass-throughs.

## Rendering

`history` and `graph` in `hidegit-ui`. Rows are elements placed by arithmetic, and the lanes behind them are
painted in one pass, so GPUI answers which row or badge the pointer is on.

| Concern | Approach |
|---|---|
| Virtualisation | Only rows intersecting the viewport, plus overscan, are laid out and drawn |
| Row height | Fixed, so scroll position maps to a row index arithmetically |
| Ref badges | Branches and tags are badges on their commit, truncated, with a count of the ones that do not fit |
| Hit testing | GPUI's, on the rows on screen; no per-node geometry search |
| Text | Hashes and dates are painted out of letters that are shaped once, and names are kept whole |

The layout is drawn in two forms: in the left column with two lines to a commit, and over the whole window
with one. What the two share is in `hidegit-app`: which rows are visible, the scroll position, counted in
rows because the forms differ in height, and the scrollbar's thumb. Lanes that do not fit share the last
column, drawn dashed and grey.

A fixed row height is a deliberate constraint. Variable heights would allow richer rows but would
cost the arithmetic scroll mapping, which is what keeps scrolling a 100,000-commit history cheap.

## Performance

**Target: 60fps scrolling on a 100,000-commit repository.**

The GPUI window meets it on a Mac, in a release build: 600 frames of scrolling through 100,000 commits
with `cargo run --release -p hidegit-ui --features fixtures --example scroll`.

| Form | Summaries | Between frames, median | Work in a frame: median / 95% / worst | Frames over 25 ms |
|---|---|---|---|---|
| Column | eight, repeated | 16.67 ms | 2.10 / 3.08 / 3.63 ms | 0 |
| Whole window | eight, repeated | 16.67 ms | 2.76 / 3.57 / 4.86 ms | 0 |
| Column | none alike | 16.67 ms | 2.91 / 4.78 / 5.47 ms | 0 |
| Whole window | none alike | 16.67 ms | 4.37 / 6.45 / 9.81 ms | 0 |

"None alike" is `distinct` after the count, and is what a real history looks like. Taken on an Intel Mac
with other work on it. In a run a few minutes earlier, with the machine busier, the medians were within
0.2 ms of these except the column with none alike, at 4.57 ms, and the whole window, at 2.06 ms; five
frames out of 4,800 went over 25 ms, all with none alike, the longest of them 126 ms.

On Linux it meets it **without a graphics card** as well. On four cores of a 2.3 GHz Xeon in a virtual machine, in
a window of 1400 by 900 on X11, whose display there asks for a frame every 16 ms:

| Form | Summaries | Between frames, median | Work in a frame: median / 95% / worst | Frames over 25 ms |
|---|---|---|---|---|
| Column | eight, repeated | 16.00 ms | 1.52 / 2.51 / 4.37 ms | 0 |
| Whole window | eight, repeated | 16.00 ms | 2.17 / 2.98 / 4.66 ms | 2 |
| Column | none alike | 16.00 ms | 1.72 / 2.59 / 5.79 ms | 2 |
| Whole window | none alike | 16.00 ms | 2.13 / 3.16 / 7.05 ms | 0 |

A frame of the column takes 24 ms of processor there, spread over the four: 20 are Mesa drawing in the place of a
card, and 4 are hideGit's thread, half of them the work above and half handing it to the driver.

What costs is shaping text: GPUI keeps a string it has shaped while the string is on screen, and in a
history that scrolls every hash and date is new. The whole-window form paints them out of letters that
are shaped once, and the author's name out of names that are. Before it did, its work was 10.55 / 15.70 /
27.43 ms on the same Mac. What is left is the summaries.

Measured, not assumed. `cargo bench -p hidegit-core` builds a 100,000-commit repository with
`git fast-import` and times the layout against it. On an Apple M4 Max, macOS 15, release build:

| What | Time | When it happens |
|---|---|---|
| **Lay out one visible window at row 50,000** | **52 µs** | Every frame — 0.3% of a 60fps budget |
| The same window, with checkpoints skipped | 23.9 ms | Would miss the frame budget outright |
| Walk and topologically order 100,000 commits | 1.19 s | Once, when a repository opens |
| Build checkpoints over 100,000 commits | 47.6 ms | Once per loaded page |
| Hydrate one 2,000-commit page into full commits | 14.8 ms | Once per loaded page |
| **Read the working directory after a file save** | **1.26 ms** | Every save, while you type |

The first row is the one that decides whether scrolling is smooth. The gap between it and the
second is the entire justification for checkpoints: without them the per-frame cost grows with how
far down the history you have scrolled, and by row 50,000 it is 450× over budget.

Everything else runs off the UI thread. The 1.19 s ordering pass is the cost of opening a repository
that size — it is the first-screen latency, and the thing to attack if opening feels slow. Until it
is attacked it is at least **said**: opening reports five named steps, and "Counting commits…" is
this row. See [UI_SPEC](./UI_SPEC.md#main-window).

(The table read 1.01 s until M6, when the same benchmark on the same machine measured 1.19 s. The
number moved with the machine, not with the code — nothing in the walk changed between them.)

**The last row used to be the third one.** The filesystem watcher invalidated the memoised walk
whatever had changed, so saving a file in an editor ordered the whole history again: a second of CPU
per save, continuously, while somebody typed. The watcher now says *what* changed — a working-tree
file cannot move a ref, so the memo survives it — and a save reads the working directory and nothing
else. Measured on the same machine and run, that is 1.19 s against 1.26 ms.

**Paging is O(page), not O(total), and this is worth stating because the code reads otherwise.**
`log` walks and *then* slices, so every page appears to pay for the whole history. It does not: the
walk is memoised, and only the first page after an invalidation pays for it. A page at row 50,000
benchmarks within a few milliseconds of the first page — against a full walk that costs three orders
of magnitude more — and `hydrate_a_deep_page_of_2000_at_row_50000` exists next to
`hydrate_one_page_of_2000` so the two can be compared. If they ever diverge, the memo has stopped
working.

Topological order is also why paging cannot be made cheaper by walking less: where a commit sits
depends on the whole graph, so the first page cannot be ordered without walking all of it. The cost
is real, it is paid once each time a branch or a tag is at another commit, and it is the
repository-open latency above rather than a per-page one.

**What is on screen stays there while the history is read again.** The new reading is kept beside the
old one, and takes its place once it has the row that somebody is at. A page that was asked for by a
reading that was given up is left out.

**What a frame costs** is measured by an example, which scrolls 100,000 commits from
end to end in both forms:

```sh
cargo run --release -p hidegit-ui --features fixtures --example scroll
```

*Work* is what describing a frame takes. *Between frames* is what somebody sees. The window has to have the focus,
or GPUI draws at most 30 frames a second. The example says when it had not.

Strategies:

1. **Never lay out the whole history.** Layout runs over a window around the viewport. Lane state
   is carried forward, so scrolling extends an existing layout rather than recomputing one.
2. **Load commits in pages.** `gix` walks are streamed; scrolling toward older history requests the
   next page rather than blocking on a full traversal.
3. **Checkpoint lane state.** Snapshot the `lanes` vector every `CHECKPOINT_INTERVAL` rows — 128 —
   so a jump to an arbitrary scroll position resumes from a nearby checkpoint instead of replaying
   from `HEAD`. A jump therefore replays fewer than 128 rows whatever its distance, which is
   asserted at the shipped value rather than at a convenient small one: it is the property the 52 µs
   above depends on.

   The constant lives in `hidegit-core`, beside `Checkpoints`. It used to live in `hidegit-ui`,
   where the benchmarks in this crate could not reach it, so they kept a second copy of the number
   with a comment saying the two had to match.

   **Rebuilt when paging stops, not per page.** Lane routing depends on which commits are loaded —
   `layout_row` filters parents through that set — so each page invalidates the checkpoints the page
   before it produced. Rebuilding after every one meant fifty builds and fifty copies of the whole
   accumulated history to open a 100,000-commit repository, forty-nine of them discarded by the next
   append: 2,000 + 4,000 + … + 98,000 commit clones on the UI thread, against a recorded 47.6 ms for
   a single full build. Nothing is missing in the meantime — checkpoints are a hint, and a window
   laid out without them costs the 23.9 ms in the table above.
4. **Layout off the UI thread.** Like all `gix` work — `Task::perform`, results back as a `Message`.
5. **The layout is not kept.** It is worked out for every frame. From a checkpoint that takes
   microseconds, which is less than knowing when a kept one is stale would be worth.

**Benchmarks run in CI, and what they gate is a ratio rather than a time.** `--quick` on every pull
request, the full suite on `main` and once a week, with the results kept as an artifact.

Timings are deliberately **not** gated. A shared runner is two to three times slower on a bad minute
than on a good one, so failing a pull request because a benchmark took 40% longer would mean failing
pull requests at random — and a gate that trips on noise is one people learn to re-run until it
passes. Every number in the table above is measured on a known machine and stays that way.

What survives a slow runner is the *gap between two benchmarks in the same run*, because the machine
divides out. `cargo run -p xtask -- bench-check` reads the medians of `visible_window_at_row_50000`
and `visible_window_at_row_50000_without_checkpoints` and fails if checkpoints are less than **50×**
faster. Measured at 395× when that gate was written, so it fails when checkpoints stop working rather
than when a runner has an afternoon.

## Testing

Fixture repositories are **built programmatically**, never committed as binary blobs, so a test
reads as a description of the history it exercises:

```rust
let repo = fixture()
    .commit("A")
    .branch("feature")
    .commit("B")
    .checkout("main")
    .commit("C")
    .merge("feature")
    .build();

let layout = layout_graph(&repo.commits());
assert_eq!(layout.rows[0].lane, 0);
assert_eq!(layout.width, 2);
```

Coverage required:

| Case | Why |
|---|---|
| Linear history | The baseline |
| Simple branch and merge | The common case |
| Octopus merge (3+ parents) | Rare, and the usual source of lane-allocation bugs |
| Multiple roots | Real, from grafted or imported repositories |
| Orphan branches | No common ancestor at all |
| Criss-cross merges | Two branches merging each other |
| Windowed layout | A window's layout must match the corresponding slice of a full layout |
| Checkpoint resume | Resuming from a checkpoint must equal replaying from the start |
| Determinism | Same input, same output, across runs |

The last three are the ones that catch real bugs. Windowing and checkpointing are optimisations,
and an optimisation that changes the output is a defect.

## Known hard cases

Stated so they are designed for rather than discovered:

- **Octopus merges.** More than two parents is legal and shows up in real repositories. The
  allocation step handles arbitrary parent counts, but the rendering gets crowded and needs a
  visual decision, not just a correct one.
- **Very wide history.** A repository with dozens of concurrent branches exceeds any sensible
  column budget. Beyond a threshold, lanes past the limit collapse into an overflow indicator
  rather than shrinking every column into illegibility.
- **Reordering on refresh.** New commits arriving at `HEAD` shift the layout. Scroll position must
  be anchored to a **commit id**, not a row index, or a background fetch silently moves the user's
  place.
- **Grafted and shallow clones.** Parents that do not exist locally are `Boundary` nodes, drawn as
  a fade. Never draw an edge to a commit that is not there.
- **Date-ordered versus topological.** Commit dates lie — clock skew and rebases both produce
  out-of-order timestamps. Layout consumes topological order and uses date only as a tiebreak;
  sorting by date alone produces a graph with edges pointing upward.

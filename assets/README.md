# Assets

`icon.svg` is the source. Everything in `generated/` is derived from it by:

```sh
cargo run -p xtask -- icons
```

Generated files **are committed**. `crates/hidegit/build.rs` reads `generated/hidegit.ico` at build
time, so a fresh checkout has to contain it — a contributor should not need to run a task before the
project compiles.

## What gets generated, and why each format exists

| File | Used by |
|---|---|
| `window-icon-256.png` | `include_bytes!` in `crates/hidegit/src/main.rs`, decoded at startup and handed to the window |
| `hidegit.ico` | linked into `hidegit.exe` as a resource, via `packaging/windows/hidegit.rc.in` |
| `hidegit.icns` | `hideGit.app/Contents/Resources/`, assembled by `cargo run -p xtask -- bundle-macos` |
| `hicolor/<N>x<N>/apps/com.youhide.hidegit.png` | installed under `share/icons/hicolor/` by `packaging/linux/install.sh` |
| `icon-512.png` | the icon at the top of the root `README.md` |

Four formats rather than one because no single mechanism covers the platforms:

- **macOS ignores window icons entirely.** winit's backend discards them, so the Dock icon can only
  come from the `.app` bundle's `.icns`.
- **Windows draws the executable's icon** in Explorer, the taskbar and Alt-Tab from a linked
  resource, independently of anything the running window sets.
- **Wayland also ignores window icons**, and matches the window's `app_id` against an installed
  `.desktop` file instead. X11 is the one place the runtime window icon is what you see.

## Fonts

`fonts/` holds DejaVu Sans and DejaVu Sans Mono 2.37, regular and bold, cut down to Latin with its
accents, punctuation, arrows and the lines tables are drawn with. Only the Linux binary carries them,
165 KB in all, and hideGit uses them only where the system has nothing in their place. They are
made from the release it names by:

```sh
pip install fonttools
./scripts/subset-fonts.sh
```

They are under the licence of Bitstream Vera, in
[`LICENSE-DejaVu.txt`](./fonts/LICENSE-DejaVu.txt): free to change and to pass on, inside other software
too, as long as the notice goes with every copy. It does, in the files' own name tables.

## The drawing

A commit graph: two commits on a line, and a branch leaving it for the commit `HEAD` is on, in green.
The tile, its gradient and the green are the ones
[hideTerm](https://github.com/youhide/hideTerm) and [hideCore](https://github.com/youhide/hideCore)
use, so the three read as a family. The orange-to-pink line is what tells hideGit apart in a Dock.

## Framing

The SVG is a 1024px canvas with an 824px tile in it, and two framings come out of that:

- **Full-bleed**, cropped to the tile and its shadow, for the `.ico`, the hicolor set, the window
  icon and the README, matching the convention on those platforms.
- **Inset**, the whole canvas, for the `.icns`. That is Apple's own margin, so the Dock icon reads at
  the same optical size as everything beside it.

Every size is drawn from the vector rather than scaled down from a large bitmap, which keeps 16px
legible.

## Regenerating

The generator is pure Rust (`resvg`, `ico`, `icns`), so regenerating needs no ImageMagick and no C
toolchain, on any platform. The `.icns` round-trips through Apple's own `iconutil` if you want to
check it:

```sh
iconutil -c iconset -o /tmp/check.iconset assets/generated/hidegit.icns
```

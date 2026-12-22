//! Development tasks. Not shipped, and not a dependency of the application.
//!
//! ```sh
//! cargo run -p xtask -- icons         # regenerate assets/generated/ from assets/icon.svg
//! cargo run -p xtask -- bundle-macos  # wrap target/release/hidegit into hideGit.app
//! cargo run -p xtask -- licences x86_64-unknown-linux-gnu  # what a package has to carry
//! ```
//!
//! The generated files are committed, because `crates/hidegit/build.rs` needs
//! the `.ico` at build time and contributors should not have to run a task to
//! get a compiling checkout.

mod bench;
mod licences;

use std::{
    error::Error,
    fs::{self, File},
    io::BufWriter,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use icns::{IconFamily, IconType, PixelFormat};
use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg::{Options, Tree},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "\
usage: cargo run -p xtask -- <task>

tasks:
  icons          regenerate assets/generated/ from assets/icon.svg
  bundle-macos   assemble target/release/bundle/hideGit.app
  licences       write target/release/LICENSES.txt for the targets named after it
  bench-check    read target/criterion and fail if checkpoints stopped paying";

/// Sizes packed into the Windows `.ico`.
const ICO_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];

/// Sizes installed into the Linux hicolor icon theme.
const HICOLOR_SIZES: [u32; 8] = [16, 24, 32, 48, 64, 128, 256, 512];

/// The macOS icon grid — exactly the set `iconutil` produces from an
/// `.iconset` directory. The duplicated pixel sizes are intentional: a 32px
/// image is both "16pt at 2x" and "32pt at 1x", and macOS picks between them.
const ICNS_TYPES: [IconType; 10] = [
    IconType::RGBA32_16x16,
    IconType::RGBA32_16x16_2x,
    IconType::RGBA32_32x32,
    IconType::RGBA32_32x32_2x,
    IconType::RGBA32_128x128,
    IconType::RGBA32_128x128_2x,
    IconType::RGBA32_256x256,
    IconType::RGBA32_256x256_2x,
    IconType::RGBA32_512x512,
    IconType::RGBA32_512x512_2x,
];

/// The whole canvas: an 824px tile inside 1024px, which is Apple's own inset
/// and what makes everything in the Dock read at the same optical size.
const INSET: Frame = Frame {
    origin: 0.0,
    side: 1024.0,
};

/// The tile edge to edge, with just enough room left for its shadow. The
/// convention everywhere that is not macOS.
const FULL_BLEED: Frame = Frame {
    origin: 92.0,
    side: 840.0,
};

/// The square of the drawing an icon shows, in the SVG's own units.
#[derive(Clone, Copy)]
struct Frame {
    origin: f32,
    side: f32,
}

/// The icon embedded in the binary and handed to the window system.
///
/// 256px is the largest size Windows asks a window for; anything larger is
/// bytes in the binary nobody reads.
const WINDOW_ICON_SIZE: u32 = 256;

/// The size the README renders from.
const README_ICON_SIZE: u32 = 512;

fn main() -> ExitCode {
    let root = repo_root();
    let task = std::env::args().nth(1);

    let result = match task.as_deref() {
        Some("icons") => icons(&root),
        Some("bundle-macos") => bundle_macos(&root),
        Some("licences") => write_licences(&root),
        // Its failure is a sentence, not an `io::Error`: what went wrong is a
        // number, and the message is the whole report.
        Some("bench-check") => bench::check(&root).map_err(Into::into),
        other => {
            if let Some(name) = other {
                eprintln!("xtask: unknown task `{name}`\n");
            }
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(error) = result {
        eprintln!("xtask: {error}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}

/// What `cargo run` says of this package now. Worktrees that share a target folder can
/// be given each other's `xtask`, which knows only where, and of which version, it was
/// compiled.
fn told(name: &str, compiled: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| compiled.to_owned())
}

/// The workspace root. `xtask/` sits directly inside it.
fn repo_root() -> PathBuf {
    Path::new(&told("CARGO_MANIFEST_DIR", env!("CARGO_MANIFEST_DIR")))
        .parent()
        .expect("xtask/ always has a parent directory")
        .to_path_buf()
}

fn icons(root: &Path) -> Result<()> {
    let source = root.join("assets/icon.svg");
    let generated = root.join("assets/generated");

    let drawing = Tree::from_data(&fs::read(&source)?, &Options::default())?;
    println!("source {}\n", source.display());

    write_png(
        &render(&drawing, FULL_BLEED, WINDOW_ICON_SIZE)?,
        &generated.join("window-icon-256.png"),
    )?;
    write_png(
        &render(&drawing, FULL_BLEED, README_ICON_SIZE)?,
        &generated.join("icon-512.png"),
    )?;

    for size in HICOLOR_SIZES {
        write_png(
            &render(&drawing, FULL_BLEED, size)?,
            &generated.join(format!(
                "hicolor/{size}x{size}/apps/com.youhide.hidegit.png"
            )),
        )?;
    }

    write_ico(&drawing, &generated.join("hidegit.ico"))?;
    write_icns(&drawing, &generated.join("hidegit.icns"))?;

    Ok(())
}

/// Draws one icon at its own size, from the vector each time: a 16px icon
/// scaled down from a large bitmap is softer than one drawn at 16px.
fn render(drawing: &Tree, frame: Frame, size: u32) -> Result<Pixmap> {
    let mut pixels = Pixmap::new(size, size).ok_or("an icon needs at least one pixel")?;
    let scale = size as f32 / frame.side;
    let placed = Transform::from_translate(-frame.origin, -frame.origin).post_scale(scale, scale);
    resvg::render(drawing, placed, &mut pixels.as_mut());
    Ok(pixels)
}

/// Straight alpha, which is what icon formats store; the renderer's is
/// premultiplied.
fn straight(pixels: Pixmap) -> Vec<u8> {
    pixels
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect()
}

fn write_png(image: &Pixmap, path: &Path) -> Result<()> {
    create_parent(path)?;
    image.save_png(path)?;
    report(path, Some((image.width(), image.height())), None);
    Ok(())
}

fn write_ico(drawing: &Tree, path: &Path) -> Result<()> {
    create_parent(path)?;

    let mut dir = ico::IconDir::new(ico::ResourceType::Icon);
    for size in ICO_SIZES {
        let image = ico::IconImage::from_rgba_data(
            size,
            size,
            straight(render(drawing, FULL_BLEED, size)?),
        );
        dir.add_entry(ico::IconDirEntry::encode(&image)?);
    }
    dir.write(BufWriter::new(File::create(path)?))?;

    report(
        path,
        None,
        Some(format!("{} entries {ICO_SIZES:?}", dir.entries().len())),
    );
    Ok(())
}

fn write_icns(drawing: &Tree, path: &Path) -> Result<()> {
    create_parent(path)?;

    let mut family = IconFamily::new();
    for icon_type in ICNS_TYPES {
        let size = icon_type.pixel_width();
        let pixels = straight(render(drawing, INSET, size)?);
        let image = icns::Image::from_data(PixelFormat::RGBA, size, size, pixels)?;
        family.add_icon_with_type(&image, icon_type)?;
    }
    family.write(BufWriter::new(File::create(path)?))?;

    report(
        path,
        None,
        Some(format!(
            "{} icons, 16–1024px, inset to the safe area",
            ICNS_TYPES.len()
        )),
    );
    Ok(())
}

fn create_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn report(path: &Path, dimensions: Option<(u32, u32)>, note: Option<String>) {
    let bytes = fs::metadata(path)
        .map(|meta| meta.len())
        .unwrap_or_default();
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();

    match (dimensions, note) {
        (Some((width, height)), _) => println!("  {name:<32} {width}×{height}  ({bytes} bytes)"),
        (None, Some(note)) => println!("  {name:<32} {note}  ({bytes} bytes)"),
        (None, None) => println!("  {name:<32} ({bytes} bytes)"),
    }
}

fn write_licences(root: &Path) -> Result<()> {
    let targets: Vec<String> = std::env::args().skip(2).collect();
    let targets: Vec<&str> = targets.iter().map(String::as_str).collect();
    let folder = root.join("target/release");
    fs::create_dir_all(&folder)?;
    let file = folder.join("LICENSES.txt");
    fs::write(&file, licences::all(root, &targets)?)?;
    println!("{}", file.display());
    Ok(())
}

/// Assembles an ad-hoc signed `.app` around an already-built release binary.
///
/// Un-notarised on purpose — that needs a paid certificate, and the release
/// archives ship without one. Gatekeeper asks the person who downloads it to
/// allow the app once; see [`sign_adhoc`] for why the signature is not
/// optional even so.
fn bundle_macos(root: &Path) -> Result<()> {
    let binary = root.join("target/release/hidegit");
    if !binary.is_file() {
        return Err(format!(
            "{} does not exist — run `cargo build --release` first",
            binary.display()
        )
        .into());
    }

    let app = root.join("target/release/bundle/hideGit.app");
    if app.exists() {
        fs::remove_dir_all(&app)?;
    }

    let contents = app.join("Contents");
    fs::create_dir_all(contents.join("MacOS"))?;
    fs::create_dir_all(contents.join("Resources"))?;

    let template = root.join("packaging/macos/Info.plist");
    let plist = fs::read_to_string(&template)?.replace(
        "$VERSION",
        &told("CARGO_PKG_VERSION", env!("CARGO_PKG_VERSION")),
    );
    fs::write(contents.join("Info.plist"), plist)?;

    // fs::copy carries the executable bit across on Unix.
    fs::copy(&binary, contents.join("MacOS/hidegit"))?;
    fs::copy(
        root.join("assets/generated/hidegit.icns"),
        contents.join("Resources/hidegit.icns"),
    )?;
    fs::write(
        contents.join("Resources/LICENSES.txt"),
        licences::all(root, &["aarch64-apple-darwin", "x86_64-apple-darwin"])?,
    )?;

    sign_adhoc(&app)?;

    println!("{}", app.display());
    println!(
        "\nAd-hoc signed, not notarised. macOS caches icons aggressively — if the\n\
         Dock shows a stale one, `touch` the bundle or move it."
    );
    Ok(())
}

/// Signs a bundle with an ad-hoc signature — no certificate, no identity, no
/// Apple Developer account.
///
/// This is not the notarisation step and it does not quiet Gatekeeper. It is
/// here because arm64 macOS refuses to execute a Mach-O carrying no signature
/// at all, and two things in this pipeline produce one: `lipo`, which strips
/// the signature the linker applied when it fuses two architectures, and
/// cross-compiling to `x86_64-apple-darwin`. Signing the assembled bundle also
/// seals `Info.plist` and the icon, which copying the binary alone does not.
fn sign_adhoc(app: &Path) -> Result<()> {
    let status = Command::new("codesign")
        .args(["--force", "--sign", "-", "--timestamp=none"])
        .arg(app)
        .status()?;

    if !status.success() {
        return Err(format!("codesign failed on {}", app.display()).into());
    }
    Ok(())
}

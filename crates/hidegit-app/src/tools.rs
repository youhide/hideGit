//! Opening the repository, or one of its files, in another program.
//!
//! hideGit names the editors and terminals it knows and offers the ones that are
//! installed. Nothing here goes through a shell: a path out of a repository is
//! always one whole argument, and always an absolute path, so it cannot be read
//! as an option either.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::message::{Message, UiError};
use crate::task::Task;

/// What to open something with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Editor,
    Terminal,
    /// The Finder, Explorer, or whatever shows folders here.
    Files,
    /// Whatever the system opens this kind of file with.
    System,
}

/// What showing something in the file manager is called on this platform.
pub const FILES_KEY: &str = if cfg!(target_os = "macos") {
    "command.show-files.macos"
} else if cfg!(windows) {
    "command.show-files.windows"
} else {
    "command.show-files.other"
};

/// How a terminal is told which folder to start in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    /// It is given the folder, as a document.
    Document,
    /// These arguments, then the folder.
    Args(&'static [&'static str]),
    /// It is started in the folder with these arguments.
    There(&'static [&'static str]),
    /// It is started in the folder with these arguments, then the user's shell.
    Shell(&'static [&'static str]),
    /// It is started in the folder.
    Here,
}

/// A program hideGit knows how to open things with.
#[derive(Debug)]
struct Known {
    /// What `config.toml` calls it.
    id: &'static str,
    name: &'static str,
    /// The name of its application on macOS.
    bundle: Option<&'static str>,
    /// What it is called on `PATH`, elsewhere.
    commands: &'static [&'static str],
    start: Start,
}

const fn editor(
    id: &'static str,
    name: &'static str,
    bundle: Option<&'static str>,
    commands: &'static [&'static str],
) -> Known {
    Known {
        id,
        name,
        bundle,
        commands,
        start: Start::Document,
    }
}

const EDITORS: &[Known] = &[
    editor(
        "vscode",
        "Visual Studio Code",
        Some("Visual Studio Code"),
        &["code"],
    ),
    editor("cursor", "Cursor", Some("Cursor"), &["cursor"]),
    editor("zed", "Zed", Some("Zed"), &["zed", "zeditor"]),
    editor(
        "sublime",
        "Sublime Text",
        Some("Sublime Text"),
        &["subl", "sublime_text"],
    ),
    editor("vscodium", "VSCodium", Some("VSCodium"), &["codium"]),
    editor(
        "intellij",
        "IntelliJ IDEA",
        Some("IntelliJ IDEA"),
        &["idea", "idea64"],
    ),
    editor(
        "rustrover",
        "RustRover",
        Some("RustRover"),
        &["rustrover", "rustrover64"],
    ),
    editor("nova", "Nova", Some("Nova"), &[]),
    editor("xcode", "Xcode", Some("Xcode"), &[]),
];

const TERMINALS: &[Known] = &[
    Known {
        id: HIDETERM,
        name: "hideTerm",
        bundle: Some("hideTerm"),
        commands: &["hideterm"],
        start: Start::Shell(&["-e"]),
    },
    Known {
        id: "ghostty",
        name: "Ghostty",
        bundle: Some("Ghostty"),
        commands: &["ghostty"],
        start: Start::Here,
    },
    Known {
        id: "iterm",
        name: "iTerm",
        bundle: Some("iTerm"),
        commands: &[],
        start: Start::Document,
    },
    Known {
        id: "warp",
        name: "Warp",
        bundle: Some("Warp"),
        commands: &[],
        start: Start::Document,
    },
    Known {
        id: "wezterm",
        name: "WezTerm",
        bundle: Some("WezTerm"),
        commands: &["wezterm-gui", "wezterm"],
        start: Start::Args(&["start", "--cwd"]),
    },
    Known {
        id: "alacritty",
        name: "Alacritty",
        bundle: Some("Alacritty"),
        commands: &["alacritty"],
        start: Start::Args(&["--working-directory"]),
    },
    Known {
        id: "kitty",
        name: "kitty",
        bundle: Some("kitty"),
        commands: &["kitty"],
        start: Start::Args(&["--directory"]),
    },
    Known {
        id: "terminal",
        name: "Terminal",
        bundle: Some("Terminal"),
        commands: &[],
        start: Start::Document,
    },
    Known {
        id: "windows-terminal",
        name: "Windows Terminal",
        bundle: None,
        commands: &["wt"],
        // The folder is where it starts, and no argument.
        start: Start::There(&["-d", "."]),
    },
    Known {
        id: "gnome-terminal",
        name: "GNOME Terminal",
        bundle: None,
        commands: &["gnome-terminal"],
        start: Start::Here,
    },
    Known {
        id: "konsole",
        name: "Konsole",
        bundle: None,
        commands: &["konsole"],
        start: Start::Args(&["--workdir"]),
    },
    Known {
        id: "xterm",
        name: "xterm",
        bundle: None,
        commands: &["xterm"],
        start: Start::Here,
    },
];

const HIDETERM: &str = "hideterm";
/// The last hideTerm that does not know `-e`, and would open without the folder.
const HIDETERM_TOO_OLD: (u32, u32, u32) = (0, 1, 17);

/// A program that is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    /// What `config.toml` calls it.
    pub id: String,
    pub name: String,
    /// The application on macOS, the executable elsewhere.
    program: PathBuf,
    start: Start,
}

/// What is installed here, in the order it is offered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Installed {
    pub editors: Vec<Tool>,
    pub terminals: Vec<Tool>,
}

impl Installed {
    /// A machine with one of each, for tests and pictures.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn stand_in() -> Self {
        let tool = |known: &Known| Tool {
            id: known.id.to_owned(),
            name: known.name.to_owned(),
            program: PathBuf::from("/opt").join(known.id),
            start: known.start,
        };
        Self {
            editors: EDITORS[..3].iter().map(tool).collect(),
            terminals: TERMINALS[..2].iter().map(tool).collect(),
        }
    }

    pub fn of(&self, kind: Kind) -> &[Tool] {
        match kind {
            Kind::Editor => &self.editors,
            Kind::Terminal => &self.terminals,
            Kind::Files | Kind::System => &[],
        }
    }
}

/// Which programs to use, by the names in `config.toml`. Empty for the first
/// one that is installed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chosen {
    pub editor: String,
    pub terminal: String,
}

impl Chosen {
    pub fn of(&self, kind: Kind) -> &str {
        match kind {
            Kind::Editor => &self.editor,
            Kind::Terminal => &self.terminal,
            Kind::Files | Kind::System => "",
        }
    }

    pub fn set(&mut self, kind: Kind, id: String) {
        match kind {
            Kind::Editor => self.editor = id,
            Kind::Terminal => self.terminal = id,
            Kind::Files | Kind::System => {}
        }
    }
}

/// The program that `kind` opens with: the one chosen, or the first installed.
///
/// A name hideGit does not know is taken as a program to run, which is how one
/// that is missing from the list above is still usable.
pub fn resolve(kind: Kind, chosen: &Chosen, installed: &Installed) -> Option<Tool> {
    let name = chosen.of(kind);
    let found = installed.of(kind);
    if name.is_empty() {
        return found.first().cloned();
    }
    if let Some(tool) = found.iter().find(|tool| tool.id == name) {
        return Some(tool.clone());
    }
    let known = match kind {
        Kind::Editor => EDITORS,
        Kind::Terminal => TERMINALS,
        Kind::Files | Kind::System => return None,
    };
    if known.iter().any(|known| known.id == name) {
        // Chosen, and since uninstalled.
        return found.first().cloned();
    }
    let shown = Path::new(name).file_stem().unwrap_or(OsStr::new(name));
    Some(Tool {
        id: name.to_owned(),
        name: shown.to_string_lossy().into_owned(),
        program: PathBuf::from(name),
        start: match kind {
            Kind::Editor => Start::Document,
            _ => Start::Here,
        },
    })
}

/// Looks for the programs hideGit knows.
pub fn look() -> Task<Message> {
    let work = async { tokio::task::spawn_blocking(installed).await };
    Task::perform(work, |found| Message::ToolsFound(found.unwrap_or_default()))
}

fn installed() -> Installed {
    let all = |known: &[Known]| known.iter().filter_map(find).collect();
    Installed {
        editors: all(EDITORS),
        terminals: all(TERMINALS),
    }
}

fn find(known: &Known) -> Option<Tool> {
    let program = if cfg!(target_os = "macos") {
        application(known.bundle?)?
    } else {
        known.commands.iter().find_map(|name| on_path(name))?
    };
    if known.id == HIDETERM && cfg!(target_os = "macos") && !takes_a_command(&program) {
        return None;
    }
    Some(Tool {
        id: known.id.to_owned(),
        name: known.name.to_owned(),
        program,
        start: known.start,
    })
}

fn application(name: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications"));
    [
        "/Applications",
        "/System/Applications",
        "/System/Applications/Utilities",
    ]
    .into_iter()
    .map(PathBuf::from)
    .chain(home)
    .map(|folder| folder.join(format!("{name}.app")))
    .find(|bundle| bundle.is_dir())
}

fn on_path(name: &str) -> Option<PathBuf> {
    let endings: &[&str] = if cfg!(windows) {
        &["exe", "cmd"]
    } else {
        &[""]
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|folder| {
            endings
                .iter()
                .map(move |ending| folder.join(name).with_extension(ending))
        })
        .find(|program| program.is_file())
}

/// Whether this hideTerm runs what follows `-e`.
fn takes_a_command(bundle: &Path) -> bool {
    std::fs::read_to_string(bundle.join("Contents/Info.plist"))
        .ok()
        .and_then(|plist| version(&plist))
        .is_some_and(|version| version > HIDETERM_TOO_OLD)
}

fn version(plist: &str) -> Option<(u32, u32, u32)> {
    let (_, rest) = plist.split_once("<key>CFBundleShortVersionString</key>")?;
    let (_, rest) = rest.split_once("<string>")?;
    let (version, _) = rest.split_once("</string>")?;
    let mut parts = version.trim().split('.').map(|part| part.parse().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

/// Opens `path` with `tool`. Failure is a toast: a button that did nothing
/// would leave nobody the wiser.
pub fn open(
    kind: Kind,
    tool: Option<Tool>,
    folder: PathBuf,
    file: Option<PathBuf>,
) -> Task<Message> {
    let work = move || {
        let command = match (kind, &tool) {
            (Kind::Files, _) => return show(&folder, file.as_deref()),
            (Kind::System, _) => return with_its_program(file.as_deref().unwrap_or(&folder)),
            (_, None) => return Err("no program was found to open it with".to_owned()),
            (Kind::Terminal, Some(tool)) => terminal(tool, &folder),
            (Kind::Editor, Some(tool)) => document(tool, file.as_deref().unwrap_or(&folder)),
        };
        run(command)
    };
    let work = async { tokio::task::spawn_blocking(work).await };
    Task::perform(work, |done| match done {
        Ok(Ok(())) => Message::ToastDismissed(u64::MAX),
        Ok(Err(why)) => failed(why),
        Err(why) => failed(why.to_string()),
    })
}

fn failed(why: String) -> Message {
    Message::OpenUrlFailed(Box::new(UiError::new(
        "the other program did not open",
        why,
    )))
}

/// Leaves out what is about hideGit and not about the program it starts.
fn detach(command: &mut Command) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // What an AppImage tells the program in it. Another one that updates itself would
    // take hideGit's file for its own, and zsh calls every program by `ARGV0`.
    for name in APPIMAGE {
        command.env_remove(name);
    }
    // hideGit may have turned Vulkan off for itself, as `hidegit_ui::drawing` says.
    // That is no choice to make for an editor.
    if std::env::var_os("HIDEGIT_SOFTWARE_DRIVER").is_some_and(|driver| driver == "opengl") {
        for name in [
            "HIDEGIT_SOFTWARE_DRIVER",
            "VK_DRIVER_FILES",
            "VK_ICD_FILENAMES",
        ] {
            command.env_remove(name);
        }
    }
}

const APPIMAGE: [&str; 4] = ["APPIMAGE", "APPDIR", "ARGV0", "OWD"];

/// Runs a command that hands over to another program.
fn run(mut command: Command) -> Result<(), String> {
    detach(&mut command);
    let named = command.get_program().to_string_lossy().into_owned();
    let mut child = command.spawn().map_err(|why| format!("{named}: {why}"))?;
    if named == OPEN {
        // Returns at once, and knows whether the application could be started.
        return match child.wait() {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("{named}: {status}")),
            Err(why) => Err(format!("{named}: {why}")),
        };
    }
    // The program itself, which may stay open for days. Waited for so that it
    // does not linger as a zombie once it closes.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// By its full path, so that nothing on `PATH` can stand in for it.
const OPEN: &str = "/usr/bin/open";

fn is_bundle(program: &Path) -> bool {
    cfg!(target_os = "macos") && program.extension() == Some(OsStr::new("app"))
}

fn document(tool: &Tool, path: &Path) -> Command {
    if is_bundle(&tool.program) {
        let mut command = Command::new(OPEN);
        command.arg("-a").arg(&tool.program).arg(path);
        return command;
    }
    let mut command = Command::new(&tool.program);
    command.arg(path);
    // On Windows the command of an editor can be a script, which starts it and ends.
    hidegit_core::process::without_a_terminal(&mut command);
    command
}

fn terminal(tool: &Tool, folder: &Path) -> Command {
    let bundle = is_bundle(&tool.program);
    match tool.start {
        Start::Document => document(tool, folder),
        // Taking a folder as a document is what applications on macOS do.
        Start::Here if bundle => document(tool, folder),
        Start::Here => {
            let mut command = Command::new(&tool.program);
            command.current_dir(folder);
            command
        }
        Start::There(args) => {
            let mut command = Command::new(&tool.program);
            command.current_dir(folder).args(args);
            command
        }
        Start::Args(args) => {
            let mut command = if bundle {
                let mut command = Command::new(OPEN);
                command.arg("-n").arg("-a").arg(&tool.program).arg("--args");
                command
            } else {
                Command::new(&tool.program)
            };
            command.args(args).arg(folder);
            command
        }
        Start::Shell(args) => {
            // The executable itself: `open` would not pass the folder on.
            let program = if bundle {
                tool.program.join("Contents/MacOS").join(&tool.id)
            } else {
                tool.program.clone()
            };
            let mut command = Command::new(program);
            command.current_dir(folder).args(args);
            match std::env::var_os("SHELL").filter(|shell| !shell.is_empty()) {
                Some(shell) => command.arg(shell).arg("-l"),
                None if cfg!(windows) => command.arg("powershell.exe"),
                None => command.arg("/bin/sh").arg("-l"),
            };
            command
        }
    }
}

/// Shows a file in its folder, or the folder.
fn show(folder: &Path, file: Option<&Path>) -> Result<(), String> {
    // A file that was deleted is not there to be pointed at.
    let file = file.filter(|file| file.exists());
    match file {
        #[cfg(target_os = "macos")]
        Some(file) => {
            let mut command = Command::new(OPEN);
            command.arg("-R").arg(file);
            run(command)
        }
        #[cfg(windows)]
        Some(file) => {
            use std::os::windows::process::CommandExt;
            // Explorer reads its command line itself and wants the quotes after
            // the comma. A path on Windows cannot hold a quote.
            let mut command = Command::new("explorer.exe");
            command.raw_arg(format!("/select,\"{}\"", file.display()));
            run(command)
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        Some(file) => by_default(file.parent().unwrap_or(folder)),
        #[cfg(target_os = "macos")]
        None if can_be_a_program(folder) => show(folder, Some(folder)),
        None => by_default(folder),
    }
}

/// A folder is opened and never started. One of such a name is pointed at.
#[cfg(any(target_os = "macos", test))]
fn can_be_a_program(folder: &Path) -> bool {
    folder.extension().is_some()
}

/// Endings of files that run something when they are opened, or that send whoever opens
/// them somewhere else.
#[rustfmt::skip]
const RUNS: &[&str] = &[
    // Everywhere.
    "jar", "jnlp", "py", "pyc", "pyw", "pyz", "sh", "bash", "zsh", "fish", "csh", "ksh", "url",
    "pyzw", "rb", "rbw", "pl",
    // macOS.
    "app", "action", "command", "dmg", "fileloc", "inetloc", "mobileconfig", "mpkg", "pkg", "prefpane",
    "saver", "scptd", "terminal", "tool", "webloc", "workflow", "afploc", "ftploc", "vncloc", "xip",
    // Windows.
    "appinstaller", "application", "appref-ms", "appx", "bat", "chm", "cmd", "com", "cpl", "exe", "gadget",
    "hta", "inf", "jse", "lnk", "msc", "msi", "msix", "msp", "mst", "pif", "ps1", "psd1", "psm1", "reg",
    "scf", "scr", "settingcontent-ms", "vb", "vbe", "vbs", "ws", "wsf", "wsh", "xll", "msixbundle", "appxbundle",
    "diagcab", "vsto", "rdp", "library-ms", "search-ms", "searchconnector-ms", "theme", "themepack", "website",
    "sct", "wsc", "ps1xml", "ahk", "au3",
    // Linux.
    "appimage", "deb", "desktop", "flatpak", "flatpakref", "flatpakrepo", "rpm", "run", "snap",
];

/// Whether opening a file of this name could run it. A repository may come from anybody,
/// so its files are read with their programs and never started.
pub fn runs(file: &Path) -> bool {
    // Windows leaves these out at the end of a name.
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let name = name.trim_end_matches(['.', ' ']).to_lowercase();
    let Some((_, ending)) = name.rsplit_once('.') else {
        return false;
    };
    // There it is a script of the system, and elsewhere text.
    RUNS.contains(&ending) || (cfg!(windows) && ending == "js")
}

/// Opens a file with the program that the system has for it.
fn with_its_program(file: &Path) -> Result<(), String> {
    let refused = |why: &str| Err(format!("{}: {why}", file.display()));
    // Where a link leads is what would be opened.
    let real = match file.canonicalize() {
        Ok(real) => real,
        Err(why) => return refused(&why.to_string()),
    };
    if runs(file) || runs(&real) || is_executable(&real) {
        return refused("opening it could run it");
    }
    by_default(file)
}

/// Whether this is a program by what the system knows of it. Text can be marked as one
/// too, on a disk from Windows all of it is, and an ending says that it is not.
#[cfg(unix)]
fn is_executable(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    let marked =
        |about: std::fs::Metadata| about.is_file() && about.permissions().mode() & 0o111 != 0;
    file.extension().is_none() && file.metadata().is_ok_and(marked)
}

#[cfg(not(unix))]
fn is_executable(_: &Path) -> bool {
    false
}

/// Opens a file or a folder with what the system has for it.
fn by_default(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    return with_the_system(path.as_os_str(), |command| {
        use std::os::unix::process::CommandExt as _;
        let mut child = command.process_group(0).spawn()?;
        std::thread::spawn(move || child.wait());
        Ok(())
    });
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new(OPEN);
        command.arg(path);
        run(command)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // As above. `start` would have `cmd` read the name.
        let mut command = Command::new("explorer.exe");
        command.raw_arg(format!("\"{}\"", path.display()));
        run(command)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    ::open::that_detached(path).map_err(|why| why.to_string())
}

/// The file with the licences of what hideGit is built with, where a package puts it.
/// `None` for a program that was copied out of its package.
pub fn licences() -> Option<String> {
    let program = std::env::current_exe().ok()?;
    licences_with(&program)?.into_os_string().into_string().ok()
}

fn licences_with(program: &Path) -> Option<PathBuf> {
    let folder = program.parent()?;
    let mut places = vec![folder.join("LICENSES.txt")];
    if let Some(above) = folder.parent() {
        places.push(above.join("Resources/LICENSES.txt"));
        places.push(above.join("share/doc/hidegit/copyright"));
    }
    places.into_iter().find(|file| file.is_file())
}

/// Opens an address in the browser. Blocks until the browser has it.
pub(crate) fn open_address(url: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    return with_the_system(url.as_ref(), |command| match command.status()? {
        status if status.success() => Ok(()),
        status => Err(std::io::Error::other(format!("{command:?}: {status}"))),
    });
    #[cfg(not(target_os = "linux"))]
    ::open::that(url).map_err(|why| why.to_string())
}

/// Tries what the system may have to open things with, until one of them is there.
#[cfg(target_os = "linux")]
fn with_the_system(
    what: &OsStr,
    start: impl Fn(&mut Command) -> std::io::Result<()>,
) -> Result<(), String> {
    let mut why = String::new();
    for mut command in ::open::commands(what) {
        detach(&mut command);
        match start(&mut command) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => why = error.to_string(),
            done => return done.map_err(|error| error.to_string()),
        }
    }
    Err(why)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(id: &str, start: Start) -> Tool {
        Tool {
            id: id.to_owned(),
            name: id.to_owned(),
            program: PathBuf::from(format!("/opt/{id}")),
            start,
        }
    }

    fn args(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_licences_are_where_each_package_puts_them() {
        for (program, licences) in [
            ("hidegit.exe", "LICENSES.txt"),
            ("MacOS/hidegit", "Resources/LICENSES.txt"),
            ("bin/hidegit", "share/doc/hidegit/copyright"),
        ] {
            let folder = tempfile::tempdir().unwrap();
            let (program, file) = (folder.path().join(program), folder.path().join(licences));
            assert_eq!(licences_with(&program), None);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "").unwrap();
            assert_eq!(licences_with(&program), Some(file));
        }
    }

    #[test]
    fn a_program_is_not_told_that_it_is_the_appimage_hidegit_is() {
        let mut command = Command::new("editor");
        detach(&mut command);
        for name in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
            let mut told = command.get_envs();
            assert!(told.any(|told| told == (OsStr::new(name), None)), "{name}");
        }
    }

    #[test]
    fn a_path_is_one_argument_whatever_is_in_it() {
        let path = Path::new("/tmp/a b; rm -rf $HOME/`x`");
        let command = document(&tool("editor", Start::Document), path);
        assert_eq!(args(&command), [path.to_str().unwrap()]);
        assert_eq!(command.get_program(), "/opt/editor");
    }

    #[test]
    fn a_terminal_starts_in_the_folder() {
        let folder = Path::new("/tmp/a b");
        let command = terminal(&tool("t", Start::Args(&["--cwd"])), folder);
        assert_eq!(args(&command), ["--cwd", "/tmp/a b"]);

        let command = terminal(&tool("t", Start::Here), folder);
        assert_eq!(command.get_current_dir(), Some(folder));

        let command = terminal(&tool("t", Start::Shell(&["-e"])), folder);
        assert_eq!(command.get_current_dir(), Some(folder));
        assert_eq!(args(&command)[0], "-e");
        assert!(args(&command).len() > 1, "and has a shell to run");
    }

    #[test]
    fn a_file_that_would_run_is_not_opened() {
        for name in [
            "a.command",
            "a/b.EXE",
            "a.txt.bat",
            "x.desktop",
            "a.exe. .",
            "a.msixbundle",
            "a.search-ms",
            "a.vncloc",
            "a.app/",
        ] {
            assert!(runs(Path::new(name)), "{name}");
        }
        for name in [
            "a.txt",
            "photo.png",
            "Makefile",
            ".gitignore",
            ".DS_Store",
            "exe",
            "a.rs",
        ] {
            assert!(!runs(Path::new(name)), "{name}");
        }
        assert_eq!(runs(Path::new("a.js")), cfg!(windows));
        assert!(can_be_a_program(Path::new("/work/tool.app")));
        assert!(!can_be_a_program(Path::new("/work/tool")));

        let folder = tempfile::tempdir().unwrap();
        let refused = |name: &str| with_its_program(&folder.path().join(name)).unwrap_err();
        assert!(!refused("gone.txt").contains("could run"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt as _, symlink};
            let program = folder.path().join("program");
            std::fs::write(&program, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            symlink(&program, folder.path().join("notes.txt")).unwrap();
            for name in ["program", "notes.txt"] {
                assert!(refused(name).contains("could run"), "{name}");
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_application_is_opened_by_the_system() {
        let mut code = tool("code", Start::Document);
        code.program = "/Applications/Visual Studio Code.app".into();
        let command = document(&code, Path::new("/tmp/x"));
        assert_eq!(command.get_program(), OPEN);
        assert_eq!(
            args(&command),
            ["-a", "/Applications/Visual Studio Code.app", "/tmp/x"]
        );

        let mut term = tool(HIDETERM, Start::Shell(&["-e"]));
        term.program = "/Applications/hideTerm.app".into();
        assert_eq!(
            terminal(&term, Path::new("/tmp")).get_program(),
            "/Applications/hideTerm.app/Contents/MacOS/hideterm"
        );
    }

    #[test]
    fn the_choice_falls_back_to_what_is_installed() {
        let installed = Installed {
            editors: vec![
                tool("vscode", Start::Document),
                tool("zed", Start::Document),
            ],
            terminals: vec![],
        };
        let with = |name: &str| {
            let chosen = Chosen {
                editor: name.to_owned(),
                ..Chosen::default()
            };
            resolve(Kind::Editor, &chosen, &installed).map(|tool| tool.id)
        };
        assert_eq!(with("").as_deref(), Some("vscode"));
        assert_eq!(with("zed").as_deref(), Some("zed"));
        assert_eq!(with("sublime").as_deref(), Some("vscode"), "uninstalled");
        assert_eq!(with("/opt/helix").as_deref(), Some("/opt/helix"));
        assert_eq!(
            resolve(Kind::Terminal, &Chosen::default(), &installed),
            None
        );
    }

    #[test]
    fn an_older_hideterm_is_told_apart() {
        let plist = |version: &str| {
            format!(
                "<dict>\n<key>CFBundleShortVersionString</key>\n<string>{version}</string></dict>"
            )
        };
        assert_eq!(version(&plist("0.1.17")), Some((0, 1, 17)));
        assert!(version(&plist("0.2.0")).unwrap() > HIDETERM_TOO_OLD);
        assert_eq!(version(&plist("nightly")), None);
        assert_eq!(version("not a plist"), None);
    }
}

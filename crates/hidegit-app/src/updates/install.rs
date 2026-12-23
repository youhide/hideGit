//! Putting a newer hideGit in the place of this one. See ADR-0015.
//!
//! In two steps. [`prepare`] downloads it, checks it and leaves it ready beside
//! this one, which goes on as it was. [`Prepared::apply`] exchanges the two in one
//! step, on the way out: a hideGit that is running keeps the programs it started
//! with, the Git in reserve among them.
//!
//! Only a copy that is its user's own replaces itself. What a package manager put
//! there is the package manager's.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use hidegit_core::ops::CancelToken;
use hidegit_forge::update::{self, Package};
use tempfile::TempDir;

/// How the names of the folders for a download begin.
const FOLDER: &str = "hidegit-update-";

/// What says in such a folder that a hideGit is using it.
const IN_USE: &str = "in-use";

/// A hideGit that can be replaced by its user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    /// `hideGit.app`, on macOS.
    Bundle(PathBuf),
    /// Where the Windows installer put it.
    Setup(PathBuf),
    /// An AppImage.
    Image(PathBuf),
    /// The program alone, as in the Linux tarball.
    Program(PathBuf),
}

/// The one that is running, when it can be replaced.
///
/// Worked out once: when it has been, the system may name another file.
pub fn this() -> Option<&'static Installed> {
    static THIS: OnceLock<Option<Installed>> = OnceLock::new();
    THIS.get_or_init(|| {
        if cfg!(debug_assertions) {
            return None;
        }
        let program = std::env::current_exe().ok()?.canonicalize().ok()?;
        let of = |name| std::env::var_os(name).map(PathBuf::from);
        let image = image(&program, of("APPIMAGE"), of("APPDIR"));
        Installed::at(&program, image.filter(|_| cfg!(target_os = "linux")))
    })
    .as_ref()
}

/// The AppImage that `program` runs from. `image` and `folder` are what the
/// environment says of one: the file, and where it is mounted.
///
/// An AppImage hands both to all it starts, so in the terminal of another program
/// they are that program's, and it would be the one replaced.
fn image(program: &Path, image: Option<PathBuf>, folder: Option<PathBuf>) -> Option<PathBuf> {
    let folder = folder?.canonicalize().ok()?;
    image.filter(|_| program.starts_with(folder))
}

/// Removes what an update left behind: the old hideGit, or a new one that never
/// took its place. One that waits in another hideGit that is open stays.
pub fn clean() {
    match this() {
        Some(Installed::Setup(_)) => {
            let known = fs::read_dir(std::env::temp_dir()).into_iter().flatten();
            for folder in known.flatten() {
                let is_ours = folder.file_name().to_string_lossy().starts_with(FOLDER);
                if is_ours && !is_held(&folder.path().join(IN_USE)) {
                    let _ = fs::remove_dir_all(folder.path());
                }
            }
        }
        Some(installed) => {
            let waiting = installed.waiting();
            if !is_held(&waiting) {
                remove(&waiting);
            }
        }
        None => {}
    }
}

impl Installed {
    fn at(program: &Path, image: Option<PathBuf>) -> Option<Self> {
        let found = if cfg!(target_os = "macos") {
            let app = program.ancestors().find(|path| is_app(path))?;
            // A build of one's own has no signature to compare a new one with.
            Signer::of(app).ok()??;
            Self::Bundle(app.to_path_buf())
        } else if cfg!(windows) {
            let folder = program.parent()?;
            folder.join("unins000.exe").is_file().then_some(())?;
            return Some(Self::Setup(folder.to_path_buf()));
        } else if let Some(image) = image {
            Self::Image(image)
        } else {
            let managed = ["/usr", "/bin", "/opt", "/nix"];
            if managed.iter().any(|folder| program.starts_with(folder)) {
                return None;
            }
            // Cargo marks the folder it builds in, and lists what it installs.
            let is_built = |folder: &Path| {
                folder.join("CACHEDIR.TAG").is_file() || folder.join(".crates.toml").is_file()
            };
            if program.ancestors().skip(1).any(is_built) {
                return None;
            }
            Self::Program(program.to_path_buf())
        };
        is_writable(found.path().parent()?).then_some(found)
    }

    fn path(&self) -> &Path {
        let (Self::Bundle(path) | Self::Setup(path) | Self::Image(path) | Self::Program(path)) =
            self;
        path
    }

    /// How the name of its file in a release ends.
    pub fn package(&self) -> &'static str {
        match self {
            Self::Bundle(_) => "-macos-universal.dmg",
            Self::Setup(_) => "-windows-x86_64-setup.exe",
            Self::Image(_) => "-x86_64.AppImage",
            Self::Program(_) => "-linux-x86_64.tar.gz",
        }
    }

    /// Where the new one waits: on the same disk, and not under the name of an
    /// application, or macOS would list two.
    fn waiting(&self) -> PathBuf {
        let name = self.path().file_name().unwrap_or_default();
        let name = format!(".{}.update", name.to_string_lossy());
        self.path().with_file_name(name)
    }

    /// Takes the new one out of its file, and leaves it where it waits.
    fn unpack(&self, file: &Path) -> io::Result<()> {
        let new = self.waiting();
        let beside = file.with_extension("unpacked");
        match self {
            Self::Bundle(_) => {
                fs::create_dir(&beside)?;
                run(Command::new("/usr/bin/hdiutil")
                    .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
                    .arg(&beside)
                    .arg(file))?;
                let copied = run(Command::new("/usr/bin/ditto")
                    .arg(beside.join("hideGit.app"))
                    .arg(&new));
                let detach = |more: &[&str]| {
                    run(Command::new("/usr/bin/hdiutil")
                        .args(["detach", "-quiet"])
                        .args(more)
                        .arg(&beside))
                };
                // Something may still look at it, such as Spotlight.
                let _ = detach(&[]).or_else(|_| detach(&["-force"]));
                copied.map(drop)
            }
            // Its installer puts it in place.
            Self::Setup(_) => Ok(()),
            Self::Image(_) => executable(file, &new),
            Self::Program(_) => {
                fs::create_dir(&beside)?;
                run(Command::new("tar")
                    .arg("-xzf")
                    .arg(file)
                    .arg("-C")
                    .arg(&beside))?;
                // In the one folder the tarball has.
                let mut folders = fs::read_dir(&beside)?.flatten();
                let program = folders.find_map(|folder| {
                    let program = folder.path().join("hidegit");
                    program.is_file().then_some(program)
                });
                executable(&program.ok_or(io::ErrorKind::NotFound)?, &new)
            }
        }
    }

    /// Whether what waits is `version`, whole, and from who made this one.
    fn check(&self, version: &str) -> io::Result<()> {
        let new = self.waiting();
        let found = match self {
            Self::Bundle(app) => {
                let signer = Signer::of(app)?
                    .ok_or_else(|| io::Error::other("this hideGit is signed by nobody"))?;
                run(Command::new("/usr/bin/codesign")
                    .args(["--verify", "--deep", "--strict", "-R"])
                    .arg(signer.requirement())
                    .arg(&new))?;
                run(Command::new("/usr/bin/plutil")
                    .args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"])
                    .arg(new.join("Contents/Info.plist")))?
            }
            Self::Setup(_) => return Ok(()),
            Self::Image(_) | Self::Program(_) => {
                let said = run(Command::new(&new).arg("--version"))?;
                // The start of an AppImage has warnings, and says them there too.
                let mut lines = said
                    .lines()
                    .filter_map(|line| line.strip_prefix("hidegit "));
                let found = lines.find(|found| found.trim() == version);
                found.unwrap_or(&said).to_owned()
            }
        };
        if found.trim() != version {
            let why = format!("it says it is {}, and not {version}", found.trim());
            return Err(io::Error::other(why));
        }
        Ok(())
    }
}

/// A newer hideGit, ready to take the place of this one.
#[derive(Debug, Clone)]
pub struct Prepared {
    /// Tells every other hideGit that this one is waiting for it. Let go of first:
    /// for Windows it is a file in the folder below.
    _held: Option<Arc<File>>,
    installed: Installed,
    version: String,
    /// The Windows installer, and the folder it is in.
    setup: Option<(Arc<TempDir>, PathBuf)>,
}

/// Downloads `package`, which is `version`, and leaves it ready beside
/// `installed`.
///
/// # Errors
///
/// When it did not arrive as it was published, is not from who made this one, or
/// has no place. Nothing of it is left then.
pub async fn prepare(
    installed: Installed,
    package: Package,
    version: String,
    cancel: CancelToken,
    progress: impl FnMut(u64) + Send,
) -> io::Result<Prepared> {
    let folder = tempfile::Builder::new().prefix(FOLDER).tempdir()?;
    // Its name is for a person to know the installer by, and never a path.
    let name = Path::new(&package.name).file_name();
    let path = folder.path().join(name.ok_or(io::ErrorKind::InvalidInput)?);
    let in_use = File::create_new(folder.path().join(IN_USE))?;
    let in_use = hold(in_use);
    let mut file = File::create_new(&path)?;
    update::download(&package, &mut file, &cancel, progress)
        .await
        .map_err(io::Error::other)?;
    drop(file);

    let work = move || {
        // One at a time: a cancelled one takes a moment to end.
        static BUSY: Mutex<()> = Mutex::new(());
        let _busy = BUSY.lock().unwrap_or_else(|broken| broken.into_inner());
        let waiting = installed.waiting();
        if is_held(&waiting) {
            let why =
                "another hideGit that is open has a new version ready: restart or quit that one";
            return Err(io::Error::other(why));
        }
        remove(&waiting);
        let ready = installed
            .unpack(&path)
            .and_then(|()| installed.check(&version));
        if let Err(error) = ready {
            remove(&waiting);
            return Err(error);
        }
        let setup = matches!(installed, Installed::Setup(_));
        let held = match setup {
            true => in_use,
            false => File::open(&waiting).ok().and_then(hold),
        };
        Ok(Prepared {
            installed,
            version,
            setup: setup.then(|| (Arc::new(folder), path)),
            _held: held.map(Arc::new),
        })
    };
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

impl Prepared {
    /// One that cannot be put anywhere.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn of_nothing() -> Self {
        Self {
            installed: Installed::Program(PathBuf::from("/nowhere/hidegit")),
            version: "9.0.0".to_owned(),
            setup: None,
            _held: None,
        }
    }

    /// Puts it in the place of the one that is running, which should then quit.
    ///
    /// # Errors
    ///
    /// When it cannot. The old one is where it was then.
    pub fn apply(&self, reopen: bool) -> io::Result<()> {
        let new = self.installed.waiting();
        match &self.installed {
            Installed::Bundle(app) => {
                // It may have waited for days, where others can write too.
                self.installed.check(&self.version)?;
                exchange(app, &new)
            }
            Installed::Image(path) | Installed::Program(path) => {
                self.installed.check(&self.version)?;
                fs::rename(&new, path)
            }
            Installed::Setup(_) => {
                let (folder, setup) = self.setup.as_ref().ok_or(io::ErrorKind::NotFound)?;
                let (shown, reopen) = match reopen {
                    true => ("/SILENT", "/reopen=yes"),
                    false => ("/VERYSILENT", "/reopen=no"),
                };
                // It waits for this hideGit to be gone.
                Command::new(setup)
                    .args([shown, reopen, "/SP-", "/SUPPRESSMSGBOXES", "/NORESTART"])
                    .spawn()?;
                // Still there for it when this one has gone. `clean` removes it.
                std::mem::forget(Arc::clone(folder));
                Ok(())
            }
        }
    }

    /// What to open when this hideGit has gone. `None` when its installer does that.
    pub fn opens(&self) -> Option<PathBuf> {
        match &self.installed {
            Installed::Setup(_) => None,
            installed => Some(installed.path().to_path_buf()),
        }
    }
}

fn is_app(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "app")
}

fn is_writable(folder: &Path) -> bool {
    tempfile::Builder::new()
        .prefix(".hidegit-")
        .tempfile_in(folder)
        .is_ok()
}

/// Marks a file or a folder as in use for as long as what this returns is there. The
/// system forgets it with the program, however that ends. `None` where it cannot.
fn hold(file: File) -> Option<File> {
    file.try_lock_shared().is_ok().then_some(file)
}

/// Whether a hideGit that is running holds it.
fn is_held(path: &Path) -> bool {
    let tried = File::open(path).map(|file| file.try_lock());
    matches!(tried, Ok(Err(TryLockError::WouldBlock)))
}

/// A folder, a file, or nothing.
fn remove(path: &Path) {
    let _ = fs::remove_file(path).or_else(|_| fs::remove_dir_all(path));
}

/// Copies a program to `to`, for the user to run.
fn executable(from: &Path, to: &Path) -> io::Result<()> {
    fs::copy(from, to)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(to, fs::Permissions::from_mode(0o755))?;
    }
    File::open(to)?.sync_all()
}

/// Gives each the name of the other, in one step: there is never a moment without
/// a hideGit.
#[cfg(unix)]
fn exchange(app: &Path, new: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(CWD, app, CWD, new, RenameFlags::EXCHANGE)?)
}

#[cfg(not(unix))]
fn exchange(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Runs a program to its end, for what it answers. What it says beside that is only
/// in the error: the loader and the start of an AppImage have warnings of their own.
fn run(command: &mut Command) -> io::Result<String> {
    let output = finish(command)?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Runs a program to its end. When it failed, all it said is in the error.
fn finish(command: &mut Command) -> io::Result<Output> {
    let mut output = command.output();
    // A program that was just written is refused while anything holds it open, such
    // as a process that was being started at that moment.
    for _ in 0..20 {
        match &output {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(50));
                output = command.output();
            }
            _ => break,
        }
    }
    let output = output?;
    if output.status.success() {
        return Ok(output);
    }
    let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&output.stderr));
    let name = command.get_program().to_string_lossy();
    Err(io::Error::other(format!("{name}: {}", said.trim())))
}

/// Who signed an application, and as what.
#[derive(Debug, PartialEq, Eq)]
struct Signer {
    identifier: String,
    team: String,
}

impl Signer {
    /// `None` for one signed by nobody in particular, as a build of one's own is.
    fn of(app: &Path) -> io::Result<Option<Self>> {
        let output = finish(
            Command::new("/usr/bin/codesign")
                .args(["--display", "--verbose=2"])
                .arg(app),
        )?;
        // It answers there.
        Ok(Self::read(&String::from_utf8_lossy(&output.stderr)))
    }

    fn read(said: &str) -> Option<Self> {
        let value = |name: &str| {
            let value = said.lines().find_map(|line| line.strip_prefix(name))?;
            // They go into a requirement, between quotes.
            let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
            (!value.is_empty() && value.chars().all(plain)).then(|| value.to_owned())
        };
        Some(Self {
            identifier: value("Identifier=")?,
            team: value("TeamIdentifier=")?,
        })
    }

    /// What an application has to be to come from the same one: signed with a
    /// certificate that Apple gave this team for applications outside its store.
    fn requirement(&self) -> String {
        format!(
            "=anchor apple generic and identifier \"{}\" \
             and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
             and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
             and certificate leaf[subject.OU] = \"{}\"",
            self.identifier, self.team
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn who_signed_an_application() {
        let signed = "Executable=/Applications/hideGit.app/Contents/MacOS/hidegit\n\
                      Identifier=com.youhide.hidegit\nFormat=app bundle\n\
                      TeamIdentifier=ABCDE12345\n";
        let signer = Signer::read(signed).unwrap();
        let wanted = signer.requirement();
        assert!(wanted.contains("identifier \"com.youhide.hidegit\""));
        assert!(wanted.contains("leaf[subject.OU] = \"ABCDE12345\""));

        let nobody = "Identifier=hidegit\nTeamIdentifier=not set\n";
        assert_eq!(Signer::read(nobody), None);
        let quoted = "Identifier=a\" or \"\nTeamIdentifier=A\n";
        assert_eq!(Signer::read(quoted), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn what_a_package_manager_installed_is_left_to_it() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("hidegit");
        let own = Installed::at(&program, None);
        assert_eq!(own, Some(Installed::Program(program)));
        assert_eq!(Installed::at(Path::new("/usr/bin/hidegit"), None), None);
        let image = folder.path().join("hideGit.AppImage");
        let target = folder.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("CACHEDIR.TAG"), "").unwrap();
        assert_eq!(Installed::at(&target.join("release/hidegit"), None), None);
        let mounted = Path::new("/tmp/.mount_hideGi/usr/bin/hidegit");
        let found = Installed::at(mounted, Some(image.clone()));
        assert_eq!(found, Some(Installed::Image(image)));
    }

    #[test]
    fn an_appimage_is_only_the_one_hidegit_runs_from() {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().canonicalize().unwrap();
        let (mount, others) = (home.join(".mount_hideGi"), home.join(".mount_Editor"));
        fs::create_dir(&mount).unwrap();
        fs::create_dir(&others).unwrap();
        let file = home.join("some.AppImage");
        let found = |program: &Path, folder: Option<&Path>| {
            image(program, Some(file.clone()), folder.map(Path::to_path_buf))
        };

        let program = mount.join("usr/bin/hidegit");
        assert_eq!(found(&program, Some(&mount)), Some(file.clone()));
        assert_eq!(found(&home.join("bin/hidegit"), Some(&others)), None);
        assert_eq!(found(&home.join("bin/hidegit"), None), None);
        let gone = home.join(".mount_gone");
        assert_eq!(found(&home.join("bin/hidegit"), Some(&gone)), None);
    }

    /// A tarball as the release has it, with a program in it that says it is
    /// `version`.
    #[cfg(unix)]
    fn tarball(folder: &Path, version: &str) -> PathBuf {
        let stage = folder.join("hidegit-9.0.0-linux-x86_64");
        fs::create_dir(&stage).unwrap();
        let program =
            format!("#!/bin/sh\necho a warning\necho another >&2\necho hidegit {version}\n");
        fs::write(stage.join("hidegit"), program).unwrap();
        let file = folder.join("hidegit-9.0.0-linux-x86_64.tar.gz");
        run(Command::new("tar")
            .arg("-czf")
            .arg(&file)
            .arg("-C")
            .arg(folder)
            .arg("hidegit-9.0.0-linux-x86_64"))
        .unwrap();
        file
    }

    #[cfg(unix)]
    #[test]
    fn the_new_one_waits_and_then_takes_the_place_of_the_old() {
        let (folder, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let program = home.path().join("hidegit");
        fs::write(&program, "old").unwrap();
        let installed = Installed::Program(program.clone());

        installed.unpack(&tarball(folder.path(), "9.0.0")).unwrap();
        installed.check("9.0.0").unwrap();
        assert_eq!(fs::read(&program).unwrap(), b"old", "it only waits");

        let prepared = Prepared {
            installed: installed.clone(),
            version: "9.0.0".to_owned(),
            setup: None,
            _held: None,
        };
        assert_eq!(prepared.opens(), Some(program.clone()));
        prepared.apply(true).unwrap();
        assert_eq!(
            run(Command::new(&program).arg("--version")).unwrap(),
            "a warning\nhidegit 9.0.0\n"
        );
        assert!(!installed.waiting().exists());
        assert!(prepared.apply(true).is_err(), "there is no other");
    }

    #[cfg(unix)]
    #[test]
    fn another_version_than_the_one_it_was_said_to_be_is_refused() {
        let (folder, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let program = home.path().join("hidegit");
        let installed = Installed::Program(program);
        installed.unpack(&tarball(folder.path(), "0.0.1")).unwrap();
        let why = installed.check("9.0.0").unwrap_err().to_string();
        assert!(why.contains("hidegit 0.0.1"), "{why}");
    }

    #[test]
    fn what_waits_in_a_hidegit_that_is_open_is_known_to_the_others() {
        let folder = tempfile::tempdir().unwrap();
        let waiting = folder.path().join(".hidegit.update");
        assert!(!is_held(&waiting), "there is none");
        fs::write(&waiting, "new").unwrap();
        assert!(!is_held(&waiting), "left behind");

        let held = hold(File::open(&waiting).unwrap());
        assert!(held.is_some());
        assert!(is_held(&waiting));
        fs::rename(&waiting, folder.path().join("hidegit")).unwrap();
        drop(held);
        // A program that another test starts at this moment has a copy of the lock until it
        // runs, so it can be there a little longer.
        let until = Instant::now() + Duration::from_secs(2);
        while is_held(&folder.path().join("hidegit")) {
            assert!(Instant::now() < until, "it is held by nobody");
            std::thread::sleep(Duration::from_millis(5));
        }
        // The one of macOS is a folder.
        #[cfg(unix)]
        {
            let held = hold(File::open(folder.path()).unwrap());
            assert!(held.is_some() && is_held(folder.path()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn two_folders_exchange_their_names() {
        let folder = tempfile::tempdir().unwrap();
        let (app, new) = (folder.path().join("a.app"), folder.path().join(".a"));
        for (path, what) in [(&app, "old"), (&new, "new")] {
            fs::create_dir(path).unwrap();
            fs::write(path.join("version"), what).unwrap();
        }
        exchange(&app, &new).unwrap();
        assert_eq!(fs::read(app.join("version")).unwrap(), b"new");
        assert_eq!(fs::read(new.join("version")).unwrap(), b"old");
    }
}

//! Which `git` hideGit runs: the one that is installed, or the one that came with
//! hideGit when there is none, or only one that is too old.
//!
//! The installed one goes first because it is the one somebody set up: its
//! system configuration, its credential helper, the version their terminal has.
//! See `docs/adr/0011-a-git-of-our-own-in-reserve.md`.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, PoisonError, RwLock};

use crate::error::{GitError, Version};
use crate::process::{MINIMUM_GIT_VERSION, parse_version};

/// An installed `git` older than this gives way to the one in reserve.
///
/// Everything hideGit does works from [`MINIMUM_GIT_VERSION`] on, less two
/// things: before this a stash made on `feat/graph` says it was made on `graph`,
/// and 2.30 does not report a worktree whose folder is gone.
pub const RECENT_GIT_VERSION: Version = Version::new(2, 39, 0);

/// Which one to use when there is a choice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Preference {
    /// The installed one when it is recent, and then the one in reserve.
    #[default]
    Automatic,
    Installed,
    Reserve,
}

/// Where a `git` came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Installed,
    Reserve,
}

/// A `git` that answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Git {
    pub origin: Origin,
    pub version: Version,
}

/// How to start a `git`, and what it has to be told about where it lives.
#[derive(Debug)]
pub(crate) struct Program {
    pub(crate) path: OsString,
    env: Vec<(&'static str, OsString)>,
    /// Folders its helpers are in, which go before the rest of `PATH`.
    folders: Vec<PathBuf>,
}

static CHOSEN: RwLock<Option<Arc<Program>>> = RwLock::new(None);

impl Program {
    fn installed() -> Self {
        Self {
            path: "git".into(),
            env: Vec::new(),
            folders: Vec::new(),
        }
    }

    /// The one in `root`, laid out as `scripts/fetch-git.sh` leaves it.
    fn reserve(root: &Path) -> Self {
        if cfg!(windows) {
            // It finds its own configuration and helpers. Its folders have the
            // shell that hooks run in.
            return Self {
                path: root.join("cmd/git.exe").into(),
                env: Vec::new(),
                folders: ["mingw64/bin", "ucrt64/bin", "clangarm64/bin", "usr/bin"]
                    .map(|folder| root.join(folder))
                    .into_iter()
                    .filter(|folder| folder.is_dir())
                    .collect(),
            };
        }
        // Built for a folder it is not in, so it is told where everything is.
        // `git` puts the first of these on `PATH` for the hooks it runs.
        let at = |path: &str| root.join(path).into_os_string();
        Self {
            path: at("bin/git"),
            env: vec![
                ("GIT_EXEC_PATH", at("libexec/git-core")),
                ("GIT_TEMPLATE_DIR", at("share/git-core/templates")),
                ("GIT_CONFIG_SYSTEM", at("etc/gitconfig")),
            ],
            folders: Vec::new(),
        }
    }

    /// The one every command runs, until [`choose_git`] says otherwise.
    pub(crate) fn chosen() -> Arc<Self> {
        CHOSEN
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| Arc::new(Self::installed()))
    }

    /// What it needs in its environment. `path` is the `PATH` hideGit has.
    pub(crate) fn environment(&self, path: Option<&OsStr>) -> Vec<(OsString, OsString)> {
        let mut env: Vec<_> = self
            .env
            .iter()
            .map(|(name, value)| ((*name).into(), value.clone()))
            .collect();
        env.push(("PATH".into(), search_path(&self.folders, path)));
        env
    }

    fn version(&self) -> Result<Version, GitError> {
        let path = std::env::var_os("PATH");
        let environment = self.environment(path.as_deref());
        if cfg!(target_os = "macos") && self.path == "git" {
            let folders = environment
                .iter()
                .find(|(name, _)| name == "PATH")
                .map(|(_, folders)| folders.as_os_str());
            if folders.is_some_and(only_the_stand_in) {
                return Err(GitError::GitNotFound);
            }
        }

        let mut command = Command::new(&self.path);
        command.arg("--version").stdin(Stdio::null());
        crate::process::without_a_terminal(&mut command);
        command.env_clear().envs(crate::process::inherited());
        let output = match command.envs(environment).output() {
            Ok(output) => output,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(GitError::GitNotFound);
            }
            Err(error) => return Err(GitError::Io(error)),
        };
        let said = String::from_utf8_lossy(&output.stdout);
        parse_version(said.trim_end())
            .filter(|_| output.status.success())
            .ok_or_else(|| GitError::Command {
                argv: vec!["--version".to_owned()],
                status: output.status.code(),
                stderr: format!(
                    "{}could not parse a version out of {:?}",
                    String::from_utf8_lossy(&output.stderr),
                    said.trim_end()
                ),
            })
    }
}

/// `PATH` for a `git`: its own folders, then the ones hideGit was given.
///
/// An application opened from the Finder is given only the system's, where a
/// terminal also has Homebrew's. Without them the `git` somebody installed is not
/// found, nor is what it calls: Git LFS, or the `gpg` that signs a commit.
fn search_path(own: &[PathBuf], given: Option<&OsStr>) -> OsString {
    const HOMEBREW: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];

    let given: Vec<PathBuf> = given
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .collect();
    let homebrew = HOMEBREW
        .map(PathBuf::from)
        .into_iter()
        .filter(|folder| cfg!(target_os = "macos") && folder.is_dir() && !given.contains(folder));
    let all: Vec<PathBuf> = own.iter().cloned().chain(homebrew).collect();
    std::env::join_paths(all.iter().chain(&given)).unwrap_or_default()
}

/// Whether the only `git` in `folders` is the one macOS puts there to offer to
/// install Apple's tools, which starting it would do.
fn only_the_stand_in(folders: &OsStr) -> bool {
    const STAND_IN: &str = "/usr/bin/git";

    let first = std::env::split_paths(folders)
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file());
    if first.as_deref() != Some(Path::new(STAND_IN)) {
        return false;
    }
    // Asking where the tools are does not offer anything.
    let tools = Command::new("/usr/bin/xcode-select").arg("-p").output();
    !tools.is_ok_and(|output| {
        let folder = String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned();
        output.status.success() && Path::new(&folder).join("usr/bin/git").is_file()
    })
}

/// Where the one that comes with hideGit is, given where hideGit itself is.
pub fn beside(hidegit: &Path) -> Option<PathBuf> {
    let folder = hidegit.parent()?;
    let root = if cfg!(target_os = "macos") {
        // Inside the application, one for each kind of Mac.
        folder
            .parent()?
            .join("Resources/git")
            .join(std::env::consts::ARCH)
    } else if cfg!(windows) {
        folder.join("git")
    } else {
        // Everywhere else the package manager brings one.
        return None;
    };
    root.is_dir().then_some(root)
}

/// Decides which `git` every command runs from now on, and says which it is.
///
/// `reserve` is the folder of the one that came with hideGit, if one did.
pub fn choose_git(preference: Preference, reserve: Option<&Path>) -> Result<Git, GitError> {
    let reserve = reserve.filter(|root| root.is_dir());
    let program = |origin| match origin {
        Origin::Installed => Some(Program::installed()),
        Origin::Reserve => reserve.map(Program::reserve),
    };
    let git = pick(preference, |origin| Some(program(origin)?.version()))?;
    if let Some(program) = program(git.origin) {
        tracing::info!(origin = ?git.origin, version = %git.version, program = ?program.path, "git");
        *CHOSEN.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(program));
    }
    Ok(git)
}

/// The first `git` that will do. `ask` says what each one answers, or `None` for
/// one that is not there.
///
/// A preference that cannot be met gives way to what there is: hideGit working
/// with the other one beats hideGit not opening. What is wrong with the installed
/// one is the error when neither will do, because that is the one to do something
/// about.
fn pick(
    preference: Preference,
    ask: impl Fn(Origin) -> Option<Result<Version, GitError>>,
) -> Result<Git, GitError> {
    let installed = ask(Origin::Installed);
    let recent = matches!(&installed, Some(Ok(version)) if *version >= RECENT_GIT_VERSION);
    let installed_first = match preference {
        Preference::Automatic => recent,
        Preference::Installed => true,
        Preference::Reserve => false,
    };
    let usable = |answer: Option<Result<Version, GitError>>| match answer {
        Some(Ok(found)) if found < MINIMUM_GIT_VERSION => Err(GitError::GitTooOld {
            found,
            required: MINIMUM_GIT_VERSION,
        }),
        Some(answer) => answer,
        None => Err(GitError::GitNotFound),
    };
    let git = |origin| move |version| Git { origin, version };

    let installed = usable(installed).map(git(Origin::Installed));
    if installed_first && installed.is_ok() {
        return installed;
    }
    match ask(Origin::Reserve) {
        None => installed,
        answer => usable(answer).map(git(Origin::Reserve)).or_else(|error| {
            tracing::warn!(%error, "the git that came with hideGit does not run");
            installed
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: Version = Version::new(2, 34, 1);
    const TOO_OLD: Version = Version::new(2, 25, 0);
    const NEW: Version = Version::new(2, 56, 1);

    fn picked(
        preference: Preference,
        installed: Option<Version>,
        reserve: Option<Version>,
    ) -> Result<Origin, GitError> {
        pick(preference, |origin| match origin {
            Origin::Installed => Some(installed.ok_or(GitError::GitNotFound)),
            Origin::Reserve => reserve.map(Ok),
        })
        .map(|git| git.origin)
    }

    #[test]
    fn a_recent_installed_git_goes_before_the_one_in_reserve() {
        let origin = picked(Preference::Automatic, Some(RECENT_GIT_VERSION), Some(NEW));
        assert_eq!(origin.unwrap(), Origin::Installed);
    }

    #[test]
    fn the_reserve_steps_in_for_a_git_that_is_missing_or_old() {
        for installed in [None, Some(TOO_OLD), Some(OLD)] {
            let origin = picked(Preference::Automatic, installed, Some(NEW));
            assert_eq!(origin.unwrap(), Origin::Reserve, "{installed:?}");
        }
    }

    #[test]
    fn an_old_git_still_serves_where_there_is_no_reserve() {
        for preference in [
            Preference::Automatic,
            Preference::Installed,
            Preference::Reserve,
        ] {
            let origin = picked(preference, Some(OLD), None);
            assert_eq!(origin.unwrap(), Origin::Installed, "{preference:?}");
        }
    }

    #[test]
    fn a_preference_is_kept_when_it_can_be() {
        let installed = picked(Preference::Installed, Some(OLD), Some(NEW));
        assert_eq!(installed.unwrap(), Origin::Installed);
        let reserve = picked(Preference::Reserve, Some(NEW), Some(NEW));
        assert_eq!(reserve.unwrap(), Origin::Reserve);
        let missing = picked(Preference::Installed, None, Some(NEW));
        assert_eq!(missing.unwrap(), Origin::Reserve);
    }

    #[test]
    fn with_neither_the_error_is_about_the_installed_one() {
        assert!(matches!(
            picked(Preference::Automatic, None, None),
            Err(GitError::GitNotFound)
        ));
        assert!(matches!(
            picked(Preference::Reserve, Some(TOO_OLD), Some(TOO_OLD)),
            Err(GitError::GitTooOld { found, .. }) if found == TOO_OLD
        ));
    }

    #[test]
    fn the_installed_git_this_suite_needs_anyway_answers() {
        assert!(Program::installed().version().unwrap() >= MINIMUM_GIT_VERSION);
    }

    #[test]
    fn a_git_puts_its_own_folders_first_and_repeats_none() {
        let given = std::env::join_paths(["/usr/local/bin", "/usr/bin"]).unwrap();
        let path = search_path(&[PathBuf::from("/ours")], Some(&given));
        let folders: Vec<_> = std::env::split_paths(&path).collect();

        assert_eq!(folders[0], Path::new("/ours"));
        assert!(folders.ends_with(&["/usr/local/bin".into(), "/usr/bin".into()]));
        let local = Path::new("/usr/local/bin");
        assert_eq!(folders.iter().filter(|folder| *folder == local).count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn the_reserve_is_told_where_its_parts_are() {
        let env = Program::reserve(Path::new("/app/git")).environment(None);
        let get = |name: &str| {
            let (_, value) = env.iter().find(|(key, _)| key == name).unwrap();
            value.to_string_lossy().into_owned()
        };
        assert_eq!(get("GIT_EXEC_PATH"), "/app/git/libexec/git-core");
        assert_eq!(get("GIT_CONFIG_SYSTEM"), "/app/git/etc/gitconfig");
    }
}

//! hideGit: argument parsing, configuration, logging and window bootstrap.
//!
//! What hideGit does lives in `hidegit-app`, and the window in `hidegit-ui`.
//! This crate is the wiring between them and the operating system.

// Or Windows opens a terminal behind the window, and closing it ends hideGit. A build for
// development keeps it, for the log.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod config;
mod crash;
mod opening;

use std::fmt::Display;
use std::path::{Path, PathBuf};

use hidegit_app::i18n::Catalogue;
use hidegit_app::message::LayoutMessage;
use hidegit_app::state::App;
use hidegit_app::workspaces::WorkspaceMessage;
use hidegit_app::{Hidegit, Message, RepoMessage, Task};
use hidegit_core::{GitError, MINIMUM_GIT_VERSION, ask, choose_git, is_repository, program};
use hidegit_ui::model::Placement;

use crate::config::{Config, Geometry, Paths, RecentRepository, State};
use crate::opening::Mark;

const HELP: &str = "\
hideGit — a desktop Git client with pull request alerts

USAGE:
    hidegit [OPTIONS] [PATH]...

ARGUMENTS:
    PATH    A repository to open on startup. Give several for a tab each

OPTIONS:
    -h, --help       Print this message
    -V, --version    Print the version
";

/// The one of glibc keeps what each thread has given back, for that thread. Reading is
/// done on many, so that opening and searching 100,000 commits a dozen times left
/// 360 MB behind, and leaves 100 with this one.
#[cfg(target_os = "linux")]
#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    // `git` and `ssh` start this program to ask for a password. Before anything that
    // logs, writes or reads a setting.
    if let Some(done) = ask::answer_git() {
        std::process::exit(if done { 0 } else { 1 });
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("HIDEGIT_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("hidegit=info,warn")),
        )
        .init();

    let initial = match parse_arguments(std::env::args().skip(1)) {
        Arguments::Run(path) => path,
        Arguments::Exit(message) => {
            println!("{message}");
            return;
        }
    };

    let paths = Paths::discover();
    if paths.is_none() {
        tracing::warn!("no platform config directory; settings will not persist this session");
    }

    let config: Config = paths
        .as_ref()
        .map(|p| config::load(&p.config))
        .unwrap_or_default();

    // This program again, to ask with. One that was replaced on disk is not it.
    if let Some(hidegit) = std::env::current_exe().ok().filter(|path| path.is_file()) {
        ask::through(hidegit);
    }

    // Settled here, so that having no usable `git` is an actionable message
    // rather than a mystery failure the first time someone pushes.
    let mut git = hidegit_app::git::Choice {
        preference: hidegit_app::git::preference(&config.tools.git),
        reserve: std::env::current_exe()
            .ok()
            .and_then(|hidegit| program::beside(&hidegit)),
        used: None,
    };
    match choose_git(git.preference, git.reserve.as_deref()) {
        Ok(found) => git.used = Some(found),
        Err(error) => {
            report_missing_git(&error, &catalogue(paths.as_ref()));
            std::process::exit(1);
        }
    }

    // What an update left behind. It can be large, and nothing waits for it.
    std::thread::spawn(hidegit_app::updates::install::clean);

    let state: State = paths
        .as_ref()
        .map(|p| config::load(&p.state))
        .unwrap_or_default();

    let mark = paths
        .as_ref()
        .and_then(|paths| Some(Mark::in_folder(paths.state.parent()?)));

    // Installed before anything else that could fail. `None` when reports are
    // off or when there is nowhere to write, and then a panic only reaches the
    // log — which it did not do at all before this.
    crash::install(
        paths
            .as_ref()
            .map(|p| p.crashes.clone())
            .filter(|_| config.diagnostics.panic_reports),
    );

    // A report nobody knows about is a file found by accident, years later.
    let unannounced = paths
        .as_ref()
        .and_then(|p| crash::unannounced(&p.crashes, state.announced_panic.as_deref()));

    let geometry = if config.window.remember_geometry {
        state.window.sanitised()
    } else {
        Geometry::default()
    };
    let place = Placement {
        width: geometry.width,
        height: geometry.height,
        origin: geometry.x.zip(geometry.y),
        display: geometry.display.clone(),
    };
    let session = Session {
        git,
        recents: state.recents.into_iter().map(|r| r.path).collect(),
        geometry,
        announced_panic: state.announced_panic,
        unannounced_panic: unannounced,
        announced_update: state.announced_update,
        panes: state.panes,
        crashed_opening: mark.as_ref().map(Mark::left).unwrap_or_default(),
    };

    let (app, task) = application(initial, paths.as_ref(), &config, &session);
    let mut keeper = Keeper::new(paths, config, session);
    keeper.mark = mark;
    hidegit_ui::run(app, task, place, Box::new(keeper));
}

/// What the last session left behind, read from `state.toml` before the window
/// exists.
///
/// One value rather than a list of arguments: they are all the same thing, what
/// was true when hideGit was last closed.
#[derive(Debug, Clone, Default)]
struct Session {
    /// The `git` that was settled on before there was a window.
    git: hidegit_app::git::Choice,
    recents: Vec<PathBuf>,
    geometry: Geometry,
    /// The panic report the user was already told about.
    announced_panic: Option<String>,
    /// A newer one, which they have not been told about yet.
    unannounced_panic: Option<String>,
    announced_update: Option<String>,
    /// Where the dividers between the panes were left.
    panes: config::Panes,
    /// What it was opening when it ended without being asked to.
    crashed_opening: Vec<PathBuf>,
}

/// The application as it starts, and the first things it does.
fn application(
    initial: Vec<PathBuf>,
    paths: Option<&Paths>,
    config: &Config,
    session: &Session,
) -> (Hidegit, Task<Message>) {
    // hideGit opens where it was left, unless it was told where. A folder can be
    // gone, on a disk that is not there today, or no repository any more.
    let mut not_again = None;
    let initial = if initial.is_empty() {
        let mut recents = session.recents.iter();
        let last = recents.find(|path| is_repository(path)).cloned();
        not_again = last.clone().filter(|p| session.crashed_opening.contains(p));
        last.filter(|_| not_again.is_none()).into_iter().collect()
    } else {
        initial
    };

    // Off disk once, here, rather than every time the panel is opened: a theme
    // is a file somebody wrote, not something that changes while hideGit runs.
    let custom = match paths {
        Some(paths) => hidegit_app::theme::Theme::load_dir(&paths.themes),
        None => hidegit_app::theme::Custom::default(),
    };

    let text = catalogue(paths);

    let keymap = hidegit_app::keymap::Keymap::parse(
        config
            .shortcuts
            .iter()
            .map(|(action, chord)| (action.as_str(), chord.as_str())),
    );

    let (mut ui, task) = Hidegit::new(
        initial,
        session.recents.clone(),
        config.alerts.clone(),
        &config.theme.name,
        custom,
        keymap,
        text,
    );

    // Known now rather than at the first toggle: with no config directory,
    // nothing persists for the whole session, and the panel should say that the
    // moment it is opened instead of claiming to have saved and then losing it.
    if paths.is_none() {
        ui.app.settings_error = Some(config::SaveError::NoConfigDirectory.to_string());
    }

    // The state's folder is hideGit's own.
    let folder = paths.and_then(|paths| Some(paths.state.parent()?.to_owned()));
    let (desktop, clicks) = hidegit_forge::Desktop::new(folder);
    ui.app.notifier = std::sync::Arc::new(desktop);
    ui.app.clicks = Some(clicks);

    // Set here rather than passed through `Hidegit::new`: the interface only
    // shows this one, and the shell is what acts on it.
    ui.app.remember_geometry = config.window.remember_geometry;
    ui.app.reduce_motion = config.window.reduce_motion;
    ui.app.forks = config.pull_requests.forks.clone();
    ui.app.git = session.git.clone();
    ui.app.tools = hidegit_app::tools::Chosen {
        editor: config.tools.editor.clone(),
        terminal: config.tools.terminal.clone(),
    };
    // Clamped on the way in by `Layout::restore`, so a hand-edited file cannot
    // open hideGit with a sidebar wider than the window.
    ui.app.layout = session.panes.into();
    ui.app.panic_reports = config.diagnostics.panic_reports;
    ui.app.check_for_updates = config.diagnostics.check_for_updates;
    ui.app.announced_update = session.announced_update.clone();

    if let Some(path) = not_again {
        let path = path.display();
        let (title, body) = ("toast.not-again.title", "toast.not-again.body");
        ui.app.complain(title, body, &[("path", &path)]);
    }

    // Said once, on the start after it happened, and named so it can be found.
    // Deliberately not "hideGit crashed": a panic in Git or network work leaves
    // the window open.
    if let Some(path) = &session.unannounced_panic {
        let (title, body) = ("toast.panic.title", "toast.panic.body");
        ui.app.complain(title, body, &[("path", path)]);
    }

    (ui, task)
}

/// What outlives the session, written down as it changes.
///
/// The window tells it about every message, before and after the message is acted
/// on.
struct Keeper {
    /// `None` when the platform offers no config directory. hideGit still runs; it
    /// just forgets.
    paths: Option<Paths>,
    config: Config,
    geometry: Geometry,
    /// The last panic report the user was told about, written back out so the
    /// notice does not repeat on every start.
    announced_panic: Option<String>,
    /// What the message being acted on touches.
    settings: bool,
    state: bool,
    mark: Option<Mark>,
}

impl Keeper {
    fn new(paths: Option<Paths>, config: Config, session: Session) -> Self {
        Self {
            paths,
            config,
            geometry: session.geometry,
            // The one just announced, or the one from before if there was
            // nothing new to say.
            announced_panic: session.unannounced_panic.or(session.announced_panic),
            settings: false,
            state: false,
            mark: None,
        }
    }

    fn notice(&mut self, message: &Message) {
        // Settings apply as they are made, so they are written as they are
        // made too. Noticed before the message moves into `update`, and the
        // values are read back out afterwards — the interface owns them
        // while it runs, the file owns them between runs.
        self.settings |= matches!(
            message,
            Message::ThemeChosen(_)
                | Message::AlertToggled(_)
                | Message::QuietHoursToggled
                | Message::QuietHourChosen(..)
                | Message::RepositoryMuteToggled(_)
                | Message::RememberGeometryToggled
                | Message::ReduceMotionToggled
                | Message::PanicReportsToggled
                | Message::UpdateCheckToggled
                | Message::ToolChosen(..)
                | Message::GitChosen(_)
                | Message::Repo(_, RepoMessage::PrsOfForkChosen(_))
        );
        // What changes the list of repositories, and which one is first in it.
        // Written at once rather than at exit, because there are ordinary ways to
        // quit that never reach an exit handler: a kill or a panic reaches nothing
        // at all.
        self.state |= matches!(
            message,
            Message::RepositoryOpened(_)
                | Message::OpenRepository(_)
                | Message::RepositorySelected(_)
                | Message::CloseRepository(_)
                | Message::RepositoryForgotten(_)
        );
        self.state |= matches!(
            message,
            Message::Workspace(message) if matches!(**message, WorkspaceMessage::Forgotten(_))
        );
        // The one way to say that a newer hideGit is of no interest.
        self.state |= matches!(message, Message::ToastDismissed(id) if *id != u64::MAX);
        // Written when a drag ends rather than while it runs: the same
        // reason the window's own geometry is not written per frame, and
        // here it is one file write instead of one per pointer movement.
        self.state |= matches!(
            message,
            Message::Layout(
                LayoutMessage::Released
                    | LayoutMessage::Reset(_)
                    | LayoutMessage::HistoryWidened(_)
            )
        );
    }

    /// Writes what the message changed, and tells the settings whether it could.
    fn keep(&mut self, app: &mut App) {
        if std::mem::take(&mut self.settings) {
            self.config.theme.name = app.theme_name().to_owned();
            self.config.alerts = app.alerts.clone();
            self.config.window.remember_geometry = app.remember_geometry;
            self.config.window.reduce_motion = app.reduce_motion;
            self.config.pull_requests.forks = app.forks.clone();
            self.config.tools.editor = app.tools.editor.clone();
            self.config.tools.terminal = app.tools.terminal.clone();
            self.config.tools.git = hidegit_app::git::name(app.git.preference).to_owned();
            self.config.diagnostics.panic_reports = app.panic_reports;
            self.config.diagnostics.check_for_updates = app.check_for_updates;

            // The outcome goes back to the panel, which otherwise says the
            // change was saved whatever happened to the file.
            let outcome = match &self.paths {
                Some(paths) => config::save_settings(
                    &paths.config,
                    &config::Settings {
                        theme: self.config.theme.name.clone(),
                        alerts: self.config.alerts.clone(),
                        forks: self.config.pull_requests.forks.clone(),
                        remember_geometry: self.config.window.remember_geometry,
                        reduce_motion: self.config.window.reduce_motion,
                        panic_reports: self.config.diagnostics.panic_reports,
                        check_for_updates: self.config.diagnostics.check_for_updates,
                        editor: self.config.tools.editor.clone(),
                        terminal: self.config.tools.terminal.clone(),
                        git: self.config.tools.git.clone(),
                    },
                ),
                None => Err(config::SaveError::NoConfigDirectory),
            };

            app.settings_error = match outcome {
                Ok(()) => None,
                Err(error) => {
                    tracing::warn!(%error, "the settings change was not written");
                    Some(error.to_string())
                }
            };
        }

        if std::mem::take(&mut self.state) {
            self.persist(app);
        }

        if let Some(mark) = &mut self.mark {
            let unproven = app.unproven.iter().map(|(_, path)| path.clone());
            mark.say(&unproven.collect::<Vec<_>>());
        }
    }

    /// Writes what should survive a restart. Never fatal: losing a window position
    /// is not worth refusing to quit over.
    ///
    /// Called as things change rather than only on the way out, which a kill or a
    /// panic never gets to.
    fn persist(&self, app: &App) {
        let Some(paths) = &self.paths else {
            return;
        };

        let state = State {
            window: if self.config.window.remember_geometry {
                self.geometry.sanitised()
            } else {
                Geometry::default()
            },
            recents: app
                .recents
                .iter()
                // The file is text. One of another kind would keep all of it from being written.
                .filter(|path| path.to_str().is_some())
                .map(|path| RecentRepository { path: path.clone() })
                .collect(),
            announced_panic: self.announced_panic.clone(),
            panes: app.layout.into(),
            announced_update: app.announced_update.clone(),
            last_update_check: None,
        };

        config::save(&paths.state, &state);
    }
}

impl hidegit_ui::model::Keeper for Keeper {
    fn notice(&mut self, message: &Message) {
        Self::notice(self, message);
    }

    fn keep(&mut self, app: &mut App) {
        Self::keep(self, app);
    }

    fn moved(&mut self, to: Placement, app: &App) {
        self.geometry = Geometry {
            width: to.width,
            height: to.height,
            x: to.origin.map(|at| at.0),
            y: to.origin.map(|at| at.1),
            display: to.display,
        };
        self.persist(app);
    }

    fn ended(&mut self) {
        if let Some(mark) = &mut self.mark {
            mark.say(&[]);
        }
    }
}

enum Arguments {
    /// The repositories to open, in the order given — one tab each.
    Run(Vec<PathBuf>),
    Exit(String),
}

fn parse_arguments(given: impl Iterator<Item = String>) -> Arguments {
    let mut paths = Vec::new();

    for argument in given {
        match argument.as_str() {
            "-h" | "--help" => return Arguments::Exit(HELP.to_owned()),
            "-V" | "--version" => {
                return Arguments::Exit(format!("hidegit {}", env!("CARGO_PKG_VERSION")));
            }
            other if other.starts_with('-') => {
                return Arguments::Exit(format!("unknown option: {other}\n\n{HELP}"));
            }
            // Every path is kept, not just the last: with tabs, `hidegit a b`
            // opening one of them and silently dropping the other would be a
            // worse answer than either opening both or refusing.
            // From the root on: the name on the tab, the list of recent repositories and
            // the watcher all go by it, and `.` is another folder the next time.
            other => paths.push(hidegit_core::watch::full(Path::new(other))),
        }
    }

    Arguments::Run(paths)
}

/// What to say things with, in the language of the machine.
///
/// From the environment, the way every other application on it decides: `LC_ALL`,
/// `LC_MESSAGES`, `LANG`. There is no setting for it — an application that
/// disagrees with the system about its own language is a bug report nobody can
/// reproduce.
fn catalogue(paths: Option<&Paths>) -> Catalogue {
    let language = hidegit_app::i18n::from_environment();
    match paths {
        Some(paths) => Catalogue::load(&paths.locales, &language),
        // No config directory means nowhere to *put* a translation, not that the
        // machine's language stopped mattering: the ones hideGit ships are compiled
        // in and need no directory at all.
        None => Catalogue::for_locale(&language),
    }
}

/// Says what is wrong and what to do about it, on the terminal and in a dialog.
///
/// A GUI launched from a desktop icon has no terminal to print to, so the
/// message has to reach the user somewhere they will see it.
fn report_missing_git(error: &GitError, text: &Catalogue) {
    let needed: (&str, &dyn Display) = ("needed", &MINIMUM_GIT_VERSION);
    let (title, body) = match error {
        GitError::GitTooOld { found, .. } => (
            text.get("start.old-git.title"),
            text.fill("start.old-git.body", &[needed, ("found", found)]),
        ),
        _ => (
            text.get("start.no-git.title"),
            text.fill("start.no-git.body", &[needed]),
        ),
    };

    tracing::error!("{title}: {body}");
    eprintln!("{title}\n\n{body}");

    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(title)
        .set_description(&body)
        .show();
}

#[cfg(test)]
mod tests;

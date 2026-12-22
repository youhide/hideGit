//! hideGit: argument parsing, configuration, logging and window bootstrap.
//!
//! Everything domain-shaped lives in `hidegit-core`; everything visual lives in
//! `hidegit-ui`. This crate is the wiring between them and the operating
//! system.

mod config;
mod crash;
#[cfg(target_os = "macos")]
mod menu;

use std::path::PathBuf;

use hidegit_core::{GitError, MINIMUM_GIT_VERSION, choose_git, program};
use hidegit_ui::message::{LayoutMessage, RepoMessage};
use hidegit_ui::screen::window::{self as interface, Graphs};
use hidegit_ui::state::App;
use hidegit_ui::{Hidegit, Message, adapter};
use iced::{Size, Subscription, Task, window};

use crate::config::{Config, Geometry, Paths, RecentRepository, State};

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

/// The window icon, embedded so the binary stays self-contained.
///
/// Regenerated from `assets/icon.svg` by `cargo run -p xtask -- icons`.
const WINDOW_ICON: &[u8] = include_bytes!("../../../assets/generated/window-icon-256.png");

/// The Wayland `app_id` and X11 `WM_CLASS`.
///
/// Wayland compositors find an application's icon by matching this against an
/// installed `.desktop` file, so it has to stay identical to the filename of
/// `packaging/linux/com.youhide.hidegit.desktop`. It also matches the
/// `ProjectDirs` qualifier in `config.rs` and the macOS bundle identifier.
///
/// Linux-only because `PlatformSpecific` is a different struct on every
/// backend, and only the Linux one carries an application id.
#[cfg(target_os = "linux")]
const APPLICATION_ID: &str = "com.youhide.hidegit";

/// How often collected window geometry is written out.
///
/// Long enough that dragging a window edge costs one write rather than one per
/// frame; short enough that the most anyone loses to a kill is a few seconds of
/// resizing. The recents list does not wait for this — it is written as it
/// changes, because losing which repositories you had open is the part that
/// would actually be noticed.
const FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// The application, plus the state only the binary is responsible for.
struct Shell {
    ui: Hidegit,
    /// The commit graphs as last drawn, which are the view's and not `ui`'s.
    graphs: Graphs,
    keeper: Keeper,
    /// The native menu bar, once the window exists to hang it from.
    ///
    /// Held because dropping it takes the menu off the screen, and because its
    /// items are what get greyed out as what hideGit can do changes.
    #[cfg(target_os = "macos")]
    menu: Option<menu::Bar>,
}

#[derive(Debug, Clone)]
enum ShellMessage {
    /// The update check answered: a newer release, or nothing.
    UpdateChecked(Option<hidegit_forge::update::Update>),
    Ui(Message),
    Resized(Size),
    Moved(iced::Point),
    /// The periodic write of anything that has been collected since the last.
    Flush,
    /// The window exists, which is what makes it safe to build a menu: a menu
    /// bar is attached to `NSApp`, and `NSApp` is the event loop's.
    ///
    /// macOS only, along with everything else about the menu — there is nothing
    /// to build on the platforms that do not get one, so there is nothing to
    /// wait for either.
    #[cfg(target_os = "macos")]
    WindowOpened,
    /// A menu item was chosen, by the id it carries — which is the id the
    /// command palette and `[shortcuts]` already use.
    #[cfg(target_os = "macos")]
    MenuChosen(String),
    CloseRequested,
}

fn main() -> iced::Result {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("HIDEGIT_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("hidegit=info,warn")),
        )
        .init();

    let initial = match parse_arguments() {
        Arguments::Run(path) => path,
        Arguments::Exit(message) => {
            println!("{message}");
            return Ok(());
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

    // Settled here, so that having no usable `git` is an actionable message
    // rather than a mystery failure the first time someone pushes.
    let mut git = hidegit_ui::git::Choice {
        preference: hidegit_ui::git::preference(&config.tools.git),
        reserve: std::env::current_exe()
            .ok()
            .and_then(|hidegit| program::beside(&hidegit)),
        used: None,
    };
    match choose_git(git.preference, git.reserve.as_deref()) {
        Ok(found) => git.used = Some(found),
        Err(error) => {
            report_missing_git(&error);
            return Ok(());
        }
    }

    let state: State = paths
        .as_ref()
        .map(|p| config::load(&p.state))
        .unwrap_or_default();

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
    let session = Session {
        git,
        recents: state.recents.into_iter().map(|r| r.path).collect(),
        geometry: geometry.clone(),
        announced_panic: state.announced_panic,
        unannounced_panic: unannounced,
        announced_update: state.announced_update,
        last_update_check: state.last_update_check,
        panes: state.panes,
    };

    #[cfg(feature = "gpui")]
    if std::env::var_os("HIDEGIT_UI").is_some_and(|ui| ui == "gpui") {
        let (app, task) = application(
            initial,
            paths.as_ref(),
            &config,
            session.recents.clone(),
            session.panes,
            session.unannounced_panic.as_deref(),
            session.git.clone(),
        );
        let keeper = Box::new(Keeper::new(paths, config, session));
        let place = Placement {
            width: geometry.width,
            height: geometry.height,
            origin: geometry.x.zip(geometry.y),
            display: geometry.display.clone(),
        };
        hidegit_gpui::run(app, task, place, keeper);
        return Ok(());
    }

    // `mut` is only used on Linux; see the cfg block below.
    #[allow(unused_mut)]
    let mut window_settings = window::Settings {
        size: Size::new(geometry.width, geometry.height),
        position: match (geometry.x, geometry.y) {
            (Some(x), Some(y)) => window::Position::Specific(iced::Point::new(x, y)),
            _ => window::Position::Centered,
        },
        min_size: Some(Size::new(900.0, 560.0)),
        icon: window_icon(),
        ..window::Settings::default()
    };

    #[cfg(target_os = "linux")]
    {
        window_settings.platform_specific.application_id = APPLICATION_ID.to_owned();
    }

    iced::application(
        move || {
            boot(
                initial.clone(),
                paths.clone(),
                config.clone(),
                session.clone(),
            )
        },
        update,
        view,
    )
    .title(|shell: &Shell| shell.ui.title())
    .theme(|shell: &Shell| adapter::theme(&shell.ui))
    .subscription(subscription)
    .window(window_settings)
    // Closing is intercepted so the window geometry is written first.
    .exit_on_close_request(false)
    .run()
}

/// Decodes the embedded icon into something the window system will take.
///
/// Only Windows and X11 act on this. macOS has no per-window icon at all — it
/// reads the Dock icon from the `.app` bundle — and Wayland matches the
/// window's `app_id` against an installed `.desktop` file instead. Both of
/// those live in `packaging/`.
///
/// Never fatal: an icon is not worth refusing to start over.
fn window_icon() -> Option<window::Icon> {
    fn decode() -> Result<window::Icon, Box<dyn std::error::Error>> {
        // png 0.18 wants `BufRead + Seek`, which a bare `&[u8]` is not.
        let mut reader = png::Decoder::new(std::io::Cursor::new(WINDOW_ICON)).read_info()?;
        let capacity = reader
            .output_buffer_size()
            .ok_or("icon is too large to decode")?;

        let mut rgba = vec![0; capacity];
        let info = reader.next_frame(&mut rgba)?;

        if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
            return Err(format!(
                "expected 8-bit RGBA, got {:?} at {:?}",
                info.color_type, info.bit_depth
            )
            .into());
        }

        rgba.truncate(info.buffer_size());
        Ok(window::icon::from_rgba(rgba, info.width, info.height)?)
    }

    match decode() {
        Ok(icon) => Some(icon),
        Err(error) => {
            tracing::warn!("could not decode the window icon: {error}");
            None
        }
    }
}

/// The wall clock in seconds, for the once-a-day rule.
fn now_seconds() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// What the last session left behind, read from `state.toml` before the window
/// exists.
///
/// One value rather than six arguments: they are all the same thing — what was
/// true when hideGit was last closed — and threading them separately made `boot`
/// a list nobody could read.
#[derive(Debug, Clone, Default)]
struct Session {
    /// The `git` that was settled on before there was a window.
    git: hidegit_ui::git::Choice,
    recents: Vec<PathBuf>,
    geometry: Geometry,
    /// The panic report the user was already told about.
    announced_panic: Option<String>,
    /// A newer one, which they have not been told about yet.
    unannounced_panic: Option<String>,
    announced_update: Option<String>,
    last_update_check: Option<i64>,
    /// Where the dividers between the panes were left.
    panes: config::Panes,
}

/// The application as it starts, whichever interface is about to show it.
fn application(
    initial: Vec<PathBuf>,
    paths: Option<&Paths>,
    config: &Config,
    recents: Vec<PathBuf>,
    panes: config::Panes,
    unannounced_panic: Option<&str>,
    git: hidegit_ui::git::Choice,
) -> (Hidegit, hidegit_ui::Task<Message>) {
    // Off disk once, here, rather than every time the panel is opened: a theme
    // is a file somebody wrote, not something that changes while hideGit runs.
    let custom = match paths {
        Some(paths) => hidegit_ui::theme::Theme::load_dir(&paths.themes),
        None => hidegit_ui::theme::Custom::default(),
    };

    // From the environment, the way every other application on the machine
    // decides: `LC_ALL`, `LC_MESSAGES`, `LANG`. There is no setting for it —
    // an application that disagrees with the system about its own language is
    // a bug report nobody can reproduce.
    let text = match paths {
        Some(paths) => {
            hidegit_ui::i18n::Catalogue::load(&paths.locales, &hidegit_ui::i18n::from_environment())
        }
        // No config directory means nowhere to *put* a translation, not that
        // the machine's language stopped mattering: the ones hideGit ships are
        // compiled in and need no directory at all.
        None => hidegit_ui::i18n::Catalogue::for_locale(&hidegit_ui::i18n::from_environment()),
    };

    let keymap = hidegit_ui::keymap::Keymap::parse(
        config
            .shortcuts
            .iter()
            .map(|(action, chord)| (action.as_str(), chord.as_str())),
    );

    let (mut ui, task) = Hidegit::new(
        initial,
        recents,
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

    // Set here rather than passed through `Hidegit::new`: the interface only
    // shows this one, and the shell is what acts on it.
    ui.app.remember_geometry = config.window.remember_geometry;
    ui.app.git = git;
    ui.app.tools = hidegit_ui::tools::Chosen {
        editor: config.tools.editor.clone(),
        terminal: config.tools.terminal.clone(),
    };
    // Clamped on the way in by `Layout::restore`, so a hand-edited file cannot
    // open hideGit with a sidebar wider than the window.
    ui.app.layout = panes.into();
    ui.app.panic_reports = config.diagnostics.panic_reports;
    ui.app.check_for_updates = config.diagnostics.check_for_updates;

    // Said once, on the start after it happened, and named so it can be found.
    // hideGit survives most panics, so this is deliberately not "hideGit
    // crashed" — the window may well have stayed open and shown a toast.
    if let Some(path) = unannounced_panic {
        ui.app.toast(&hidegit_ui::message::UiError::new(
            ui.app.text.get("toast.panic.title"),
            ui.app.text.fill("toast.panic.body", &[("path", &path)]),
        ));
    }

    (ui, task)
}

fn boot(
    initial: Vec<PathBuf>,
    paths: Option<Paths>,
    config: Config,
    session: Session,
) -> (Shell, Task<ShellMessage>) {
    let (ui, task) = application(
        initial,
        paths.as_ref(),
        &config,
        session.recents.clone(),
        session.panes,
        session.unannounced_panic.as_deref(),
        session.git.clone(),
    );

    // At most once a day, and never when it is off. Off the UI thread like
    // everything else that touches a network.
    let check = if hidegit_forge::update::due(
        config.diagnostics.check_for_updates,
        session.last_update_check,
        now_seconds(),
    ) {
        Task::perform(
            async {
                hidegit_forge::update::check(
                    "https://api.github.com",
                    hidegit_forge::update::REPOSITORY,
                    env!("CARGO_PKG_VERSION"),
                )
                .await
            },
            |outcome| match outcome {
                Ok(update) => ShellMessage::UpdateChecked(update),
                Err(error) => {
                    // Logged and forgotten. Nothing is wrong and there is
                    // nothing anybody can do, so a toast would be noise.
                    tracing::debug!(%error, "the update check found nothing out");
                    ShellMessage::UpdateChecked(None)
                }
            },
        )
    } else {
        Task::none()
    };

    (
        Shell {
            ui,
            graphs: Graphs::default(),
            keeper: Keeper::new(paths, config, session),
            #[cfg(target_os = "macos")]
            menu: None,
        },
        Task::batch([adapter::task(task).map(ShellMessage::Ui), check]),
    )
}

fn update(shell: &mut Shell, message: ShellMessage) -> Task<ShellMessage> {
    match message {
        ShellMessage::Ui(message) => {
            shell.keeper.notice(&message);
            let task = adapter::task(shell.ui.update(message)).map(ShellMessage::Ui);
            shell.keeper.keep(&mut shell.ui.app);

            // After every message rather than after a list of the ones that
            // could matter: it is a handful of boolean writes against items
            // already in memory, and a list of "what might have changed this"
            // goes stale the first time a command is added.
            #[cfg(target_os = "macos")]
            if let Some(menu) = &shell.menu {
                menu.sync(shell.ui.app.active);
            }

            task
        }

        ShellMessage::Resized(size) => {
            shell.keeper.geometry.width = size.width;
            shell.keeper.geometry.height = size.height;
            shell.keeper.unsaved_geometry = true;
            Task::none()
        }

        ShellMessage::Moved(position) => {
            shell.keeper.geometry.x = Some(position.x);
            shell.keeper.geometry.y = Some(position.y);
            shell.keeper.unsaved_geometry = true;
            Task::none()
        }

        ShellMessage::UpdateChecked(update) => {
            // Recorded whatever the answer was, so a run that found nothing
            // still counts as having asked today.
            shell.keeper.last_update_check = Some(now_seconds());

            if let Some(update) = update
                && shell.keeper.announced_update.as_deref() != Some(update.tag.as_str())
            {
                let app = &mut shell.ui.app;
                app.toast(&hidegit_ui::message::UiError::new(
                    app.text
                        .fill("toast.update.title", &[("version", &update.tag)]),
                    app.text.fill(
                        "toast.update.body",
                        &[
                            ("current", &env!("CARGO_PKG_VERSION")),
                            ("url", &update.url),
                        ],
                    ),
                ));
                shell.keeper.announced_update = Some(update.tag);
            }

            // Written now rather than at exit: a check that ran and was then
            // lost to a kill would run again on the next start.
            shell.keeper.persist(&shell.ui.app);
            Task::none()
        }

        ShellMessage::Flush => {
            if shell.keeper.unsaved_geometry {
                shell.keeper.persist(&shell.ui.app);
            }
            Task::none()
        }

        #[cfg(target_os = "macos")]
        ShellMessage::WindowOpened => {
            // Built here rather than at boot: a menu bar is attached to
            // `NSApp`, which the event loop owns and which does not exist until
            // it has opened something. `update` runs on the main thread, which
            // is the other half of what attaching one requires.
            #[cfg(target_os = "macos")]
            {
                let keymap = std::sync::Arc::clone(&shell.ui.app.keymap);
                let app = &shell.ui.app;
                match menu::Bar::install(&keymap, &app.text, app.active) {
                    Ok(bar) => shell.menu = Some(bar),
                    // Never fatal. Losing the menu bar costs discoverability;
                    // refusing to run costs everything.
                    Err(error) => tracing::warn!(%error, "the menu bar was not built"),
                }
            }
            Task::none()
        }

        #[cfg(target_os = "macos")]
        ShellMessage::MenuChosen(id) => {
            // The menu carries command ids, not actions, so what a menu item
            // does is whatever the command palette would have done — including
            // nothing, for a repository command with no repository open.
            match hidegit_ui::menus::message(&id, shell.ui.app.active) {
                Some(message) => update(shell, ShellMessage::Ui(message)),
                None => Task::none(),
            }
        }

        ShellMessage::CloseRequested => {
            shell.keeper.persist(&shell.ui.app);
            iced::exit()
        }
    }
}

/// What outlives the session, written down as it changes.
///
/// Whichever interface is up tells it about every message, before and after the
/// message is acted on.
struct Keeper {
    /// `None` when the platform offers no config directory. hideGit still runs; it
    /// just forgets.
    paths: Option<Paths>,
    config: Config,
    geometry: Geometry,
    /// Window geometry has moved since it was last written.
    ///
    /// Resize events arrive per frame while a window is being dragged, so they
    /// are collected here and flushed on a timer rather than writing a file for
    /// each one. The recents list is not batched: it changes at most once per
    /// repository opened, and it is the half worth not losing.
    unsaved_geometry: bool,
    /// The last panic report the user was told about, written back out so the
    /// notice does not repeat on every start.
    announced_panic: Option<String>,
    /// The release the user was last told about, for the same reason.
    announced_update: Option<String>,
    /// When the update check last ran.
    last_update_check: Option<i64>,
    /// What the message being acted on touches.
    settings: bool,
    state: bool,
}

impl Keeper {
    fn new(paths: Option<Paths>, config: Config, session: Session) -> Self {
        Self {
            paths,
            config,
            geometry: session.geometry,
            unsaved_geometry: false,
            // The one just announced, or the one from before if there was
            // nothing new to say.
            announced_panic: session.unannounced_panic.or(session.announced_panic),
            announced_update: session.announced_update,
            last_update_check: session.last_update_check,
            settings: false,
            state: false,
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
                | Message::PanicReportsToggled
                | Message::UpdateCheckToggled
                | Message::ToolChosen(..)
                | Message::GitChosen(_)
        );
        // Opening a repository is what changes the recents list, and it is
        // the only thing that does. Written at once rather than at exit,
        // because there are ordinary ways to quit that never reach an exit
        // handler — Cmd+Q on macOS closes the window without ever emitting
        // `CloseRequested`, and a kill or a panic reaches nothing at all.
        self.state |= matches!(message, Message::RepositoryOpened(_));
        // Written when a drag ends rather than while it runs: the same
        // reason the window's own geometry is not written per frame, and
        // here it is one file write instead of one per pointer movement.
        self.state |= matches!(
            message,
            Message::Layout(
                LayoutMessage::Released
                    | LayoutMessage::Reset(_)
                    | LayoutMessage::HistoryWidened(_)
            ) | Message::Repo(
                _,
                RepoMessage::Layout(LayoutMessage::Released | LayoutMessage::Reset(_))
            )
        );
    }

    /// Writes what the message changed, and tells the settings whether it could.
    fn keep(&mut self, app: &mut App) {
        if std::mem::take(&mut self.settings) {
            self.config.theme.name = app.theme_name().to_owned();
            self.config.alerts = app.alerts.clone();
            self.config.window.remember_geometry = app.remember_geometry;
            self.config.tools.editor = app.tools.editor.clone();
            self.config.tools.terminal = app.tools.terminal.clone();
            self.config.tools.git = hidegit_ui::git::name(app.git.preference).to_owned();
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
                        remember_geometry: self.config.window.remember_geometry,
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
    }

    /// Writes what should survive a restart. Never fatal: losing a window position
    /// is not worth refusing to quit over.
    ///
    /// Called as things change rather than only on the way out. Quitting does not
    /// reliably run anything: on macOS, Cmd+Q closes the window without emitting
    /// `CloseRequested` at all, so an exit-only write loses the session for the
    /// most ordinary quit there is.
    fn persist(&mut self, app: &App) {
        // Cleared first, and unconditionally: with nowhere to write, there is
        // nothing pending either, and leaving the flag set would have the timer
        // call this every five seconds for the life of the session.
        self.unsaved_geometry = false;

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
                .map(|path| RecentRepository { path: path.clone() })
                .collect(),
            announced_panic: self.announced_panic.clone(),
            panes: app.layout.into(),
            announced_update: self.announced_update.clone(),
            last_update_check: self.last_update_check,
        };

        config::save(&paths.state, &state);
    }
}

#[cfg(feature = "gpui")]
use hidegit_gpui::model::Placement;

#[cfg(feature = "gpui")]
impl hidegit_gpui::model::Keeper for Keeper {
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
}

fn view(shell: &Shell) -> iced::Element<'_, ShellMessage> {
    interface::view(&shell.ui, &shell.graphs).map(ShellMessage::Ui)
}

fn subscription(shell: &Shell) -> Subscription<ShellMessage> {
    Subscription::batch([
        adapter::subscription(&shell.ui).map(ShellMessage::Ui),
        window::resize_events().map(|(_, size)| ShellMessage::Resized(size)),
        // There is no `move_events()` to match `resize_events()`, so the moves
        // are filtered out of the full window stream. Without this the window
        // remembered its size and never its position: `x` and `y` were read at
        // startup and written back unchanged, so a window dragged to a second
        // monitor reopened where it was two sessions ago.
        window::events().filter_map(|(_, event)| match event {
            window::Event::Moved(position) => Some(ShellMessage::Moved(position)),
            _ => None,
        }),
        // The only timer in the application, and it exists because resize
        // events arrive per frame: collecting them and writing once is the
        // difference between one file write and one per frame of a drag.
        iced::time::every(FLUSH_INTERVAL).map(|_| ShellMessage::Flush),
        window::close_requests().map(|_| ShellMessage::CloseRequested),
        #[cfg(target_os = "macos")]
        window::open_events().map(|_| ShellMessage::WindowOpened),
        #[cfg(target_os = "macos")]
        menu_events(),
    ])
}

/// Menu clicks, forwarded from muda's own channel.
///
/// That channel is not a future, so one thread parks on it for the life of the
/// process and forwards what arrives. A timer polling it would be the
/// alternative, and a menu that answers in under a frame is worth more than a
/// wake-up every thirty milliseconds is worth avoiding — but neither is needed:
/// this wakes only when somebody chooses something.
#[cfg(target_os = "macos")]
fn menu_events() -> Subscription<ShellMessage> {
    use iced::futures::StreamExt;

    Subscription::run(|| {
        let (sender, receiver) = iced::futures::channel::mpsc::unbounded();

        std::thread::spawn(move || {
            while let Ok(event) = muda::MenuEvent::receiver().recv() {
                if sender.unbounded_send(event.id.0).is_err() {
                    break;
                }
            }
        });

        receiver.map(ShellMessage::MenuChosen)
    })
}

enum Arguments {
    /// The repositories to open, in the order given — one tab each.
    Run(Vec<PathBuf>),
    Exit(String),
}

fn parse_arguments() -> Arguments {
    let mut paths = Vec::new();

    for argument in std::env::args().skip(1) {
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
            other => paths.push(PathBuf::from(other)),
        }
    }

    Arguments::Run(paths)
}

/// Says what is wrong and what to do about it, on the terminal and in a dialog.
///
/// A GUI launched from a desktop icon has no terminal to print to, so the
/// message has to reach the user somewhere they will see it.
fn report_missing_git(error: &GitError) {
    let (title, body) = match error {
        GitError::GitTooOld { found, .. } => (
            "hideGit needs a newer git",
            format!(
                "Found git {found}, but hideGit needs {MINIMUM_GIT_VERSION} or newer.\n\n\
                 It reads repositories with gitoxide, but pushing, merging and rebasing run git, \
                 and the machine-readable formats hideGit parses are only stable from \
                 {MINIMUM_GIT_VERSION}."
            ),
        ),
        _ => (
            "hideGit needs git",
            format!(
                "No git was found on your PATH.\n\n\
                 hideGit reads repositories with gitoxide, but pushing, merging and rebasing run \
                 git, which also brings your credential helpers, hooks and configuration.\n\n\
                 Install git {MINIMUM_GIT_VERSION} or newer and start hideGit again."
            ),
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
mod tests {
    use super::*;

    /// `update` under its own name: the module has a `State` field called
    /// `update` in scope and reading `update(&mut shell, …)` twice over is
    /// worse than one alias.
    use super::update as update_shell;

    /// A shell with nowhere to write, which is all these need: what is under
    /// test is which events reach the geometry, not the file behind it.
    fn shell() -> Shell {
        Shell {
            ui: Hidegit::default(),
            graphs: Graphs::default(),
            keeper: Keeper::new(None, Config::default(), Session::default()),
            #[cfg(target_os = "macos")]
            menu: None,
        }
    }

    #[test]
    fn moving_the_window_records_where_it_went() {
        // Nothing wrote `x`/`y` before this: the values saved on exit were
        // whatever had been loaded at startup, echoed back. So "remember
        // geometry" remembered the size and reopened at the position from
        // whenever it was last set by hand — or centred, forever.
        let mut shell = shell();
        assert_eq!(
            shell.keeper.geometry.x, None,
            "a fresh geometry has no position"
        );

        let _ = update(
            &mut shell,
            ShellMessage::Moved(iced::Point::new(120.0, 80.0)),
        );

        assert_eq!(shell.keeper.geometry.x, Some(120.0));
        assert_eq!(shell.keeper.geometry.y, Some(80.0));
        assert!(shell.keeper.unsaved_geometry, "and it is owed a write");
    }

    #[test]
    fn resizing_records_the_size_without_touching_the_position() {
        let mut shell = shell();
        let _ = update(
            &mut shell,
            ShellMessage::Moved(iced::Point::new(10.0, 20.0)),
        );

        let _ = update(&mut shell, ShellMessage::Resized(Size::new(1000.0, 700.0)));

        assert_eq!(shell.keeper.geometry.width, 1000.0);
        assert_eq!(shell.keeper.geometry.height, 700.0);
        assert_eq!(
            shell.keeper.geometry.x,
            Some(10.0),
            "a resize is not a move"
        );
        assert_eq!(shell.keeper.geometry.y, Some(20.0));
    }

    #[test]
    fn a_flush_with_nowhere_to_write_still_stops_asking() {
        // Otherwise the timer would call `persist` every five seconds for the
        // life of a session that has no config directory.
        let mut shell = shell();
        let _ = update(&mut shell, ShellMessage::Moved(iced::Point::new(1.0, 2.0)));
        assert!(shell.keeper.unsaved_geometry);

        let _ = update(&mut shell, ShellMessage::Flush);

        assert!(!shell.keeper.unsaved_geometry);
    }

    #[test]
    fn turning_the_geometry_switch_off_stops_the_window_being_recorded() {
        // The point of the setting. Everything else about it is plumbing: the
        // switch is only worth having if `persist` writes the default rather
        // than wherever the window happens to be.
        let dir = tempfile::tempdir().unwrap();
        let mut shell = shell();
        shell.keeper.paths = Some(config::Paths {
            config: dir.path().join("config.toml"),
            state: dir.path().join("state.toml"),
            themes: dir.path().join("themes"),
            crashes: dir.path().join("crashes"),
            locales: dir.path().join("locales"),
        });

        let _ = update(
            &mut shell,
            ShellMessage::Moved(iced::Point::new(300.0, 200.0)),
        );
        let _ = update(&mut shell, ShellMessage::Flush);
        let recorded: State = config::load(&dir.path().join("state.toml"));
        assert_eq!(recorded.window.x, Some(300.0), "on, it is remembered");

        let _ = update(
            &mut shell,
            ShellMessage::Ui(Message::RememberGeometryToggled),
        );
        let _ = update(
            &mut shell,
            ShellMessage::Moved(iced::Point::new(400.0, 250.0)),
        );
        let _ = update(&mut shell, ShellMessage::Flush);

        let recorded: State = config::load(&dir.path().join("state.toml"));
        assert_eq!(
            recorded.window.x,
            Geometry::default().x,
            "off, the position is not written"
        );
    }

    #[test]
    fn the_geometry_switch_reaches_the_settings_file() {
        // The interface holds it, the shell writes it: a toggle that flipped on
        // screen and never reached `config.toml` would be back on at restart.
        let dir = tempfile::tempdir().unwrap();
        let mut shell = shell();
        shell.keeper.paths = Some(config::Paths {
            config: dir.path().join("config.toml"),
            state: dir.path().join("state.toml"),
            themes: dir.path().join("themes"),
            crashes: dir.path().join("crashes"),
            locales: dir.path().join("locales"),
        });

        let _ = update(
            &mut shell,
            ShellMessage::Ui(Message::RememberGeometryToggled),
        );

        assert_eq!(shell.ui.app.settings_error, None, "it was written");
        let reloaded: Config = config::load(&dir.path().join("config.toml"));
        assert!(!reloaded.window.remember_geometry);
    }

    #[test]
    fn an_available_update_is_said_once_and_never_installed() {
        let mut shell = shell();
        let update = hidegit_forge::update::Update {
            tag: "v9.9.9".to_owned(),
            url: "https://example.invalid/9".to_owned(),
        };

        let _ = update_shell(
            &mut shell,
            ShellMessage::UpdateChecked(Some(update.clone())),
        );

        let toast = shell.ui.app.toasts.first().expect("it was said");
        assert!(toast.summary.contains("v9.9.9"), "{:?}", toast.summary);
        assert!(
            toast.details.contains("does not install"),
            "the one thing to be clear about: {:?}",
            toast.details
        );
        assert_eq!(shell.keeper.announced_update.as_deref(), Some("v9.9.9"));

        // The same release again says nothing. Repeating on every start until
        // the update is installed teaches people to dismiss without reading.
        shell.ui.app.toasts.clear();
        let _ = update_shell(&mut shell, ShellMessage::UpdateChecked(Some(update)));
        assert!(shell.ui.app.toasts.is_empty());
    }

    #[test]
    fn a_check_that_found_nothing_still_counts_as_having_asked() {
        // Otherwise a run with no update available asks again on every start,
        // which is the once-a-day rule quietly not applying.
        let mut shell = shell();
        assert_eq!(shell.keeper.last_update_check, None);

        let _ = update_shell(&mut shell, ShellMessage::UpdateChecked(None));

        assert!(shell.keeper.last_update_check.is_some());
        assert!(shell.ui.app.toasts.is_empty(), "nothing to say");
    }

    #[test]
    fn when_the_check_last_ran_survives_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.toml");

        config::save(
            &path,
            &State {
                announced_update: Some("v9.9.9".to_owned()),
                last_update_check: Some(1_700_000_000),
                ..State::default()
            },
        );

        let loaded: State = config::load(&path);
        assert_eq!(loaded.announced_update.as_deref(), Some("v9.9.9"));
        assert_eq!(loaded.last_update_check, Some(1_700_000_000));
    }

    #[test]
    fn what_was_announced_survives_the_file() {
        // It is written back with the geometry and the recents, so the notice
        // is not repeated after a restart.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.toml");

        config::save(
            &path,
            &State {
                announced_panic: Some("/data/crashes/panic-20260816-120000.txt".to_owned()),
                ..State::default()
            },
        );

        let loaded: State = config::load(&path);
        assert_eq!(
            loaded.announced_panic.as_deref(),
            Some("/data/crashes/panic-20260816-120000.txt")
        );
    }

    #[test]
    fn toggling_panic_reports_reaches_the_settings_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut shell = shell();
        shell.keeper.paths = Some(config::Paths {
            config: dir.path().join("config.toml"),
            state: dir.path().join("state.toml"),
            themes: dir.path().join("themes"),
            crashes: dir.path().join("crashes"),
            locales: dir.path().join("locales"),
        });

        let _ = update(&mut shell, ShellMessage::Ui(Message::PanicReportsToggled));

        assert_eq!(shell.ui.app.settings_error, None, "it was written");
        let reloaded: Config = config::load(&dir.path().join("config.toml"));
        assert!(reloaded.diagnostics.panic_reports);
    }

    #[test]
    fn a_position_survives_the_file() {
        // The other half: recording it is useless if it does not round-trip.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.toml");

        let state = State {
            window: Geometry {
                width: 1200.0,
                height: 800.0,
                x: Some(64.0),
                y: Some(32.0),
                display: None,
            },
            ..State::default()
        };
        config::save(&path, &state);

        let loaded: State = config::load(&path);
        assert_eq!(loaded.window.x, Some(64.0));
        assert_eq!(loaded.window.y, Some(32.0));
        assert_eq!(loaded.window.sanitised().x, Some(64.0));
    }
}

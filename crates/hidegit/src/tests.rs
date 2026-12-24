//! What reaches the two files hideGit writes, and what it starts with.

use hidegit_app::updates::UpdateMessage;
use hidegit_forge::ForkShows;
use hidegit_forge::update::Update;
use hidegit_ui::model::Keeper as _;

use super::*;

/// The application with its files in a folder of its own.
struct Bench {
    app: Hidegit,
    keeper: Keeper,
    dir: tempfile::TempDir,
}

fn bench() -> Bench {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths {
        config: dir.path().join("config.toml"),
        state: dir.path().join("state.toml"),
        themes: dir.path().join("themes"),
        crashes: dir.path().join("crashes"),
        locales: dir.path().join("locales"),
    };
    Bench {
        app: Hidegit::default(),
        keeper: Keeper::new(Some(paths), Config::default(), Session::default()),
        dir,
    }
}

impl Bench {
    /// What the window does with a message.
    fn send(&mut self, message: Message) {
        self.keeper.notice(&message);
        let _ = self.app.update(message);
        self.keeper.keep(&mut self.app.app);
    }

    fn move_to(&mut self, x: f32, y: f32) {
        let to = Placement {
            width: 1000.0,
            height: 700.0,
            origin: Some((x, y)),
            display: Some("a display".to_owned()),
        };
        self.keeper.moved(to, &self.app.app);
    }

    fn state(&self) -> State {
        config::load(&self.dir.path().join("state.toml"))
    }

    fn config(&self) -> Config {
        config::load(&self.dir.path().join("config.toml"))
    }
}

#[test]
fn where_the_window_was_left_is_where_it_opens() {
    let mut bench = bench();
    bench.move_to(-300.0, 200.0);
    let window = bench.state().window.sanitised();
    assert_eq!((window.width, window.height), (1000.0, 700.0));
    assert_eq!((window.x, window.y), (Some(-300.0), Some(200.0)));
    assert_eq!(window.display.as_deref(), Some("a display"));
}

#[test]
fn less_motion_is_kept() {
    let mut bench = bench();
    assert!(!bench.config().window.reduce_motion);
    bench.send(Message::ReduceMotionToggled);
    assert!(bench.config().window.reduce_motion);
}

#[test]
fn whose_pull_requests_a_fork_shows_is_kept() {
    let mut bench = bench();
    let fork = hidegit_forge::RepoRef {
        host: "github.com".to_owned(),
        owner: "ana".to_owned(),
        name: "api.js".to_owned(),
    };
    bench.app.app.forks.choose(&fork, ForkShows::Own);
    bench.send(Message::ReduceMotionToggled);
    let file = || std::fs::read_to_string(bench.dir.path().join("config.toml")).unwrap();
    assert!(
        file().contains("[pull_requests.forks]\n\"ana/api.js\" = \"own\""),
        "{}",
        file()
    );
    assert!(!file().contains("[pull_requests]"), "{}", file());
    let forks = bench.config().pull_requests.forks;
    assert_eq!(forks.shows(&fork, Some("ana"), true), ForkShows::Own);
}

#[test]
fn turning_the_geometry_switch_off_stops_the_window_being_recorded() {
    let mut bench = bench();
    bench.move_to(300.0, 200.0);
    bench.send(Message::RememberGeometryToggled);
    assert!(!bench.config().window.remember_geometry);

    bench.move_to(400.0, 250.0);
    assert_eq!(bench.state().window.x, Geometry::default().x);
}

#[test]
fn a_setting_reaches_the_file_as_it_is_made() {
    let mut bench = bench();
    bench.send(Message::PanicReportsToggled);
    assert_eq!(bench.app.app.settings_error, None, "it was written");
    assert!(bench.config().diagnostics.panic_reports);
}

#[test]
fn with_nowhere_to_write_a_setting_says_so() {
    let mut bench = bench();
    bench.keeper.paths = None;
    bench.move_to(1.0, 2.0);
    bench.send(Message::PanicReportsToggled);
    assert!(bench.app.app.settings_error.is_some());
}

#[test]
fn an_update_that_was_dismissed_is_not_told_on_the_next_start() {
    let found = || {
        Message::from(UpdateMessage::Looked {
            asked: false,
            installed: None,
            found: Ok(Some(Update {
                tag: "v9.9.9".to_owned(),
                url: "https://example.invalid/9".to_owned(),
                package: None,
            })),
        })
    };
    let mut first = bench();
    first.send(found());
    let toast = first.app.app.toasts.first().expect("it was said").id;
    assert_eq!(first.state().announced_update, None, "nobody closed it");
    first.send(Message::ToastDismissed(toast));

    // The next start knows it from the file.
    let session = Session {
        announced_update: first.state().announced_update,
        ..Session::default()
    };
    let (mut app, _) = application(Vec::new(), None, &Config::default(), &session);
    let _ = app.update(found());
    assert!(app.app.toasts.is_empty());
}

#[test]
fn a_panic_report_is_announced_on_the_next_start_only() {
    let session = Session {
        unannounced_panic: Some("/data/crashes/panic-1.txt".to_owned()),
        ..Session::default()
    };
    let (app, _) = application(Vec::new(), None, &Config::default(), &session);
    let toast = app.app.toasts.first().expect("it was said");
    assert!(toast.advice.contains("panic-1.txt"));

    let mut bench = bench();
    let paths = bench.keeper.paths.take();
    bench.keeper = Keeper::new(paths, Config::default(), session);
    bench.move_to(0.0, 0.0);
    let announced = bench.state().announced_panic;
    assert_eq!(announced.as_deref(), Some("/data/crashes/panic-1.txt"));
}

#[test]
fn every_path_on_the_command_line_is_opened_and_an_option_answers_instead() {
    let parse = |line: &str| parse_arguments(line.split(' ').map(str::to_owned));
    let Arguments::Run(paths) = parse("one ../two") else {
        panic!("two paths are not a question");
    };
    // Neither is there, and on Windows they are from the root on all the same.
    let full = |path| hidegit_core::watch::full(Path::new(path));
    assert_eq!(paths, [full("one"), full("../two")]);
    let Arguments::Run(here) = parse(".") else {
        panic!("a path is not a question");
    };
    assert!(here[0].is_absolute(), "{here:?}");

    for (line, answer) in [
        ("one --version", env!("CARGO_PKG_VERSION")),
        ("--help", "USAGE"),
        ("--nonsense", "unknown option: --nonsense"),
    ] {
        let Arguments::Exit(said) = parse(line) else {
            panic!("{line} answers and leaves");
        };
        assert!(said.contains(answer), "{line}: {said}");
    }
}

#[test]
fn it_opens_where_it_was_left_unless_it_is_told_where() {
    let folder = tempfile::tempdir().expect("a folder");
    let here = |name: &str| {
        let path = folder.path().join(name);
        std::fs::create_dir(&path).expect("it is made");
        path
    };
    let (plain, last, told) = (here("plain"), here("last"), here("told"));
    let before = here("before");
    for repository in [&last, &before] {
        std::fs::write(repository.join(".git"), "gitdir: elsewhere").expect("a worktree");
    }
    let session = Session {
        recents: vec![folder.path().join("gone"), plain, last.clone(), before],
        ..Session::default()
    };
    let opening = |initial| {
        let (app, _) = application(initial, None, &Config::default(), &session);
        let paths = app.app.opening.iter().map(|opening| opening.path.clone());
        paths.collect::<Vec<_>>()
    };
    assert_eq!(opening(Vec::new()), std::slice::from_ref(&last));
    assert_eq!(opening(vec![told.clone()]), [told]);

    // The last start ended in it.
    let session = Session {
        crashed_opening: vec![last.clone()],
        ..session
    };
    let (app, _) = application(Vec::new(), None, &Config::default(), &session);
    assert!(app.app.opening.is_empty());
    let toast = app.app.toasts.first().expect("it is said");
    assert!(toast.summary.contains(&last.display().to_string()));
    let (app, _) = application(vec![last], None, &Config::default(), &session);
    assert_eq!(app.app.opening.len(), 1, "asked for by name");
}

#[test]
fn what_is_opening_is_written_down_until_it_has_been_open_for_a_moment() {
    let mut bench = bench();
    // Only whether it is there: while it is locked, Windows lets nobody read it.
    let left = |bench: &Bench| bench.dir.path().join("being-opened.txt").exists();
    bench.keeper.mark = Some(Mark::in_folder(bench.dir.path()));
    bench.send(Message::OpenRepository("/slow".into()));
    assert!(left(&bench));
    let id = bench.app.app.opening[0].id;
    bench.send(Message::OpeningFinished(id));
    assert!(left(&bench), "it may still fail to draw");
    bench.send(Message::OpeningProven(id));
    assert!(!left(&bench));

    bench.send(Message::OpenRepository("/another".into()));
    assert!(left(&bench));
    bench.keeper.ended();
    assert!(!left(&bench), "it was asked to end");
}

/// Written at once, or it would be back the next time.
#[test]
fn a_workspace_taken_off_the_list_stays_off_it() {
    let mut bench = bench();
    for path in ["/work/api", "/work", "/notes"] {
        bench.app.app.recents.push(path.into());
    }
    let members = vec!["/work/api".into()];
    let workspace = hidegit_app::workspaces::Workspace::new("/work".into(), members);
    bench.app.app.workspaces.push(workspace);
    bench.send(WorkspaceMessage::Forgotten("/work".into()).into());
    let recents = bench.state().recents.into_iter().map(|recent| recent.path);
    assert_eq!(recents.collect::<Vec<_>>(), [PathBuf::from("/notes")]);
}

/// None of the others were written, and neither was anything else in the file.
#[cfg(unix)]
#[test]
fn a_repository_with_a_name_that_is_no_text_keeps_no_other_from_the_list() {
    use std::os::unix::ffi::OsStrExt as _;
    let mut bench = bench();
    let odd = std::ffi::OsStr::from_bytes(b"/work/\xff").into();
    bench.app.app.recents = [odd, "/notes".into()].into();
    bench.keeper.persist(&bench.app.app);
    let recents = bench.state().recents.into_iter().map(|recent| recent.path);
    assert_eq!(recents.collect::<Vec<_>>(), [PathBuf::from("/notes")]);
}

/// Without it Windows opens a terminal behind the window. A build of the tests is not one
/// that has it, so what is written is what can be asked.
#[test]
fn it_is_a_program_with_windows_on_windows() {
    let windowed =
        r#"#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]"#;
    assert!(include_str!("main.rs").contains(windowed));
}

#[test]
fn a_repository_that_is_named_from_here_is_opened_by_its_whole_path() {
    let given = [".", "src"].map(str::to_owned);
    let Arguments::Run(paths) = parse_arguments(given.into_iter()) else {
        panic!("there is something to open");
    };
    let here = hidegit_core::watch::full(&std::env::current_dir().unwrap());
    assert_eq!(paths, [here.clone(), here.join("src")]);
}

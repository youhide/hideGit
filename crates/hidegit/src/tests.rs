//! What reaches the two files hideGit writes, and what it starts with.

use hidegit_forge::update::Update;
use hidegit_gpui::model::Keeper as _;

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
fn an_update_is_announced_once_and_never_installed() {
    let found = || {
        Message::UpdateChecked(Some(Box::new(Update {
            tag: "v9.9.9".to_owned(),
            url: "https://example.invalid/9".to_owned(),
        })))
    };
    let mut first = bench();
    first.send(found());
    let toast = first.app.app.toasts.first().expect("it was said");
    assert!(toast.details.contains("does not install"));

    // The next start knows it from the file.
    let state = first.state();
    let session = Session {
        announced_update: state.announced_update,
        last_update_check: state.last_update_check,
        ..Session::default()
    };
    let (mut app, _) = application(Vec::new(), None, &Config::default(), &session);
    let _ = app.update(found());
    assert!(app.app.toasts.is_empty());
}

#[test]
fn a_check_that_found_nothing_still_counts_as_having_asked() {
    let mut bench = bench();
    bench.send(Message::UpdateChecked(None));
    assert!(bench.state().last_update_check.is_some());
    assert!(bench.app.app.toasts.is_empty(), "nothing to say");
}

#[test]
fn a_panic_report_is_announced_on_the_next_start_only() {
    let session = Session {
        unannounced_panic: Some("/data/crashes/panic-1.txt".to_owned()),
        ..Session::default()
    };
    let (app, _) = application(Vec::new(), None, &Config::default(), &session);
    let toast = app.app.toasts.first().expect("it was said");
    assert!(toast.details.contains("panic-1.txt"));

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
    assert_eq!(paths, [PathBuf::from("one"), PathBuf::from("../two")]);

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

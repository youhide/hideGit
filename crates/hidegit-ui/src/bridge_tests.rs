//! The application running inside GPUI: real streams on tokio, a fake repository,
//! and a window nobody can see.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, TestAppContext, VisualTestContext, Window, div, point,
    px, size,
};
use hidegit_app::fixtures::{app_with, app_with_tabs, commits, dirty, opened};
use hidegit_app::keymap::Keymap;
use hidegit_app::layout::Split;
use hidegit_app::message::{LayoutMessage, StatusLoad};
use hidegit_app::running::Running;
use hidegit_app::state::{DetailPane, SEARCH_FIELD_ID, Section, Selection, StagingRow};
use hidegit_app::{Hidegit, Message, RepoMessage, Task, shortcuts};
use hidegit_core::FakeBackend;
use hidegit_core::backend::{GitBackend, WriteCall};
use hidegit_core::model::Diff;

use crate::text_field::TextField;
use crate::{Model, keys};

/// A window with the model in it and, where a view would draw one, a text field.
struct Host {
    model: Entity<Model>,
    focus: FocusHandle,
    field: Option<(&'static str, FocusHandle)>,
    drawn: Option<gpui::AnyView>,
}

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((name, handle)) = &self.field {
            self.model
                .update(cx, |model, cx| model.field(name, handle, window, cx));
        }
        let field = match (&self.drawn, &self.field) {
            (Some(view), _) => Some(div().child(view.clone())),
            (None, Some((_, handle))) => Some(div().track_focus(handle)),
            (None, None) => None,
        };
        keys::shell(&self.model, &self.focus, |_, _, _| false, |_, _, _| {}).children(field)
    }
}

type Opened<'a> = (Entity<Host>, &'a mut VisualTestContext);

fn window<'a>(
    cx: &'a mut TestAppContext,
    make: impl FnOnce(&mut Window, &mut Context<Model>) -> Model + 'static,
) -> Opened<'a> {
    // tokio's threads are not the test scheduler's, so waiting for one is not the
    // deadlock it would otherwise be.
    cx.executor().allow_parking();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let model = cx.new(|cx| make(window, cx));
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Host {
            model,
            focus,
            field: None,
            drawn: None,
        }
    });
    cx.update(|_, cx| keys::bind(&Keymap::default(), cx));
    (view, cx)
}

fn live(cx: &mut TestAppContext, state: Hidegit) -> Opened<'_> {
    window(cx, |window, cx| {
        Model::new(state, Task::none(), window, cx).expect("tokio starts")
    })
}

fn fixed(cx: &mut TestAppContext, state: Hidegit) -> Opened<'_> {
    window(cx, |_, cx| Model::fixed(state, cx))
}

/// Waits for something that happens on another thread.
fn until(
    view: &Entity<Host>,
    cx: &mut VisualTestContext,
    what: &str,
    is_so: impl Fn(&Model) -> bool,
) {
    let give_up = Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if view.read_with(cx, |view, cx| is_so(view.model.read(cx))) {
            return;
        }
        assert!(Instant::now() < give_up, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn send(view: &Entity<Host>, cx: &mut VisualTestContext, message: Message) {
    let model = view.read_with(cx, |view, _| view.model.clone());
    cx.update(|window, cx| model.update(cx, |model, cx| model.send(message, window, cx)));
    cx.run_until_parked();
}

fn sent(view: &Entity<Host>, cx: &mut VisualTestContext) -> Vec<Message> {
    view.read_with(cx, |view, cx| view.model.read(cx).sent().to_vec())
}

fn on_repo(message: RepoMessage) -> Message {
    Message::Repo(0, message)
}

/// Looking at the working directory, with the unstaged file selected.
fn staging() -> (Hidegit, Arc<FakeBackend>) {
    let fake = Arc::new(
        FakeBackend::new()
            .with_commits(commits(3))
            .with_status(dirty()),
    );
    let mut repository = opened(3);
    repository.backend = Arc::clone(&fake) as Arc<dyn GitBackend>;

    let mut app = Hidegit::default();
    let load = StatusLoad {
        status: dirty(),
        staged: Diff::default(),
        unstaged: Diff::default(),
        ..StatusLoad::default()
    };
    let row = StagingRow {
        section: Section::Unstaged,
        index: 0,
    };
    for message in [
        Message::RepositoryOpened(Box::new(Ok(repository))),
        on_repo(RepoMessage::Selected(Selection::WorkingDirectory)),
        on_repo(RepoMessage::StatusLoaded(Box::new(Ok(load)))),
        on_repo(RepoMessage::StagingRowSelected(row)),
    ] {
        let _ = app.update(message);
    }
    (app, fake)
}

fn staged(fake: &FakeBackend) -> bool {
    let is_stage = |call: &WriteCall| matches!(call, WriteCall::Stage(_));
    fake.writes().iter().any(is_stage)
}

#[gpui::test]
fn work_done_on_another_thread_comes_back_as_state(cx: &mut TestAppContext) {
    let (view, cx) = live(cx, app_with(3));

    let id = commits(3)[1].id;
    let select = RepoMessage::Selected(Selection::Commit(id));
    send(&view, cx, on_repo(select));

    until(&view, cx, "the commit is read", |model| {
        let repo = model.state().app.active_repo().expect("one is open");
        !matches!(repo.detail, DetailPane::Loading)
    });
}

#[gpui::test]
fn what_the_application_asked_for_on_the_way_up_is_run(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, |window, cx| {
        let task = Task::done(Message::SettingsRequested);
        Model::new(Hidegit::default(), task, window, cx).expect("tokio starts")
    });

    until(&view, cx, "the settings open", |model| {
        model.state().app.settings_open
    });
}

#[gpui::test]
fn a_fixed_model_changes_its_state_and_does_nothing_else(cx: &mut TestAppContext) {
    let (app, fake) = staging();
    let (view, cx) = fixed(cx, app);

    let paths = vec![PathBuf::from("changed.txt")];
    send(&view, cx, on_repo(RepoMessage::StageRequested(paths)));
    send(&view, cx, Message::SettingsRequested);
    std::thread::sleep(Duration::from_millis(50));

    assert!(!staged(&fake), "nothing is carried out");
    assert!(matches!(
        sent(&view, cx).as_slice(),
        [
            Message::Repo(0, RepoMessage::StageRequested(_)),
            Message::SettingsRequested
        ]
    ));
    view.read_with(cx, |view, cx| {
        assert!(view.model.read(cx).state().app.settings_open);
    });
}

#[gpui::test]
fn closing_a_repository_stops_what_ran_for_it(cx: &mut TestAppContext) {
    let (view, cx) = live(cx, app_with_tabs(2));
    let watched = |view: &Entity<Host>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, cx| view.model.read(cx).watched())
    };
    assert_eq!(watched(&view, cx).len(), 2);

    send(&view, cx, Message::CloseRepository(1));

    let open = view.read_with(cx, |view, cx| {
        view.model.read(cx).state().app.repos[0].path.clone()
    });
    assert_eq!(watched(&view, cx), [open]);
}

#[gpui::test]
fn a_field_is_focused_when_it_appears_if_it_was_asked_for_before(cx: &mut TestAppContext) {
    let (view, cx) = live(cx, app_with(3));
    send(&view, cx, on_repo(RepoMessage::SearchRequested));
    until(
        &view,
        cx,
        "the request arrives",
        Model::is_waiting_for_a_field,
    );

    // The search is drawn a frame after it was asked for, and its field with it.
    let field = cx.update(|_, cx| cx.focus_handle());
    view.update(cx, |view, cx| {
        view.field = Some((SEARCH_FIELD_ID, field.clone()));
        cx.notify();
    });
    cx.run_until_parked();

    assert!(cx.update(|window, _| field.is_focused(window)));
}

#[gpui::test]
fn space_stages_a_file_and_not_while_somebody_is_typing(cx: &mut TestAppContext) {
    let (app, fake) = staging();
    let (view, cx) = live(cx, app);
    let field = cx.update(|_, cx| cx.focus_handle());
    view.update(cx, |view, cx| {
        view.field = Some(("a field", field.clone()));
        cx.notify();
    });
    cx.run_until_parked();

    cx.update(|window, cx| window.focus(&field, cx));
    cx.simulate_keystrokes("space");
    // Asked directly as well, because the key alone is stopped before it asks.
    send(&view, cx, on_repo(RepoMessage::StageToggleRequested));
    std::thread::sleep(Duration::from_millis(100));
    cx.run_until_parked();
    assert!(!staged(&fake), "the space belonged to the field");

    let focus = view.read_with(cx, |view, _| view.focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("space");
    until(&view, cx, "the file is staged", |_| staged(&fake));
}

#[gpui::test]
fn the_text_field_takes_letters_and_leaves_shortcuts(cx: &mut TestAppContext) {
    // hideGit's own field, whose bindings are deeper than these ones.
    let (view, cx) = fixed(cx, app_with(3));
    cx.update(|_, cx| crate::init(cx));
    let (field, handle) = cx.update(|window, cx| {
        cx.set_global(crate::Theme::for_appearance(cx.window_appearance()));
        let field = cx.new(|cx| TextField::new("Search", window, cx));
        let handle = field.focus_handle(cx);
        (field, handle)
    });
    view.update(cx, |view, cx| {
        view.field = Some((SEARCH_FIELD_ID, handle.clone()));
        view.drawn = Some(field.clone().into());
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.focus(&handle, cx));

    // `g`, `j` and Space are all shortcuts when nobody is typing.
    cx.simulate_input("g j");
    assert_eq!(
        field.read_with(cx, |field, _| field.text().to_string()),
        "g j"
    );
    assert!(sent(&view, cx).is_empty());

    cx.simulate_keystrokes("secondary-p");
    assert!(matches!(
        sent(&view, cx).as_slice(),
        [Message::PaletteRequested]
    ));
}

#[gpui::test]
fn a_folder_that_was_picked_is_opened(cx: &mut TestAppContext) {
    let (view, cx) = live(cx, Hidegit::default());
    cx.simulate_keystrokes("secondary-o");

    let give_up = Instant::now() + Duration::from_secs(10);
    while !cx.did_prompt_for_paths() {
        assert!(Instant::now() < give_up, "nobody asked for a folder");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files);
        Some(vec![PathBuf::from("/nowhere/at/all")])
    });

    // There is no repository there, and saying so proves the path went round.
    until(&view, cx, "the open fails", |model| {
        !model.state().app.toasts.is_empty()
    });
}

#[gpui::test]
fn copying_a_toast_puts_it_on_the_clipboard(cx: &mut TestAppContext) {
    let mut app = Hidegit::default();
    app.app.toast(&hidegit_app::message::UiError::new(
        "push rejected",
        "fetch first",
    ));
    let id = app.app.toasts[0].id;
    let (view, cx) = live(cx, app);

    send(&view, cx, Message::ToastCopied(id));

    let give_up = Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            assert_eq!(text, "push rejected\n\nfetch first");
            break;
        }
        assert!(Instant::now() < give_up, "nothing was copied");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui::test]
fn every_chord_in_the_reference_can_be_listened_for(cx: &mut TestAppContext) {
    let (_view, cx) = fixed(cx, app_with(3));

    let bound: Vec<String> = cx.update(|_, cx| {
        let bindings = cx.key_bindings();
        let bindings = bindings.borrow();
        bindings
            .bindings()
            .filter_map(|b| b.action().as_any().downcast_ref::<keys::Press>())
            .map(|press| press.0.to_string())
            .collect()
    });
    for chord in shortcuts::built_in_chords() {
        assert!(bound.iter().any(|b| b == chord), "{chord} is not bound");
    }
}

#[gpui::test]
fn a_chord_does_what_the_keymap_says(cx: &mut TestAppContext) {
    let mut app = app_with(3);
    let map = Keymap::parse([("push", "Cmd+U")]);
    app.app.keymap = Arc::new(map.clone());
    let (view, cx) = fixed(cx, app);
    cx.update(|_, cx| {
        cx.clear_key_bindings();
        keys::bind(&map, cx);
    });

    // The default was moved away, so it says nothing at all.
    cx.simulate_keystrokes("secondary-shift-u");
    assert!(sent(&view, cx).is_empty());

    cx.simulate_keystrokes("secondary-u secondary-p");
    assert!(matches!(
        sent(&view, cx).as_slice(),
        [
            Message::Repo(0, RepoMessage::PushRequested { .. }),
            Message::PaletteRequested
        ]
    ));
}

#[gpui::test]
fn a_chord_in_two_keys_completes_or_is_cancelled_by_any_other(cx: &mut TestAppContext) {
    let (view, cx) = fixed(cx, app_with(3));
    cx.simulate_keystrokes("g w");
    assert!(matches!(
        sent(&view, cx).as_slice(),
        [Message::ChordStarted('g'), Message::ChordResolved(_)]
    ));

    // One key with a meaning of its own and one with none: both only cancel.
    for (other, last) in [("j", 4), ("q", 6)] {
        cx.simulate_keystrokes(&format!("g {other}"));
        let sent = sent(&view, cx);
        assert_eq!(sent.len(), last, "after g {other}: {sent:?}");
        assert!(matches!(sent[last - 1], Message::ChordCancelled));
    }
}

#[gpui::test]
fn a_held_divider_follows_the_pointer_until_it_is_let_go(cx: &mut TestAppContext) {
    let (view, cx) = fixed(cx, app_with(3));
    let none = gpui::Modifiers::default();
    let left = gpui::MouseButton::Left;

    cx.simulate_mouse_move(point(px(200.), px(50.)), left, none);
    assert!(sent(&view, cx).is_empty(), "nothing is held yet");

    let grab = LayoutMessage::Grabbed(Split::Sidebar, 1200.0);
    send(&view, cx, Message::Layout(grab));
    cx.simulate_mouse_move(point(px(260.), px(50.)), left, none);
    cx.simulate_mouse_up(point(px(300.), px(50.)), left, none);
    cx.simulate_mouse_move(point(px(400.), px(50.)), left, none);

    let after: Vec<LayoutMessage> = sent(&view, cx)
        .into_iter()
        .skip(1)
        .map(|message| match message {
            Message::Layout(message) => message,
            other => panic!("not about the layout: {other:?}"),
        })
        .collect();
    assert!(
        matches!(
            after.as_slice(),
            [LayoutMessage::Dragged(260.0), LayoutMessage::Released]
        ),
        "got {after:?}"
    );
}

#[gpui::test]
fn the_application_hears_that_its_window_went_to_the_back(cx: &mut TestAppContext) {
    let (view, cx) = live(cx, app_with(3));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.deactivate_window();
    cx.run_until_parked();

    view.read_with(cx, |view, cx| {
        assert!(!view.model.read(cx).state().app.focused);
    });
}

impl Model {
    fn watched(&self) -> Vec<PathBuf> {
        self.running()
            .filter_map(|running| match running {
                Running::Watch(target) => Some(target.workdir.clone()),
                _ => None,
            })
            .collect()
    }
}

/// Remembers where it was told the window is.
#[derive(Clone, Default)]
struct Places(Arc<std::sync::Mutex<Vec<crate::model::Placement>>>);

impl crate::model::Keeper for Places {
    fn ended(&mut self) {}

    fn notice(&mut self, _: &Message) {}
    fn keep(&mut self, _: &mut hidegit_app::state::App) {}
    fn moved(&mut self, to: crate::model::Placement, _: &hidegit_app::state::App) {
        self.0.lock().unwrap().push(to);
    }
}

fn moved_window(cx: &mut TestAppContext) -> (Opened<'_>, Places) {
    let places = Places::default();
    let keeper = Box::new(places.clone());
    let (view, cx) = window(cx, move |window, cx| {
        Model::new(Hidegit::default(), Task::none(), window, cx)
            .expect("tokio starts")
            .kept_by(keeper)
    });
    cx.run_until_parked();
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    cx.simulate_resize(gpui::size(px(1100.), px(720.)));
    ((view, cx), places)
}

fn widths(places: &Places) -> Vec<f32> {
    let places = places.0.lock().unwrap();
    places.iter().map(|place| place.width).collect()
}

#[gpui::test]
fn where_the_window_stops_is_written_down_once(cx: &mut TestAppContext) {
    let ((_, cx), places) = moved_window(cx);
    assert!(widths(&places).is_empty(), "it is still moving");
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(widths(&places), [1100.]);
}

#[gpui::test]
fn a_window_closed_while_it_moves_is_written_down_too(cx: &mut TestAppContext) {
    let ((view, cx), places) = moved_window(cx);
    drop(view);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert_eq!(widths(&places), [1100.]);
}

#[gpui::test]
fn quitting_while_the_window_moves_writes_it_down(cx: &mut TestAppContext) {
    let ((_view, cx), places) = moved_window(cx);
    // Quitting frees `cx`, which is what GPUI calls it through. A clone outlives it.
    cx.cx.clone().quit();
    assert_eq!(widths(&places), [1100.]);
}

#[gpui::test]
fn a_click_on_a_notification_is_heard(cx: &mut TestAppContext) {
    let repository = hidegit_forge::RepoRef {
        host: "github.com".to_owned(),
        owner: "acme".to_owned(),
        name: "app".to_owned(),
    };
    let mut state = app_with_tabs(2);
    state.app.active = Some(0);
    state.app.repos[1].prs.repo = Some(repository.clone());
    let (clicked, clicks) = hidegit_forge::Clicks::told();
    state.app.clicks = Some(clicks);
    let (view, cx) = live(cx, state);
    // What is running is looked at again after each message, and this goes on.
    send(&view, cx, Message::SettingsDismissed);
    let subject = hidegit_forge::Subject::PullRequests(repository);
    clicked.send(subject).expect("somebody listens");
    until(&view, cx, "the repository is in front", |model| {
        model.state().app.active == Some(1)
    });
}

/// The settings are a window that draws from the model too, and GPUI takes the window that drew
/// last for the model's own.
#[gpui::test]
fn work_goes_on_in_its_window_after_another_was_there(cx: &mut TestAppContext) {
    struct Other(Entity<Model>);
    impl Render for Other {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let count = self.0.read(cx).state().app.repos.len();
            div().child(format!("{count}"))
        }
    }

    let mut state = app_with_tabs(2);
    state.app.active = Some(0);
    let repository = hidegit_forge::RepoRef {
        host: "github.com".to_owned(),
        owner: "acme".to_owned(),
        name: "app".to_owned(),
    };
    state.app.repos[1].prs.repo = Some(repository.clone());
    let (clicked, clicks) = hidegit_forge::Clicks::told();
    state.app.clicks = Some(clicks);
    let (view, cx) = live(cx, state);
    let model = view.read_with(cx, |view, _| view.model.clone());
    send(&view, cx, Message::SettingsDismissed);

    let other = cx.open_window(size(px(300.), px(300.)), |_, _| Other(model));
    cx.run_until_parked();
    other
        .update(cx, |_, window, _| window.remove_window())
        .expect("it is there");

    let subject = hidegit_forge::Subject::PullRequests(repository);
    clicked.send(subject).expect("somebody listens");
    until(&view, cx, "the repository is in front", |model| {
        model.state().app.active == Some(1)
    });
}

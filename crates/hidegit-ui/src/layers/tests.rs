//! The layers, driven by the keyboard and the pointer.

#[cfg(target_os = "linux")]
use gpui::{Decorations, Tiling};
use gpui::{Modifiers, Pixels, Point, TestAppContext, VisualTestContext, WindowAppearance};
use std::sync::mpsc::Receiver;

use hidegit_app::asking::Asking;
use hidegit_app::fixtures::commits;
use hidegit_app::keymap::Keymap;
use hidegit_app::message::UiError;
use hidegit_app::state::{CommandPalette, Confirmation, PromptField, Search, SignIn};
use hidegit_core::ask::{Answer, Question};
use hidegit_core::ops::{SearchField, SearchHit, SearchResults};
use hidegit_core::program::Preference;
use hidegit_forge::DeviceCode;

use hidegit_app::tools::Kind;

use super::*;
use crate::shell::Shell;
use crate::{keys, sample};

mod plan;

struct Bench<'a> {
    model: Entity<Model>,
    cx: &'a mut VisualTestContext,
}

fn bench(cx: &mut TestAppContext, state: Hidegit) -> Bench<'_> {
    cx.update(|cx| {
        crate::init(cx);
        keys::bind(&Keymap::default(), cx);
    });
    let model = cx.new(|cx| Model::fixed(state, cx));
    let (_, cx) = cx.add_window_view({
        let model = model.clone();
        |window, cx| Shell::new(model, window, cx)
    });
    cx.run_until_parked();
    Bench { model, cx }
}

impl Bench<'_> {
    fn send(&mut self, message: Message) {
        let model = self.model.clone();
        self.cx
            .update(|window, cx| model.update(cx, |model, cx| model.send(message, window, cx)));
        self.cx.run_until_parked();
    }

    fn keys(&mut self, keys: &str) {
        crate::press_keys(self.cx, keys);
    }

    fn at(&mut self, selector: &'static str) -> Point<Pixels> {
        self.cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} was not drawn"))
            .center()
    }

    fn click(&mut self, selector: &'static str) {
        let at = self.at(selector);
        self.cx.simulate_click(at, Modifiers::default());
        self.cx.run_until_parked();
    }

    fn drawn(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn app<T>(&mut self, read: impl FnOnce(&hidegit_app::state::App) -> T) -> T {
        self.model
            .read_with(self.cx, |model, _| read(&model.state().app))
    }

    /// Everything sent, without what drawing sends by itself.
    fn sent(&mut self) -> Vec<Message> {
        let sent = self
            .model
            .read_with(self.cx, |model, _| model.sent().to_vec());
        sent.into_iter()
            .filter(|message| !matches!(message, Message::Repo(_, RepoMessage::ViewportChanged(_))))
            .collect()
    }

    fn last(&mut self) -> Message {
        self.sent().pop().expect("nothing was sent")
    }
}

fn asking() -> Message {
    Message::PromptRequested(Box::new(Prompt {
        kind: PromptKind::AddRemote,
        title: "Add a remote".to_owned(),
        confirm_label: "Add".to_owned(),
        fields: vec![
            PromptField::new("Name", "origin"),
            PromptField::new("URL", "https://example.invalid/r.git"),
        ],
    }))
}

fn confirming() -> Hidegit {
    let mut state = sample::changed();
    state.app.confirming = Some(Confirmation {
        title: "Discard changes?".to_owned(),
        body: "Changes to README.md will be lost.".to_owned(),
        confirm_label: "Discard".to_owned(),
        action: Box::new(Message::ShortcutsRequested),
    });
    state
}

fn found(count: usize) -> Hidegit {
    let mut state = sample::history(100);
    let hits = commits(count).into_iter().map(|commit| SearchHit {
        commit,
        field: SearchField::Author,
    });
    state.app.repos[0].search = Some(Search {
        query: "ana".to_owned(),
        results: SearchResults {
            hits: hits.collect(),
            truncated: false,
        },
        ..Search::default()
    });
    state
}

#[gpui::test]
fn a_question_is_answered_by_enter_escape_or_its_buttons(cx: &mut TestAppContext) {
    let mut accepted = bench(cx, confirming());
    accepted.keys("enter");
    assert!(matches!(accepted.last(), Message::ConfirmationAccepted));
    assert!(!accepted.drawn("layer"));

    let mut dismissed = bench(cx, confirming());
    dismissed.keys("escape");
    assert!(matches!(dismissed.last(), Message::ConfirmationDismissed));

    let mut cancelled = bench(cx, confirming());
    cancelled.click("layer-cancel");
    assert!(matches!(cancelled.last(), Message::ConfirmationDismissed));

    let mut confirmed = bench(cx, confirming());
    confirmed.click("layer-confirm");
    assert!(matches!(confirmed.last(), Message::ConfirmationAccepted));
}

#[gpui::test]
fn enter_presses_the_button_that_has_the_keyboard(cx: &mut TestAppContext) {
    // One tab from the question is Cancel, and Enter there must not discard.
    let mut bench = bench(cx, confirming());
    bench.keys("tab enter");
    let sent = bench.sent();
    assert!(
        matches!(sent.as_slice(), [Message::ConfirmationDismissed]),
        "{sent:?}"
    );
}

#[gpui::test]
fn nothing_behind_a_question_is_reached(cx: &mut TestAppContext) {
    let mut bench = bench(cx, confirming());
    // Staging, a hunk, a push and another panel.
    bench.keys("space j secondary-shift-u secondary-p");
    // The switch between the column's views, and a press beside the card.
    let view = bench.at("view-1");
    bench.cx.simulate_click(view, Modifiers::default());
    bench.cx.run_until_parked();
    let sent = bench.sent();
    assert!(sent.is_empty(), "{sent:?}");
    assert!(bench.drawn("layer"));
}

#[gpui::test]
fn the_tab_key_stays_inside_a_layer(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.send(asking());
    // Two fields and Cancel: the button that goes ahead has nothing to add yet.
    for _ in 0..7 {
        bench.keys("tab");
        assert!(bench.in_layer(), "the keyboard left the prompt");
    }
    bench.keys("shift-tab");
    assert!(bench.in_layer());
}

#[gpui::test]
fn a_prompt_takes_what_is_typed_and_goes_ahead_when_it_is_complete(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.send(asking());
    bench.cx.simulate_input("j backup");
    // Something is missing still, so Enter goes on to it.
    bench.keys("enter");
    assert!(bench.app(|app| app.prompt.is_some()));
    bench.cx.simulate_input("https://example.invalid/b.git");
    let values = bench.app(|app| {
        let fields = &app.prompt.as_ref().expect("still up").fields;
        fields.iter().map(|f| f.value.clone()).collect::<Vec<_>>()
    });
    assert_eq!(values, ["j backup", "https://example.invalid/b.git"]);

    bench.keys("enter");
    assert!(matches!(bench.last(), Message::PromptAccepted));
    assert!(!bench.drawn("layer"));
}

#[gpui::test]
fn a_prompt_that_starts_with_an_answer_replaces_it_when_typed_over(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.send(Message::PromptRequested(Box::new(Prompt {
        kind: PromptKind::RenameBranch {
            from: "main".to_owned(),
        },
        title: "Rename main".to_owned(),
        confirm_label: "Rename".to_owned(),
        fields: vec![PromptField::prefilled("Name", "main")],
    })));
    bench.cx.simulate_input("trunk");
    let value = bench.app(|app| app.prompt.as_ref().unwrap().fields[0].value.clone());
    assert_eq!(value, "trunk");
}

#[gpui::test]
fn the_keyboard_goes_back_to_where_it_was(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let composer = bench.cx.debug_bounds("composer").expect("it is drawn");
    let subject = point(composer.center().x, composer.top() + px(24.));
    bench.cx.simulate_click(subject, Modifiers::default());
    bench.cx.simulate_input("half a mess");
    bench.keys("secondary-/");
    assert!(bench.drawn("shortcut-list"));
    bench.keys("escape");
    bench.cx.simulate_input("age");
    let subject = bench.app(|app| app.repos[0].draft.subject.clone());
    assert_eq!(subject, "half a message");
}

#[gpui::test]
fn the_palette_filters_moves_and_runs(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.keys("secondary-p");
    assert!(bench.drawn("command-fetch"));
    bench.cx.simulate_input("open");
    assert!(!bench.drawn("command-fetch"));
    bench.keys("down down up");
    assert_eq!(bench.app(|app| app.palette.as_ref().unwrap().selected), 1);
    bench.keys("enter");
    assert!(matches!(bench.last(), Message::PaletteAccepted));
    assert!(!bench.drawn("layer"));
}

#[gpui::test]
fn a_command_that_is_pressed_runs(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.keys("secondary-p");
    bench.cx.simulate_input("fetch");
    bench.click("command-fetch");
    assert!(matches!(
        bench.last(),
        Message::Repo(0, RepoMessage::FetchRequested)
    ));
    assert!(!bench.drawn("layer"));
}

#[gpui::test]
fn a_panel_closes_on_a_press_beside_it_and_not_on_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.send(Message::PaletteRequested);
    let card = bench.cx.debug_bounds("layer-card").unwrap();
    let none = Modifiers::default();
    bench
        .cx
        .simulate_click(card.origin + point(px(4.), px(4.)), none);
    assert!(bench.drawn("layer"));
    bench
        .cx
        .simulate_click(card.origin - point(px(20.), px(0.)), none);
    bench.cx.run_until_parked();
    assert!(!bench.drawn("layer"));
}

#[gpui::test]
fn the_chosen_command_is_kept_in_view(cx: &mut TestAppContext) {
    let mut state = sample::changed();
    state.app.palette = Some(CommandPalette::default());
    let mut bench = bench(cx, state);
    for _ in 0..20 {
        bench.keys("down");
    }
    let card = bench.cx.debug_bounds("layer-card").unwrap();
    let last = bench.cx.debug_bounds("command-connect").unwrap();
    assert!(last.bottom() <= card.bottom(), "{last:?} in {card:?}");
}

#[test]
fn a_list_that_goes_on_ends_in_half_a_row() {
    // A heading, two rows, a heading and one more: 130 high.
    let rows = || [true, false, true].into_iter();
    assert_eq!(ending_in_half(rows(), (30., 20.), 130.), None);
    assert_eq!(ending_in_half(rows(), (30., 20.), 129.), Some(115.));
    assert_eq!(ending_in_half(rows(), (30., 20.), 110.), Some(65.));
}

#[gpui::test]
fn a_panel_fits_in_a_small_window(cx: &mut TestAppContext) {
    for open in [
        Message::ShortcutsRequested,
        Message::PaletteRequested,
        Message::Repo(0, RepoMessage::SearchRequested),
    ] {
        let mut bench = bench(cx, found(30));
        if !matches!(open, Message::Repo(..)) {
            bench.send(Message::Repo(0, RepoMessage::SearchDismissed));
        }
        bench.cx.simulate_resize(gpui::size(px(900.), px(300.)));
        bench.send(open);
        let card = bench.cx.debug_bounds("layer-card").unwrap();
        assert!(card.bottom() <= px(300. - 16.), "{card:?}");
    }
}

/// As small as the window can be made.
const SMALLEST: (f32, f32) = (900., 560.);

/// Every layer that draws a card. A menu finds its own place.
const CARDS: [Layer; 12] = [
    Layer::Question,
    Layer::Confirmation,
    Layer::Prompt,
    Layer::Gather,
    Layer::CloneAll,
    Layer::BeginTask,
    Layer::CommitAll,
    Layer::Propose,
    Layer::Plan,
    Layer::Search,
    Layer::Palette,
    Layer::Shortcuts,
];

#[gpui::test]
fn every_layer_fits_in_the_smallest_window(cx: &mut TestAppContext) {
    let mut seen = Vec::new();
    for (name, state, _) in crate::screens::all() {
        let Some(layer) = Layer::top(&state).filter(|layer| CARDS.contains(layer)) else {
            continue;
        };
        seen.push(layer);
        let bench = bench(cx, state);
        bench
            .cx
            .simulate_resize(gpui::size(px(SMALLEST.0), px(SMALLEST.1)));
        bench.cx.run_until_parked();
        let card = bench.cx.debug_bounds("layer-card").unwrap();
        let room = px(16.)..=px(SMALLEST.1 - 16.);
        assert!(
            room.contains(&card.top()) && room.contains(&card.bottom()),
            "{name}: {card:?}"
        );
        for button in ["layer-cancel", "layer-close", "layer-confirm"] {
            if let Some(button) = bench.cx.debug_bounds(button) {
                assert!(button.bottom() < card.bottom(), "{name}: {button:?}");
            }
        }
    }
    for layer in CARDS {
        assert!(seen.contains(&layer), "no screen has {layer:?}");
    }
}

#[gpui::test]
fn a_found_commit_is_gone_to_by_keyboard_or_pointer(cx: &mut TestAppContext) {
    let ids: Vec<_> = commits(30).iter().map(|commit| commit.id).collect();
    let mut by_key = bench(cx, found(30));
    by_key.keys("down enter");
    // With tasks not run, stepping by nothing is what Enter comes to.
    assert!(matches!(
        by_key.last(),
        Message::Repo(0, RepoMessage::SearchStepped(0))
    ));
    let selected = by_key.app(|app| app.repos[0].search.as_ref().unwrap().selected);
    assert_eq!(selected, 1);

    let mut by_pointer = bench(cx, found(30));
    by_pointer.click("hit-2");
    assert!(matches!(
        by_pointer.last(),
        Message::Repo(0, RepoMessage::SearchAccepted(id)) if id == ids[2]
    ));
}

#[gpui::test]
fn the_pointer_and_the_arrows_move_one_mark(cx: &mut TestAppContext) {
    let none = Modifiers::default();
    let mut search = bench(cx, found(30));
    let place = search.at("hit-3");
    search.cx.simulate_mouse_move(place, None, none);
    search.cx.run_until_parked();
    search.keys("down");
    let selected = search.app(|app| app.repos[0].search.as_ref().unwrap().selected);
    assert_eq!(selected, 4);

    let mut palette = bench(cx, sample::changed());
    palette.keys("secondary-p");
    let place = palette.at("command-clone");
    palette.cx.simulate_mouse_move(place, None, none);
    palette.cx.run_until_parked();
    let selected = palette.app(|app| app.palette.as_ref().unwrap().selected);
    assert_eq!(selected, 1);
}

#[gpui::test]
fn what_is_typed_in_the_search_is_searched(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(100));
    bench.click("history-search");
    bench.cx.simulate_input("j g");
    let query = bench.app(|app| app.repos[0].search.as_ref().unwrap().query.clone());
    assert_eq!(query, "j g");
    bench.keys("escape");
    assert!(!bench.drawn("layer"));
}

#[gpui::test]
fn the_right_button_opens_what_can_be_done_to_a_commit_there(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(100));
    let commit = bench.at("commit-2");
    let right = gpui::MouseButton::Right;
    bench
        .cx
        .simulate_mouse_down(commit, right, Modifiers::default());
    bench
        .cx
        .simulate_mouse_up(commit, right, Modifiers::default());
    bench.cx.run_until_parked();
    let menu = bench.cx.debug_bounds("menu").expect("it opened");
    assert_eq!(menu.origin, commit);

    // The heading is the first line, and cannot be chosen. A branch there comes next.
    bench.keys("down down enter");
    let id = bench.app(|app| app.repos[0].graph.commits[2].id);
    let chosen = bench.last();
    assert!(
        matches!(&chosen, Message::SheetChosen(message)
            if matches!(**message, Message::Repo(0, RepoMessage::CherryPickRequested(at)) if at == id)),
        "{chosen:?}"
    );
    assert!(!bench.drawn("menu"));
}

#[gpui::test]
fn a_branch_dropped_on_another_opens_a_menu_that_escape_closes(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(100));
    bench.send(Message::Repo(
        0,
        RepoMessage::BranchDropped {
            source: "main".to_owned(),
            target: "feature/graph".to_owned(),
        },
    ));
    assert!(bench.drawn("menu"));
    bench.keys("escape");
    assert!(matches!(bench.last(), Message::SheetDismissed));
    assert!(!bench.drawn("menu"));
}

fn signed_out() -> Hidegit {
    let mut state = sample::changed();
    state.app.forge.no_keychain = false;
    state.app.forge.identity = None;
    state
}

/// Where the section of the account is.
const ACCOUNT: usize = 3;

#[gpui::test]
fn the_code_can_be_copied_and_given_up_in_the_settings(cx: &mut TestAppContext) {
    let mut state = signed_out();
    state.app.forge.sign_in = SignIn::Code(DeviceCode {
        user_code: "WDJB-MJHT".to_owned(),
        verification_uri: "https://example.invalid/device".to_owned(),
        expires_in: std::time::Duration::from_secs(900),
    });
    let mut bench = settings(cx, state, ACCOUNT);
    bench.click("device-copy");
    let copied = bench.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("WDJB-MJHT"));
    assert!(bench.drawn("device-copy-copied"), "and says so");
    bench.click("device-open");
    assert!(matches!(bench.last(), Message::OpenUrl(url) if url.ends_with("/device")));
    bench.click("device-back");
    assert!(matches!(bench.last(), Message::DeviceCodeDismissed));
    assert!(
        bench.drawn("account-browser"),
        "back to the ways to sign in"
    );
}

#[gpui::test]
fn a_token_is_sent_once_and_does_not_stay_in_its_field(cx: &mut TestAppContext) {
    let mut bench = settings(cx, signed_out(), ACCOUNT);
    bench.click("account-token");
    assert!(bench.sent().is_empty(), "there is nothing to sign in with");
    // The six sections, the button for the browser, and the field.
    for _ in 0..8 {
        crate::press_keys(bench.cx, "tab");
    }
    bench.cx.simulate_input(" ghp_pasted ");
    bench.cx.run_until_parked();
    bench.click("account-token");
    assert!(
        matches!(bench.last(), Message::TokenSubmitted(token) if token.expose() == "ghp_pasted")
    );
    assert!(!format!("{:?}", bench.last()).contains("ghp_"));
    let sent = bench.sent().len();
    if bench.drawn("account-token") {
        bench.click("account-token");
    }
    assert_eq!(bench.sent().len(), sent, "the field is empty");
}

#[gpui::test]
fn a_refusal_is_said_beside_the_ways_to_sign_in(cx: &mut TestAppContext) {
    let mut state = signed_out();
    let error = UiError::new("GitHub does not accept this token", "");
    state.app.forge.sign_in = SignIn::Refused(error);
    let mut bench = settings(cx, state, ACCOUNT);
    assert!(bench.drawn("account-refused") && bench.drawn("account-browser"));
}

#[gpui::test]
fn who_is_signed_in_can_sign_out(cx: &mut TestAppContext) {
    let mut state = sample::pull_requests();
    state.app.forge.no_keychain = false;
    assert!(state.app.forge.identity.is_some());
    let mut bench = settings(cx, state, ACCOUNT);
    assert!(!bench.drawn("account-browser"));
    bench.click("account-sign-out");
    assert!(matches!(bench.last(), Message::DisconnectRequested));
}

/// From wherever it is asked for, also when the settings are open at another page.
#[gpui::test]
fn signing_in_opens_the_settings_at_the_account(cx: &mut TestAppContext) {
    let mut bench = bench(cx, signed_out());
    let at_account = |bench: &mut Bench<'_>| {
        let windows = bench.cx.windows();
        let settings = windows.iter().find_map(|open| open.downcast::<Settings>());
        let settings = settings.expect("the settings are open");
        settings
            .read_with(bench.cx, |settings, _| settings.is_at_account())
            .unwrap()
    };
    bench.send(Message::SettingsRequested);
    assert!(!at_account(&mut bench));
    bench.send(Message::ConnectRequested);
    assert_eq!(bench.cx.windows().len(), 2, "the same one");
    assert!(at_account(&mut bench));
}

#[gpui::test]
fn settings_open_once_in_a_window_and_leave_this_one_working(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.keys("secondary-,");
    assert_eq!(bench.cx.windows().len(), 2);
    assert!(!bench.app(|app| app.settings_open), "that is over with");

    bench.send(Message::SettingsRequested);
    assert_eq!(bench.cx.windows().len(), 2, "the same one");

    bench.send(Message::PaletteRequested);
    assert!(bench.drawn("command-open"));
}

#[gpui::test]
fn a_theme_applies_as_it_is_chosen(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    for (name, light) in [("hidegit-light", true), ("hidegit-dark", false)] {
        bench.send(Message::ThemeChosen(name.to_owned()));
        let theme = bench.cx.update(|_, cx| cx.theme());
        assert_eq!(theme.is_light, light, "{name}");
    }
    bench.send(Message::ThemeChosen("system".to_owned()));
    let (theme, system) = bench
        .cx
        .update(|window, cx| (cx.theme(), window.appearance()));
    let light = matches!(
        system,
        WindowAppearance::Light | WindowAppearance::VibrantLight
    );
    assert_eq!(theme.is_light, light);
}

fn settings(cx: &mut TestAppContext, state: Hidegit, section: usize) -> Bench<'_> {
    cx.update(|cx| {
        crate::init(cx);
        keys::bind(&Keymap::default(), cx);
    });
    let model = cx.new(|cx| Model::fixed(state, cx));
    let (view, cx) = cx.add_window_view({
        let model = model.clone();
        |window, cx| Settings::new(model, window, cx)
    });
    view.update(cx, |settings, cx| settings.show(section, cx));
    cx.run_until_parked();
    Bench { model, cx }
}

/// GNOME draws no frame on Wayland, and this window had none there either: no title, no
/// way to move or to close it with the mouse.
#[cfg(target_os = "linux")]
#[gpui::test]
fn the_settings_draw_a_frame_where_the_system_does_not(cx: &mut TestAppContext) {
    let bench = settings(cx, sample::changed(), 0);
    let framed = |cx: &mut VisualTestContext, decorations| {
        let window = cx.window_handle();
        cx.simulate_window_decorations_change(window, decorations);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("title-bar").is_some()
    };
    assert!(!framed(bench.cx, Decorations::Server));
    let tiling = Tiling::default();
    assert!(framed(bench.cx, Decorations::Client { tiling }));
}

#[gpui::test]
fn each_setting_sends_what_changes_it(cx: &mut TestAppContext) {
    let mut appearance = settings(cx, sample::changed(), 0);
    appearance.click("theme-hidegit-light");
    assert!(matches!(appearance.last(), Message::ThemeChosen(name) if name == "hidegit-light"));

    let mut tools = settings(cx, sample::changed(), 1);
    tools.click("editor-zed");
    assert!(matches!(tools.last(), Message::ToolChosen(Kind::Editor, id) if id == "zed"));
    assert_eq!(tools.app(|app| app.tools.editor.clone()), "zed");
    tools.click("git-bundled");
    assert!(matches!(
        tools.last(),
        Message::GitChosen(Preference::Reserve)
    ));
    assert_eq!(tools.app(|app| app.git.preference), Preference::Reserve);

    let mut window = settings(cx, sample::changed(), 2);
    window.click("remember");
    assert!(matches!(window.last(), Message::RememberGeometryToggled));

    let mut diagnostics = settings(cx, sample::changed(), 5);
    diagnostics.click("reports");
    assert!(matches!(diagnostics.last(), Message::PanicReportsToggled));
    diagnostics.click("updates");
    assert!(matches!(diagnostics.last(), Message::UpdateCheckToggled));
}

#[gpui::test]
fn the_quiet_hours_go_round_the_clock(cx: &mut TestAppContext) {
    let mut state = sample::changed();
    state.app.alerts.quiet_hours.enabled = true;
    state.app.alerts.quiet_hours.from = 23;
    let mut bench = settings(cx, state, 4);
    bench.click("quiet-from-more");
    assert_eq!(bench.app(|app| app.alerts.quiet_hours.from), 0);
    bench.click("quiet-from-less");
    assert_eq!(bench.app(|app| app.alerts.quiet_hours.from), 23);
}

#[gpui::test]
fn alerts_that_are_off_keep_what_was_chosen_and_cannot_be_changed(cx: &mut TestAppContext) {
    let mut state = sample::changed();
    state.app.alerts.enabled = false;
    let mut bench = settings(cx, state, 4);
    assert!(bench.drawn("alert-0"));
    assert!(!bench.drawn("alert-1") && !bench.drawn("quiet") && !bench.drawn("muted-0"));
    bench.click("alert-0");
    assert!(bench.drawn("alert-1"));
}

#[gpui::test]
fn a_notification_can_be_tried_while_they_are_off(cx: &mut TestAppContext) {
    let recorder = std::sync::Arc::new(hidegit_forge::Recorder::default());
    let mut state = sample::changed();
    state.app.alerts.enabled = false;
    state.app.notifier = recorder.clone();
    let mut bench = settings(cx, state, 4);
    bench.click("test-notification");
    assert_eq!(recorder.sent().len(), 1);
}

#[gpui::test]
fn the_keyboard_reaches_every_setting(cx: &mut TestAppContext) {
    let mut bench = settings(cx, sample::changed(), 0);
    // The six sections, and then the first theme.
    for _ in 0..7 {
        crate::press_keys(bench.cx, "tab");
    }
    crate::press_keys(bench.cx, "space");
    assert!(matches!(bench.last(), Message::ThemeChosen(_)));
}

#[gpui::test]
fn the_setting_with_the_keyboard_is_in_view(cx: &mut TestAppContext) {
    let mut bench = settings(cx, sample::changed(), 4);
    bench.cx.simulate_resize(gpui::size(px(620.), px(400.)));
    bench.cx.run_until_parked();
    let is_in_view = |bench: &mut Bench<'_>, control| {
        let view = bench.cx.debug_bounds("settings-body").unwrap();
        let control = bench.cx.debug_bounds(control).unwrap();
        view.top() <= control.top() && control.bottom() <= view.bottom()
    };
    assert!(!is_in_view(&mut bench, "muted-0"));
    // Backwards from the first section is the last switch there is.
    crate::press_keys(bench.cx, "tab shift-tab");
    assert!(is_in_view(&mut bench, "muted-0"));
    assert!(!is_in_view(&mut bench, "alert-0"));
    crate::press_keys(bench.cx, "tab tab tab tab tab tab tab");
    assert!(is_in_view(&mut bench, "alert-0"));
}

#[gpui::test]
fn escape_closes_the_settings(cx: &mut TestAppContext) {
    let bench = settings(cx, sample::changed(), 0);
    assert_eq!(bench.cx.windows().len(), 1);
    bench.cx.simulate_keystrokes("escape");
    assert_eq!(bench.cx.windows().len(), 0);
}

impl Bench<'_> {
    fn in_layer(&mut self) -> bool {
        self.cx.update(|window, cx| {
            let context = window.context_stack();
            let _ = cx;
            context.iter().any(|context| context.contains(KEY_CONTEXT))
        })
    }
}

/// Something that Git or `ssh` wants to know, on screen.
fn asked(bench: &mut Bench<'_>, id: u64, wanted: Wanted, again: bool) -> Receiver<Answer> {
    let said = "what ssh says".to_owned();
    let question = Question {
        wanted,
        said,
        again,
    };
    let (asking, answered) = Asking::new(id, "Pushing main to origin".to_owned(), question);
    bench.send(Message::Asked(Box::new(asking)));
    answered
}

#[gpui::test]
fn a_password_goes_from_the_field_to_whoever_waits_and_nowhere_else(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let answered = asked(&mut bench, 7, Wanted::Password, false);
    assert!(!bench.drawn("question-again"));
    // Nothing to answer with yet.
    bench.keys("enter");
    assert!(answered.try_recv().is_err());

    bench.keys("h u n t e r 2");
    bench.keys("cmd-a cmd-c ctrl-a ctrl-c cmd-z ctrl-z");
    let clip = bench.cx.read_from_clipboard().and_then(|clip| clip.text());
    assert_eq!(clip, None);
    let typing = format!("{:?}", bench.sent());
    assert!(!typing.contains("hunter2"), "{typing}");
    let shown = bench.app(|app| format!("{:?}", app.asking));
    assert!(!shown.contains("hunter2"), "{shown}");

    bench.keys("enter");
    assert_eq!(
        answered.try_recv(),
        Ok(Answer::Given(Secret::new("hunter2")))
    );
    assert!(!format!("{:?}", bench.sent()).contains("hunter2"));
    assert!(!bench.drawn("layer-card"));
}

#[gpui::test]
fn the_next_question_has_a_field_of_its_own(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let name = asked(&mut bench, 1, Wanted::UserName, false);
    let password = asked(&mut bench, 2, Wanted::Password, true);
    bench.keys("a n a enter");
    assert_eq!(name.try_recv(), Ok(Answer::Given(Secret::new("ana"))));
    assert!(bench.drawn("question-again"));
    bench.keys("p w enter");
    assert_eq!(password.try_recv(), Ok(Answer::Given(Secret::new("pw"))));
}

#[gpui::test]
fn an_answer_to_a_question_that_is_gone_goes_to_no_other(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let first = asked(&mut bench, 1, Wanted::Password, false);
    let second = asked(&mut bench, 2, Wanted::Password, false);
    bench.keys("p w");
    bench.send(Message::AskedTooLong(1));
    bench.send(Message::Answered(1, Secret::new("pw")));
    assert!(first.try_recv().is_err());
    assert!(second.try_recv().is_err());
    // What was typed for the first is not in the field for the second.
    bench.keys("enter");
    assert!(second.try_recv().is_err());
}

#[gpui::test]
fn enter_trusts_no_server_and_escape_ends_the_operation(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let trust = || Wanted::Trust {
        fingerprint: "SHA256:abc".to_owned(),
    };
    let answered = asked(&mut bench, 1, trust(), false);
    assert!(bench.drawn("question-fingerprint"));
    bench.keys("enter space y");
    assert!(answered.try_recv().is_err());
    bench.click("layer-confirm");
    assert_eq!(answered.try_recv(), Ok(Answer::Given(Secret::new("yes"))));

    let answered = asked(&mut bench, 2, trust(), false);
    bench.keys("escape");
    assert_eq!(answered.try_recv(), Ok(Answer::Cancelled));
}

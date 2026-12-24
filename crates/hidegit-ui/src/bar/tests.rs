//! The bar, driven by the pointer and the keyboard, and what it sent.

use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use hidegit_app::Hidegit;
use hidegit_app::state::{PrState, PromptKind, Selection};
use hidegit_core::model::{Head, ObjectId, Submodule, Worktree};
use hidegit_core::ops::CancelToken;
use hidegit_core::ops::{CheckoutTarget, ProgressUpdate};

use super::*;
use crate::sample;

struct Bench<'a> {
    bar: Entity<Bar>,
    model: Entity<Model>,
    cx: &'a mut VisualTestContext,
}

fn bench(cx: &mut TestAppContext, state: Hidegit) -> Bench<'_> {
    cx.update(crate::init);
    let model = cx.new(|cx| Model::fixed(state, cx));
    let (bar, cx) = cx.add_window_view({
        let model = model.clone();
        |_, cx| Bar::new(model, cx)
    });
    Bench { bar, model, cx }
}

impl Bench<'_> {
    fn press(&mut self, selector: &'static str, button: MouseButton) {
        self.cx.run_until_parked();
        let at = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} was not drawn"))
            .center();
        self.cx
            .simulate_mouse_down(at, button, Modifiers::default());
        self.cx.simulate_mouse_up(at, button, Modifiers::default());
        self.cx.run_until_parked();
    }

    fn click(&mut self, selector: &'static str) {
        self.press(selector, MouseButton::Left);
    }

    fn drawn(&mut self, selector: &'static str) -> bool {
        self.cx.run_until_parked();
        self.cx.debug_bounds(selector).is_some()
    }

    /// But for that the list is on screen, which every way to it says.
    fn sent(&mut self) -> Vec<Message> {
        let is_news = |message: &&Message| {
            let shown = |message: &WorkspaceMessage| matches!(message, WorkspaceMessage::ListShown);
            !matches!(message, Message::Workspace(message) if shown(message))
        };
        self.model.read_with(self.cx, |model, _| {
            let sent = model.sent().iter();
            sent.filter(is_news).cloned().collect()
        })
    }

    fn is_open(&mut self) -> bool {
        self.bar.read_with(self.cx, |bar, _| bar.open.is_some())
    }
}

#[gpui::test]
fn the_sync_cell_does_the_next_thing(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-sync");
    assert!(matches!(
        bench.sent()[..],
        [Message::Repo(
            0,
            RepoMessage::PushRequested {
                force: ForceMode::None
            }
        )]
    ));
}

#[gpui::test]
fn the_sync_cell_of_a_repository_with_no_remote_offers_to_add_one(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.repos[0].remotes.clear();
    state.app.repos[0].refs.remotes.clear();
    let mut bench = bench(cx, state);
    bench.click("bar-sync");
    assert!(matches!(
        &bench.sent()[..],
        [Message::PromptRequested(prompt)] if prompt.kind == PromptKind::AddRemote
    ));
}

#[gpui::test]
fn an_operation_under_way_can_be_cancelled(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.repos[0].pending = Some(Operation {
        id: 1,
        label: "Pushing to origin".to_owned(),
        cancel: CancelToken::new(),
        progress: Some(ProgressUpdate {
            phase: "Writing objects".to_owned(),
            done: 3,
            total: Some(10),
        }),
    });
    let mut bench = bench(cx, state);
    assert!(!bench.drawn("bar-sync"), "one at a time");
    bench.click("bar-cancel");
    assert!(matches!(
        bench.sent()[..],
        [Message::Repo(0, RepoMessage::OperationCancelled)]
    ));
}

#[gpui::test]
fn typing_and_enter_switch_to_a_branch(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-branch");
    bench.cx.simulate_input("windows");
    bench.cx.simulate_keystrokes("enter");
    assert!(matches!(
        &bench.sent()[..],
        [Message::Repo(
            0,
            RepoMessage::CheckoutRequested(CheckoutTarget::TrackRemote { remote_ref, local })
        )] if remote_ref == "origin/fix/windows-paths" && local == "fix/windows-paths"
    ));
    assert!(!bench.is_open());
}

/// Heading, the branch you are on, `main`, heading, the one on the remote.
#[gpui::test]
fn the_arrows_pass_over_headings_and_enter_leaves_the_branch_you_are_on(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-branch");
    assert!(bench.drawn("picker-row-4"));
    assert!(
        !bench.drawn("picker-row-5"),
        "tracked branches are not repeated"
    );
    bench.cx.simulate_keystrokes("down enter");
    assert!(bench.sent().is_empty() && bench.is_open());
    bench.cx.simulate_keystrokes("down enter");
    assert!(matches!(
        &bench.sent()[..],
        [Message::Repo(
            0,
            RepoMessage::CheckoutRequested(CheckoutTarget::Branch(name))
        )] if name == "main"
    ));
}

#[gpui::test]
fn the_pointer_takes_its_mark_along_when_it_leaves(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-branch");
    assert!(bench.drawn("picker-row-2"));
    let row = bench.cx.debug_bounds("picker-row-2").unwrap().center();
    let field = gpui::point(row.x, px(HEIGHT + 20.));
    for at in [row, field] {
        bench.cx.simulate_mouse_move(at, None, Modifiers::default());
        bench.cx.run_until_parked();
    }
    bench.cx.simulate_keystrokes("enter");
    assert!(bench.sent().is_empty(), "nobody looks at that row any more");

    // With something typed there is one that Enter takes, wherever the pointer was.
    bench.cx.simulate_input("main");
    let row = bench.cx.debug_bounds("picker-row-1").unwrap().center();
    for at in [row, field] {
        bench.cx.simulate_mouse_move(at, None, Modifiers::default());
        bench.cx.run_until_parked();
    }
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.sent().len(), 1);
}

#[gpui::test]
fn no_branch_can_be_switched_to_in_the_middle_of_a_rebase(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.repos[0].state = RepoState::Rebasing;
    let mut bench = bench(cx, state);
    bench.click("bar-branch");
    bench.click("picker-row-2");
    bench.cx.simulate_keystrokes("down enter");
    assert!(bench.sent().is_empty());
}

#[gpui::test]
fn pressing_the_cell_again_or_escape_closes_the_panel(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    for close in ["cell", "escape"] {
        bench.click("bar-branch");
        assert!(bench.is_open());
        if close == "cell" {
            bench.click("bar-branch");
        } else {
            bench.cx.simulate_keystrokes("escape");
        }
        assert!(!bench.is_open(), "{close}");
    }
    assert!(bench.sent().is_empty());
}

#[gpui::test]
fn escape_clears_the_search_before_it_closes_the_panel(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-branch");
    bench.cx.simulate_input("windows");
    assert!(!bench.drawn("picker-row-4"));
    bench.cx.simulate_keystrokes("escape");
    assert!(bench.is_open() && bench.drawn("picker-row-4"));
    bench.cx.simulate_keystrokes("escape");
    assert!(!bench.is_open());
}

#[gpui::test]
fn tab_stays_in_a_panel_and_the_keyboard_goes_back_to_its_button(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    for button in ["bar-repository", "bar-branch", "bar-pull-requests"] {
        bench.click(button);
        // More often than a panel has controls.
        for key in ["tab"; 12].into_iter().chain(["shift-tab"; 12]) {
            crate::press_keys(bench.cx, key);
            let bar = bench.bar.clone();
            let inside = bench.cx.update(|window, cx| match &bar.read(cx).open {
                Some((
                    Open::Repositories(picker)
                    | Open::Branches(picker)
                    | Open::PullRequests(picker),
                    _,
                )) => picker.read(cx).has_keyboard(window, cx),
                _ => false,
            });
            assert!(inside, "{button}: {key}");
        }
        crate::press_keys(bench.cx, "escape");
        assert!(!bench.is_open(), "{button}");
        // It opens again, so the button has the keyboard.
        crate::press_keys(bench.cx, "enter");
        assert!(bench.is_open(), "{button}");
        crate::press_keys(bench.cx, "escape");
    }
    assert!(bench.sent().is_empty());
}

#[gpui::test]
fn the_keyboard_goes_back_to_the_button_of_a_menu(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-sync-more");
    crate::press_keys(bench.cx, "escape enter");
    assert!(bench.drawn("menu"));
}

#[gpui::test]
fn the_right_button_opens_what_can_be_done_to_a_branch(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-branch");
    bench.press("picker-row-2", MouseButton::Right);
    // The last entry is the one that deletes it.
    bench.cx.simulate_keystrokes("up enter");
    bench.cx.run_until_parked();
    assert!(matches!(
        &bench.sent()[..],
        [Message::Repo(0, RepoMessage::BranchDeleteRequested { name })] if name == "main"
    ));
    assert!(!bench.is_open(), "the selector closes with its menu");
}

#[gpui::test]
fn the_keyboard_opens_what_can_be_done_to_a_row(cx: &mut TestAppContext) {
    for key in ["shift-f10", "menu"] {
        let mut bench = bench(cx, sample::repository());
        bench.click("bar-branch");
        bench.cx.simulate_keystrokes(key);
        assert!(!bench.drawn("menu"), "no row is marked");
        // The branch that is checked out, which has a name to change too.
        bench.cx.simulate_keystrokes("down");
        assert!(bench.drawn("picker-row-1"));
        bench.cx.simulate_keystrokes(key);
        assert!(bench.drawn("menu"), "{key}");
        let row = bench.cx.debug_bounds("picker-row-1").unwrap();
        let menu = bench.cx.debug_bounds("menu").unwrap();
        assert!(menu.top() >= row.bottom(), "{menu:?} covers {row:?}");
        bench.cx.simulate_keystrokes("up enter");
        bench.cx.run_until_parked();
        assert!(matches!(
            &bench.sent()[..],
            [Message::PromptRequested(prompt)]
                if matches!(&prompt.kind, PromptKind::RenameBranch { from } if from == "feature/graph")
        ));
    }
}

#[gpui::test]
fn what_is_typed_marks_a_row_that_can_be_chosen(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.repos[0].refs.locals[1].name.short = "graph-too".to_owned();
    let mut bench = bench(cx, state);
    bench.click("bar-branch");
    bench.cx.simulate_input("graph");
    bench.cx.simulate_keystrokes("enter");
    assert!(matches!(
        &bench.sent()[..],
        [Message::Repo(0, RepoMessage::CheckoutRequested(CheckoutTarget::Branch(name)))]
            if name == "graph-too"
    ));
}

#[gpui::test]
fn escape_in_a_branch_menu_goes_back_to_the_selector(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-branch");
    bench.press("picker-row-2", MouseButton::Right);
    bench.cx.simulate_keystrokes("escape");
    bench.cx.run_until_parked();
    assert!(bench.is_open());
    bench.cx.simulate_keystrokes("down down enter");
    assert_eq!(bench.sent().len(), 1, "and the keyboard went back with it");
}

#[gpui::test]
fn the_pull_request_button_opens_the_selector_on_them(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-pull-requests");
    bench.cx.simulate_keystrokes("down enter");
    assert!(matches!(
        bench.sent()[..],
        [Message::Repo(
            0,
            RepoMessage::Selected(Selection::PullRequest(41))
        )]
    ));
}

#[gpui::test]
fn the_pull_requests_open_below_their_button_and_inside_the_window(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::pull_requests());
    for width in [900., 1040., 1600.] {
        bench.cx.simulate_resize(gpui::size(px(width), px(560.)));
        bench.click("bar-pull-requests");
        let button = bench.cx.debug_bounds("bar-pull-requests").unwrap();
        let panel = bench.cx.debug_bounds("picker").unwrap();
        assert!(panel.left() <= button.left() && button.right() <= panel.right());
        assert!(panel.top() >= button.bottom() && panel.right() <= px(width - 8.));
        bench.cx.simulate_keystrokes("escape");
        assert!(!bench.is_open());
    }
    // The branches are where they were.
    bench.click("bar-branch");
    let cell = bench.cx.debug_bounds("bar-branch").unwrap();
    let panel = bench.cx.debug_bounds("picker").unwrap();
    assert!((panel.left() - cell.left()).abs() < px(3.));
}

#[gpui::test]
fn a_pull_request_says_how_it_stands_in_the_list(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::pull_requests());
    bench.click("bar-pull-requests");
    // Headings are lines too: 41 and 43 are yours, 38 awaits you, 29 is given to
    // you.
    for mark in [
        "mark-1-Conflicts with main",
        "mark-1-Changes requested",
        "mark-1-Checks failed",
        "mark-2-Checks running",
        "mark-4-Waiting for a review",
        "mark-4-Checks passed",
        "mark-6-Approved",
    ] {
        assert!(bench.drawn(mark), "{mark}");
    }
    // Not required, not configured, not known yet: nothing is claimed.
    for mark in [
        "mark-2-No review required",
        "mark-6-No checks",
        "mark-6-GitHub is still checking for conflicts",
        "mark-4-No conflicts",
    ] {
        assert!(!bench.drawn(mark), "{mark}");
    }
    // In the same place down the list, whether or not the others are there.
    let mut at = |mark| bench.cx.debug_bounds(mark).unwrap().left();
    assert!(at("mark-1-Changes requested") < at("mark-1-Checks failed"));
    // The second is a draft, which says so in front of its number.
    assert_eq!(at("mark-1-Checks failed"), at("mark-2-Checks running"));
}

#[gpui::test]
fn a_pull_request_is_opened_on_the_web_from_its_menu(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::pull_requests());
    bench.click("bar-pull-requests");
    bench.press("picker-row-1", MouseButton::Right);
    bench.click("menu-item-1");
    let link = bench.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(link.as_deref(), Some("https://example.invalid/pull/41"));

    bench.click("bar-pull-requests");
    bench.press("picker-row-1", MouseButton::Right);
    bench.click("menu-item-0");
    assert!(matches!(
        bench.sent().last(),
        Some(Message::Repo(0, RepoMessage::PrOpenRequested(41)))
    ));
}

#[gpui::test]
fn every_reason_for_an_empty_list_has_its_own_way_out(cx: &mut TestAppContext) {
    let empty = || {
        let mut state = sample::pull_requests();
        state.app.repos[0].prs.items.clear();
        state
    };
    let act = |cx: &mut TestAppContext, state| {
        let mut bench = bench(cx, state);
        bench.click("bar-pull-requests");
        bench.click("picker-action-0");
        (bench.sent().pop(), bench.is_open())
    };

    let mut signed_out = empty();
    signed_out.app.forge.identity = None;
    let (sent, open) = act(cx, signed_out);
    assert!(matches!(sent, Some(Message::ConnectRequested)) && !open);

    let mut missing = empty();
    missing.app.repos[0].prs.state = PrState::NotInstalled {
        install_url: "https://example.invalid/install".to_owned(),
    };
    let (sent, _) = act(cx, missing);
    assert!(matches!(sent, Some(Message::OpenUrl(url)) if url.ends_with("/install")));

    let mut not_permitted = empty();
    not_permitted.app.repos[0].prs.state = PrState::NotPermitted {
        settings_url: "https://example.invalid/settings".to_owned(),
        said: "Resource not accessible".to_owned(),
    };
    let (sent, _) = act(cx, not_permitted);
    assert!(matches!(sent, Some(Message::OpenUrl(url)) if url.ends_with("/settings")));

    let (sent, _) = act(cx, empty());
    assert!(matches!(
        sent,
        Some(Message::PromptRequested(prompt))
            if matches!(&prompt.kind, PromptKind::NewPullRequest { head, .. } if head == "feature/graph")
    ));

    // Asking again keeps the list up, to see what comes.
    let mut offline = empty();
    offline.app.repos[0].refs.locals[0].upstream = None;
    offline.app.repos[0].prs.state = PrState::Stale("no network".to_owned());
    let (sent, open) = act(cx, offline);
    assert!(matches!(
        sent,
        Some(Message::Repo(0, RepoMessage::PrsRefreshRequested))
    ));
    assert!(open);

    // Nowhere to keep a token, or no forge at all: nothing to press.
    for change in [
        (|state: &mut Hidegit| state.app.forge.no_keychain = true) as fn(&mut Hidegit),
        |state| state.app.repos[0].prs.repo = None,
    ] {
        let mut state = empty();
        change(&mut state);
        let mut bench = bench(cx, state);
        bench.click("bar-pull-requests");
        assert!(!bench.drawn("picker-action-0"));
    }
}

#[gpui::test]
fn what_was_known_stays_when_github_does_not_answer(cx: &mut TestAppContext) {
    let mut state = sample::pull_requests();
    state.app.repos[0].prs.state = PrState::Stale("no network".to_owned());
    let mut bench = bench(cx, state);
    bench.click("bar-pull-requests");
    assert!(bench.drawn("picker-note") && bench.drawn("picker-row-1"));
}

#[gpui::test]
fn a_recent_repository_opens_from_the_list(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-repository");
    bench.cx.simulate_input("webs");
    bench.cx.simulate_keystrokes("enter");
    assert!(matches!(
        &bench.sent()[..],
        [Message::OpenRepository(path)] if path.ends_with("website")
    ));
}

#[gpui::test]
fn a_recent_repository_can_be_taken_off_the_list(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-repository");
    bench.cx.simulate_input("webs");
    bench.press("picker-row-1", MouseButton::Right);
    bench.cx.simulate_keystrokes("down enter");
    bench.cx.run_until_parked();
    assert!(matches!(
        &bench.sent()[..],
        [Message::RepositoryForgotten(path)] if path.ends_with("website")
    ));
}

impl Bench<'_> {
    /// What the open list of repositories has in it, line by line.
    fn listed(&mut self) -> Vec<String> {
        self.cx.run_until_parked();
        self.bar.read_with(self.cx, |bar, cx| match &bar.open {
            Some((Open::Repositories(picker), _)) => picker.read(cx).said(),
            _ => Vec::new(),
        })
    }

    fn toggle(&mut self, name: &str) {
        let listed = self.listed();
        let line = listed.iter().position(|line| line.ends_with(name));
        let line = line.unwrap_or_else(|| panic!("{name}: {listed:?}"));
        self.click(format!("picker-row-{line}").leak());
    }
}

#[gpui::test]
fn only_the_workspace_somebody_is_in_is_open_in_the_list(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::crowded());
    bench.click("bar-repository");
    let listed = bench.listed();
    let at = |name: &str| listed.iter().position(|line| line == name);
    let headings = [
        "v Workspace product",
        "> Workspace games",
        "v Other repositories",
    ];
    let headings = headings.map(at);
    assert!(
        headings.iter().all(Option::is_some) && headings.is_sorted(),
        "{listed:?}"
    );
    assert!(at("api").is_some() && at("notes").is_some() && at("one").is_none());
    // A change in what is not seen is said on its heading.
    let games = headings[1].unwrap();
    assert!(bench.drawn(format!("mark-{games}").leak()));

    bench.toggle("games");
    assert!(bench.listed().contains(&"one".to_owned()) && bench.is_open());
    bench.toggle("product");
    assert!(!bench.listed().contains(&"api".to_owned()));
    assert!(bench.sent().is_empty(), "nothing is opened by it");
}

/// The heading has it, so that nobody has to unfold a workspace to be rid of it.
#[gpui::test]
fn a_workspace_that_is_not_open_is_taken_off_the_list_whole(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::crowded());
    bench.click("bar-repository");
    let listed = bench.listed();
    let at = |name: &str| listed.iter().position(|line| line.ends_with(name)).unwrap();
    let (product, games) = (at("product"), at("games"));
    bench.press(format!("picker-row-{product}").leak(), MouseButton::Right);
    assert!(!bench.drawn("menu-item-0"), "it is on screen");
    bench.press(format!("picker-row-{games}").leak(), MouseButton::Right);
    bench.cx.simulate_keystrokes("down enter");
    bench.cx.run_until_parked();
    let sent = bench.sent();
    let [Message::Workspace(message)] = &sent[..] else {
        panic!("{sent:?}");
    };
    let wanted = std::path::Path::new("/work/games");
    assert!(matches!(&**message, WorkspaceMessage::Forgotten(root) if root == wanted));
}

#[gpui::test]
fn two_workspaces_of_one_name_are_told_apart_by_where_they_are(cx: &mut TestAppContext) {
    let mut state = sample::crowded();
    let other = hidegit_app::workspaces::Workspace::new(
        "/client/games".into(),
        vec!["/client/games/three".into()],
    );
    state.app.workspaces.insert(1, other);
    let mut bench = bench(cx, state);
    bench.click("bar-repository");
    let listed = bench.listed();
    for heading in ["> Workspace client/games", "> Workspace work/games"] {
        assert!(listed.contains(&heading.to_owned()), "{listed:?}");
    }
}

#[gpui::test]
fn a_search_looks_into_what_is_folded_and_finds_a_workspace_by_name(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::crowded());
    bench.click("bar-repository");
    bench.cx.simulate_input("games");
    let found = ["= Workspace games", "games", "one", "two"];
    assert_eq!(bench.listed(), found);
    bench.cx.simulate_input(" tw");
    bench.cx.simulate_keystrokes("enter");
    assert!(matches!(
        &bench.sent()[..],
        [Message::OpenRepository(path)] if path.ends_with("two")
    ));
}

#[gpui::test]
fn what_was_folded_stays_so_the_next_time_and_a_workspace_does_not(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::crowded());
    bench.click("bar-repository");
    // First, because the last heading is below what there is room for.
    bench.toggle("product");
    bench.toggle("Recent");
    bench.toggle("games");
    bench.cx.simulate_keystrokes("escape");
    bench.click("bar-repository");
    let listed = bench.listed();
    assert!(listed.contains(&"> Recent".to_owned()), "{listed:?}");
    assert!(listed.contains(&"> Workspace games".to_owned()));
    assert!(listed.contains(&"v Workspace product".to_owned()));
}

/// The arrows begin at what there is to go to, and reach the headings from there.
#[gpui::test]
fn a_heading_folds_from_the_keyboard(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::crowded());
    bench.click("bar-repository");
    let all = bench.listed().len();
    bench.cx.simulate_keystrokes("down up enter");
    let listed = bench.listed();
    assert!(
        listed[0].starts_with("> ") && listed.len() < all,
        "{listed:?}"
    );
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.listed().len(), all);
}

/// The narrowest window there is. On Linux it is less the caption buttons, which a window
/// that draws its own frame has in it and the one of a test has not. On Windows they are
/// drawn in a test as well, and macOS has none.
const NARROWEST: f32 = if cfg!(target_os = "linux") {
    900. - 3. * 46.
} else {
    900.
};

#[gpui::test]
fn how_far_a_push_is_stays_where_its_words_are_cut(cx: &mut TestAppContext) {
    let operation = |total| Operation {
        id: 1,
        label: String::new(),
        cancel: CancelToken::new(),
        progress: Some(ProgressUpdate {
            phase: "Writing objects".to_owned(),
            done: 1_234,
            total,
        }),
    };
    let text = Catalogue::default();
    let (phase, count) = operation(Some(56_789)).how_far(&text);
    assert_eq!(
        (&*phase, count.as_deref()),
        ("Writing objects", Some("1234/56789"))
    );
    assert_eq!(operation(None).how_far(&text).1.as_deref(), Some("1234"));

    let mut state = sample::repository();
    state.app.repos[0].pending = Some(operation(Some(56_789)));
    let bench = bench(cx, state);
    bench
        .cx
        .simulate_resize(gpui::size(px(NARROWEST), px(560.)));
    bench.cx.run_until_parked();
    let count = bench.cx.debug_bounds("bar-count").unwrap();
    let cancel = bench.cx.debug_bounds("bar-cancel").unwrap();
    assert!(count.size.width > px(0.) && count.right() <= cancel.left());
}

#[gpui::test]
fn a_force_push_is_only_offered_where_there_is_something_to_replace(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.repos[0].refs.locals[0].upstream = None;
    let mut bench = bench(cx, state);
    bench.click("bar-sync-more");
    bench.click("menu-item-3");
    assert!(bench.sent().is_empty());

    bench.cx.simulate_keystrokes("escape");
    bench.model.update(bench.cx, |_, cx| cx.notify());
    assert!(!bench.is_open());
}

#[gpui::test]
fn a_detached_head_and_an_empty_window_still_draw(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    let target = state.app.repos[0].graph.commits[0].id;
    state.app.repos[0].head = Head::Detached { target };
    let mut bench = bench(cx, state);
    assert!(bench.drawn("bar-branch"));

    bench.click("bar-repository");
    bench.press("picker-row-1", MouseButton::Right);
    bench.cx.simulate_keystrokes("down enter");
    bench.cx.run_until_parked();
    assert!(matches!(bench.sent()[..], [Message::CloseRepository(0)]));
    assert!(bench.drawn("bar-repository"));
    assert!(!bench.drawn("bar-branch"), "nothing is open any more");
}

/// With two digits beside the pull requests.
#[gpui::test]
fn everything_in_the_bar_fits_the_smallest_window(cx: &mut TestAppContext) {
    let mut state = sample::pull_requests();
    let prs = &mut state.app.repos[0].prs.items;
    let waiting = prs.iter().find(|pr| pr.number == 38).unwrap().clone();
    prs.extend(vec![waiting; 11]);
    let bench = bench(cx, state);
    for width in [900., NARROWEST] {
        bench.cx.simulate_resize(gpui::size(px(width), px(560.)));
        bench.cx.run_until_parked();
        let mut at = |selector| bench.cx.debug_bounds(selector).unwrap();
        assert!(at("bar-settings").right() <= px(width), "{width}");
        // What is between them moves the window.
        let end = at("bar-sync-more").right();
        assert!(end + px(GRIP) <= at("bar-search").left(), "{width}");
        // Each has room for words, and not only for its icons.
        for cell in ["bar-repository", "bar-branch", "bar-sync"] {
            assert!(at(cell).size.width >= px(155.), "{cell} at {width}");
        }
    }
}

/// Opens the selector on the list at `at` and returns the bench.
fn selector(cx: &mut TestAppContext, state: Hidegit, at: usize) -> Bench<'_> {
    let bench = bench(cx, state);
    bench.cx.update(|window, cx| {
        bench
            .bar
            .update(cx, |bar, cx| bar.open_branches(at, window, cx));
    });
    bench
}

const TAGS: usize = 2;
const STASHES: usize = 3;
const REMOTES: usize = 4;

#[gpui::test]
fn a_tag_is_made_from_the_list_of_tags(cx: &mut TestAppContext) {
    for (button, annotated) in [("picker-action-0", false), ("picker-action-1", true)] {
        let mut bench = selector(cx, sample::repository(), TAGS);
        bench.click(button);
        let sent = bench.sent();
        let [Message::PromptRequested(prompt)] = &sent[..] else {
            panic!("{sent:?}");
        };
        let kind = PromptKind::NewTag {
            at: hidegit_core::ops::StartPoint::Head,
            annotated,
        };
        assert_eq!(prompt.kind, kind);
        assert_eq!(prompt.fields.len(), 1 + usize::from(annotated));
    }
}

#[gpui::test]
fn a_stash_is_offered_for_what_it_would_take(cx: &mut TestAppContext) {
    let mut bench = selector(cx, sample::repository(), STASHES);
    assert!(!bench.drawn("picker-action-0"), "nothing has changed");

    // Some tracked and one untracked, then only the untracked one.
    let mut untracked = sample::changed();
    untracked.app.repos[0].status.staged.clear();
    untracked.app.repos[0].status.unstaged.clear();
    for (state, expected) in [
        (sample::changed(), &[false, true][..]),
        (untracked, &[true][..]),
    ] {
        let mut bench = selector(cx, state, STASHES);
        for (at, untracked) in expected.iter().enumerate() {
            bench.cx.update(|window, cx| {
                bench
                    .bar
                    .update(cx, |bar, cx| bar.open_branches(STASHES, window, cx));
            });
            bench.click(["picker-action-0", "picker-action-1"][at]);
            assert!(matches!(
                bench.sent().last(),
                Some(Message::PromptRequested(prompt))
                    if prompt.kind == PromptKind::StashPush { include_untracked: *untracked }
            ));
        }
    }
}

#[gpui::test]
fn a_remote_is_given_another_url_or_removed_from_the_list_of_remotes(cx: &mut TestAppContext) {
    let mut bench = selector(cx, sample::repository(), REMOTES);
    bench.click("picker-row-0");
    let sent = bench.sent();
    let [Message::PromptRequested(prompt)] = &sent[..] else {
        panic!("{sent:?}");
    };
    let remote = bench.model.read_with(bench.cx, |model, _| {
        model.state().app.repos[0].remotes[0].clone()
    });
    assert_eq!(prompt.kind, PromptKind::EditRemote { name: remote.name });
    assert_eq!(prompt.fields[0].value, remote.fetch_url);

    let mut bench = selector(cx, sample::repository(), REMOTES);
    bench.press("picker-row-0", MouseButton::Right);
    bench.cx.simulate_keystrokes("up enter");
    bench.cx.run_until_parked();
    assert!(matches!(
        &bench.sent()[..],
        [Message::Repo(0, RepoMessage::RemoteRemoveRequested(name))] if name == "origin"
    ));
}

fn worktree(path: &str) -> Worktree {
    Worktree {
        path: path.into(),
        head: None,
        is_current: false,
        is_main: false,
        locked: None,
        prunable: false,
    }
}

#[gpui::test]
fn a_worktree_offers_what_git_would_do_to_it(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    let main = Worktree {
        is_main: true,
        ..worktree("/main")
    };
    let here = Worktree {
        is_current: true,
        ..worktree("/here")
    };
    let locked = Worktree {
        locked: Some(String::new()),
        ..worktree("/locked")
    };
    let gone = Worktree {
        prunable: true,
        ..worktree("/gone")
    };
    state.app.repos[0].worktrees = vec![main, here, locked, worktree("/other"), gone];

    let mut bench = selector(cx, state, REMOTES + 1);
    // The main one, the one on screen and a locked one cannot be removed.
    let offers = [0, 1, 2, 3, 4].map(|row| {
        let more: &'static str = format!("picker-more-{row}").leak();
        bench.drawn(more)
    });
    assert_eq!(offers, [false, false, false, true, true]);

    bench.press("picker-row-3", MouseButton::Right);
    bench.click("menu-item-0");
    assert!(matches!(
        bench.sent().last(),
        Some(Message::Repo(0, RepoMessage::WorktreeRemoveRequested { path })) if path.ends_with("other")
    ));
}

#[gpui::test]
fn a_registration_whose_folder_is_gone_is_cleared_rather_than_removed(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    let gone = Worktree {
        prunable: true,
        ..worktree("/gone")
    };
    state.app.repos[0].worktrees = vec![worktree("/other"), gone];
    let mut bench = selector(cx, state, REMOTES + 1);
    bench.press("picker-row-1", MouseButton::Right);
    bench.click("menu-item-0");
    assert!(matches!(
        bench.sent().last(),
        Some(Message::Repo(0, RepoMessage::WorktreePruneRequested))
    ));
}

#[gpui::test]
fn a_submodule_offers_the_one_thing_it_needs(cx: &mut TestAppContext) {
    let id = |byte| ObjectId::from_bytes(&[byte; 20]).expect("twenty bytes");
    let (one, other) = (id(1), id(2));
    for (recorded, checked_out, expected) in [
        (Some(one), Some(one), None),
        (Some(one), None, Some(true)),
        (Some(one), Some(other), Some(false)),
    ] {
        let mut state = sample::repository();
        state.app.repos[0].submodules = vec![Submodule {
            name: "thing".to_owned(),
            path: "vendor/thing".into(),
            url: String::new(),
            branch: None,
            recorded,
            checked_out,
        }];
        let mut bench = selector(cx, state, REMOTES + 1);
        bench.click("picker-row-0");
        let asked = bench.sent().iter().find_map(|message| match message {
            Message::Repo(0, RepoMessage::SubmoduleUpdateRequested { init, .. }) => Some(*init),
            _ => None,
        });
        assert_eq!(asked, expected);
    }
}

#[gpui::test]
fn the_button_of_a_heading_opens_its_menu_and_leaves_it_folded(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::crowded());
    bench.click("bar-repository");
    let listed = bench.listed();
    let games = listed
        .iter()
        .position(|line| line.ends_with("games"))
        .unwrap();
    let row: &'static str = format!("picker-row-{games}").leak();
    let more: &'static str = format!("picker-more-{games}").leak();
    let over = bench.cx.debug_bounds(row).unwrap().center();
    bench
        .cx
        .simulate_mouse_move(over, None, Modifiers::default());
    bench.cx.run_until_parked();
    let at = bench.cx.debug_bounds(more).unwrap().center();
    bench.cx.update(|window, cx| {
        let down = gpui::MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            click_count: 1,
            ..Default::default()
        };
        let up = gpui::MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            click_count: 1,
            ..Default::default()
        };
        window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
        window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
    });
    assert_eq!(bench.listed(), listed);
    assert!(bench.drawn("menu-item-0"));
}

#[gpui::test]
fn the_list_is_not_read_again_while_it_is_being_read(cx: &mut TestAppContext) {
    fn not_installed() -> Hidegit {
        let mut state = sample::pull_requests();
        state.app.repos[0].prs.state = PrState::NotInstalled {
            install_url: String::new(),
        };
        state
    }
    // Beside "New pull request" it is an icon, and first in the row it has its words.
    let both: [(fn() -> Hidegit, _); 2] = [
        (sample::pull_requests, "picker-action-1"),
        (not_installed, "picker-action-0"),
    ];
    for (state, refresh) in both {
        for is_busy in [true, false] {
            let mut state = state();
            state.app.repos[0].prs.asked.extend(is_busy.then_some(1));
            let mut bench = bench(cx, state);
            bench.click("bar-pull-requests");
            bench.click(refresh);
            assert!(bench.is_open());
            let asks =
                |one: &Message| matches!(one, Message::Repo(0, RepoMessage::PrsRefreshRequested));
            assert_eq!(bench.sent().iter().any(asks), !is_busy);
        }
    }
}

/// Also where hideGit is not installed, or there would be no way back from there.
#[gpui::test]
fn in_a_fork_the_list_says_whose_it_is_and_goes_to_the_other(cx: &mut TestAppContext) {
    let mut not_installed = sample::fork();
    not_installed.app.repos[0].prs.items.clear();
    not_installed.app.repos[0].prs.state = PrState::NotInstalled {
        install_url: String::new(),
    };
    for state in [sample::fork(), not_installed] {
        let mut bench = bench(cx, state);
        bench.click("bar-pull-requests");
        assert!(bench.drawn("picker-whose"));
        bench.click("picker-whose-other");
        assert!(matches!(
            bench.sent().last(),
            Some(Message::Repo(0, RepoMessage::PrsOfForkChosen(_)))
        ));
        assert!(bench.is_open());
    }

    let mut bench = bench(cx, sample::pull_requests());
    bench.click("bar-pull-requests");
    assert!(!bench.drawn("picker-whose"));
}

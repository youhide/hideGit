//! The window, driven by the pointer, and what it sent.

use gpui::{
    Bounds, InputEvent as _, Modifiers, MouseUpEvent, Pixels, PlatformInput, Point, TestAppContext,
    VisualTestContext, point, size,
};
use hidegit_app::Hidegit;
use hidegit_app::fixtures::conflicted;
use hidegit_app::keymap::Keymap;
use hidegit_app::state::{Section, StagingRow};

use hidegit_app::tools::Kind;
use hidegit_app::updates::UpdateMessage;
use hidegit_app::working::{Kind as At, Work};

use super::*;
use crate::sample;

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
    Bench { model, cx }
}

impl Bench<'_> {
    fn at(&mut self, selector: &'static str) -> Point<Pixels> {
        self.cx.run_until_parked();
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

    fn bounds(&mut self, selector: &'static str) -> Bounds<Pixels> {
        self.cx.run_until_parked();
        let bounds = self.cx.debug_bounds(selector);
        bounds.unwrap_or_else(|| panic!("{selector} was not drawn"))
    }

    /// Makes the window as wide, and as high as it has to be at least.
    fn resize(&mut self, width: f32) {
        self.cx.simulate_resize(size(px(width), px(560.)));
    }

    /// Whether nothing stops a press there, so that it is the system's to act on.
    fn leaves_a_press(&mut self, selector: &'static str) -> bool {
        let position = self.at(selector);
        let moved = gpui::MouseMoveEvent {
            position,
            ..Default::default()
        };
        let press = gpui::MouseDownEvent {
            position,
            ..Default::default()
        };
        self.cx.update(|window, cx| {
            window.dispatch_event(moved.to_platform_input(), cx);
            window
                .dispatch_event(press.to_platform_input(), cx)
                .propagate
        })
    }

    fn drawn(&mut self, selector: &'static str) -> bool {
        self.cx.run_until_parked();
        self.cx.debug_bounds(selector).is_some()
    }

    fn sent(&mut self) -> Vec<Message> {
        self.model
            .read_with(self.cx, |model, _| model.sent().to_vec())
            .into_iter()
            // Sent by drawing, not by what a test does.
            .filter(|message| !matches!(message, Message::Repo(_, RepoMessage::ViewportChanged(_))))
            .collect()
    }

    fn last(&mut self) -> Message {
        self.sent().pop().expect("nothing was sent")
    }
}

#[gpui::test]
fn the_two_views_follow_what_is_selected(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    assert!(bench.drawn("changes") && !bench.drawn("history"));

    bench.click("view-1");
    assert!(bench.drawn("history") && !bench.drawn("changes"));
    assert!(matches!(
        bench.last(),
        Message::Repo(0, RepoMessage::Selected(Selection::Commit(_)))
    ));

    bench.click("view-0");
    assert!(bench.drawn("changes"));
    assert!(matches!(
        bench.last(),
        Message::Repo(0, RepoMessage::Selected(Selection::WorkingDirectory))
    ));
}

#[gpui::test]
fn pressing_a_commit_selects_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    let second = bench.model.read_with(bench.cx, |model, _| {
        model.state().app.repos[0].graph.commits[1].id
    });
    bench.click("view-1");
    bench.click("commit-1");
    assert!(matches!(
        bench.last(),
        Message::Repo(0, RepoMessage::Selected(Selection::Commit(id))) if id == second
    ));
}

/// Two commits to push, and a review somebody asked for.
#[gpui::test]
fn with_nothing_to_commit_it_says_what_to_do_next(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    assert!(bench.drawn("what-next"));
    bench.click("suggestion-0");
    assert!(matches!(
        bench.last(),
        Message::Repo(0, RepoMessage::PushRequested { .. })
    ));
}

#[gpui::test]
fn what_runs_is_said_in_place_of_the_button_that_would_do_nothing(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.repos[0].work = Some(Work::noticed(At::Write, "Rebasing onto main"));
    let mut bench = bench(cx, state);
    assert!(bench.drawn("suggestion-running"));
    assert!(!bench.drawn("suggestion-0"));
}

#[gpui::test]
fn the_repository_opens_in_what_is_installed(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    for (button, kind) in [
        ("way-out-0", Kind::Editor),
        ("way-out-1", Kind::Terminal),
        ("way-out-2", Kind::Files),
    ] {
        bench.click(button);
        assert!(matches!(
            bench.last(),
            Message::Repo(0, RepoMessage::OpenIn(asked, None)) if asked == kind
        ));
    }
}

#[gpui::test]
fn a_review_that_was_asked_for_opens(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("suggestion-1");
    assert!(matches!(
        bench.last(),
        Message::Repo(0, RepoMessage::Selected(Selection::PullRequest(38)))
    ));
}

#[gpui::test]
fn with_something_to_commit_it_suggests_nothing(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    assert!(!bench.drawn("what-next"));
}

#[gpui::test]
fn a_rebase_can_be_continued_skipped_and_aborted(cx: &mut TestAppContext) {
    for (button, wanted) in [
        ("banner-continue", SequenceControl::Continue),
        ("banner-skip", SequenceControl::Skip),
        ("banner-abort", SequenceControl::Abort),
    ] {
        let mut state = sample::changed();
        state.app.repos[0].state = RepoState::Rebasing;
        let mut bench = bench(cx, state);
        bench.click(button);
        assert!(
            matches!(
                bench.last(),
                Message::Repo(0, RepoMessage::SequenceControlRequested(control))
                    if control == wanted
            ),
            "{button}"
        );
    }
}

#[gpui::test]
fn a_rebase_that_goes_on_is_not_told_to_twice(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.repos[0].state = RepoState::Rebasing;
    state.app.repos[0].work = Some(Work::noticed(At::Write, "Going on with the rebase"));
    let mut bench = bench(cx, state);
    for button in ["banner-abort", "banner-skip", "banner-continue"] {
        bench.click(button);
    }
    assert!(bench.sent().is_empty());
}

#[gpui::test]
fn a_merge_in_conflict_cannot_continue_and_has_nothing_to_skip(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.repos[0].state = RepoState::Merging;
    *state.app.repos[0].status = conflicted();
    let mut bench = bench(cx, state);
    assert!(!bench.drawn("banner-skip"));
    bench.click("banner-continue");
    assert!(bench.sent().is_empty());
}

#[gpui::test]
fn bisecting_is_said_and_not_driven(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.repos[0].state = RepoState::Bisecting;
    let mut bench = bench(cx, state);
    assert!(bench.drawn("banner") && !bench.drawn("banner-continue"));
}

#[gpui::test]
fn the_divider_is_grabbed_and_a_double_click_puts_it_back(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.layout = Layout::restore(400., Layout::FILES);
    let mut bench = bench(cx, state);
    let at = bench.at("column-divider");
    // Beside the line, not on it: one pixel is not a target.
    let near = at + point(px(2.), px(0.));
    bench
        .cx
        .simulate_mouse_down(near, MouseButton::Left, Modifiers::default());
    assert!(matches!(
        bench.last(),
        Message::Layout(LayoutMessage::Grabbed(Split::Sidebar, _))
    ));

    bench.cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: near,
        modifiers: Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    bench.cx.run_until_parked();
    let width = bench.cx.debug_bounds("column").unwrap().size.width;
    assert_eq!(width, px(Layout::SIDEBAR));
}

/// A tap: the window is not drawn between the press and the release. The divider went
/// on following a pointer that held nothing.
#[gpui::test]
fn a_divider_that_was_tapped_is_let_go(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    let position = bench.at("column-divider");
    let (button, modifiers) = (MouseButton::Left, Modifiers::default());
    bench.cx.update(|window, cx| {
        let down = MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        };
        let up = MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        };
        window.dispatch_event(PlatformInput::MouseDown(down), cx);
        window.dispatch_event(PlatformInput::MouseUp(up), cx);
    });
    bench.cx.run_until_parked();
    assert!(matches!(
        bench.last(),
        Message::Layout(LayoutMessage::Released)
    ));
}

/// It was dimmed behind the question, and could be read and pressed only after that.
#[gpui::test]
fn a_toast_can_be_pressed_while_a_question_is_up(cx: &mut TestAppContext) {
    let mut state = sample::changed();
    let paths = vec!["README.md".into()];
    let _ = state.update(Message::Repo(0, RepoMessage::DiscardRequested(paths)));
    state.app.note("toast.lfs.title", "toast.lfs.body", &[]).id = 1;
    let mut bench = bench(cx, state);
    bench.click("toast-dismiss-1");
    assert!(!bench.drawn("toast-1"));
    // The question has the keyboard as before.
    assert!(bench.drawn("layer"));
    crate::press_keys(bench.cx, "escape");
    assert!(!bench.drawn("layer"));
}

/// Its buttons were under the toast in a small window, and pressing one pressed the toast.
#[gpui::test]
fn the_buttons_of_a_question_are_over_a_long_toast(cx: &mut TestAppContext) {
    let mut state = sample::changed();
    let paths = vec!["README.md".into()];
    let _ = state.update(Message::Repo(0, RepoMessage::DiscardRequested(paths)));
    let toast = state.app.note("toast.lfs.title", "toast.lfs.body", &[]);
    toast.details = "remote: refused\n".repeat(60);
    let id = toast.id;
    let mut bench = bench(cx, state);
    bench.resize(900.);
    let button = bench.bounds("layer-confirm");
    let toast = bench
        .cx
        .debug_bounds(["toast-0", "toast-1", "toast-2"][id as usize]);
    let toast = toast.expect("there is a toast");
    assert!(toast.intersects(&button), "{toast:?} {button:?}");
    bench.click("layer-confirm");
    assert!(!bench.drawn("layer"));
}

/// It is one step from there back to the history.
#[gpui::test]
fn escape_closes_the_reflog(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::reflog(false));
    assert!(bench.drawn("reflog"));
    crate::press_keys(bench.cx, "escape");
    if bench.drawn("reflog") {
        // The first one only left the side it was in.
        crate::press_keys(bench.cx, "escape");
    }
    assert!(!bench.drawn("reflog") && bench.drawn("history"));
}

/// The cell of the branch says where it goes, and the button that commits that it does.
/// Neither is pressed again meanwhile.
#[gpui::test]
fn what_is_under_way_is_said_where_it_was_asked_for(cx: &mut TestAppContext) {
    let named = |wanted: &str| {
        let mut all = crate::screens::all().into_iter();
        let (_, state, _) = all.find(|(name, ..)| *name == wanted).unwrap();
        state
    };
    let mut switching = bench(cx, named("switching"));
    assert!(switching.drawn("bar-switching"));
    let mut committing = bench(cx, named("committing"));
    committing.click("commit");
    let asked =
        |message: &Message| matches!(message, Message::Repo(_, RepoMessage::CommitRequested));
    assert!(!committing.sent().iter().any(asked));
}

/// The name was all that gave way, and in Portuguese the last buttons were outside the
/// window.
#[gpui::test]
fn with_lines_picked_the_heading_of_a_diff_keeps_its_name_and_its_buttons(cx: &mut TestAppContext) {
    for tag in ["en", "pt-BR"] {
        let mut state = sample::changed();
        state.app.text = Catalogue::for_locale(tag);
        let mut bench = bench(cx, state);
        for width in [900., 1040., 1600.] {
            bench.resize(width);
            let whole = bench.bounds("diff-path").size.width;
            let before = bench.bounds("diff-header").size.height;
            bench.click("diff-gutter-3");
            let name = bench.bounds("diff-path").size.width;
            assert_eq!(name, whole, "{tag}, {width}");
            for button in ["discard-lines", "stage-lines", "diff-mode", "diff-more"] {
                let end = bench.bounds(button).right();
                assert!(end <= px(width - 8.), "{tag}, {width}: {button}");
            }
            // Or the lines would go from under the pointer that is picking them.
            assert_eq!(bench.bounds("diff-header").size.height, before);
            bench.click("diff-gutter-3");
            assert!(!bench.drawn("stage-lines"));
        }
    }
}

/// The last one was drawn over the edge of the column.
#[gpui::test]
fn the_views_of_a_narrow_column_stay_inside_it(cx: &mut TestAppContext) {
    for width in [160., 180., 200., 240., 300.] {
        let mut state = sample::changed();
        state.app.text = Catalogue::for_locale("pt-BR");
        state.app.layout = Layout::restore(width, Layout::FILES);
        let mut bench = bench(cx, state);
        let last = bench.bounds("view-1");
        assert!(last.right() <= px(width - 8.), "{width}: {last:?}");
        for part in ["commit", "commit-sign-off"] {
            let end = bench.bounds(part).right();
            assert!(end <= px(width - 8.), "{width}: {part}");
        }
    }
}

/// It had one or two words of code to a line, beside the name and the age.
#[gpui::test]
fn beside_the_files_of_a_commit_blame_leaves_the_room_to_the_code(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::blamed());
    for (width, margin) in [(900., 76.), (1600., 210.)] {
        bench.resize(width);
        let commit = bench.bounds("blame-commit-0").size.width;
        assert_eq!(commit, px(margin), "{width}");
    }
}

#[gpui::test]
fn a_toast_is_copied_and_dismissed(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.toasts = vec![Toast {
        id: 7,
        summary: "Push was refused".to_owned(),
        advice: String::new(),
        details: "fetch first".to_owned(),
        is_note: false,
        offers: Vec::new(),
    }];
    let mut bench = bench(cx, state);
    bench.click("toast-copy-7");
    assert!(matches!(bench.last(), Message::ToastCopied(7)));
    assert!(bench.drawn("toast-copy-7-copied"), "and says so");
    bench.click("toast-dismiss-7");
    assert!(!bench.drawn("toast-7"));
}

#[gpui::test]
fn a_note_has_nothing_to_copy_and_opens_where_it_leads(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.note("toast.lfs.title", "toast.lfs.body", &[]).id = 1;
    let update = ("toast.update.found.title", "toast.update.found.body");
    let note = state.app.note(update.0, update.1, &[]);
    note.id = 2;
    let page = "https://example.invalid/release".to_owned();
    note.offers = vec![Offer::Page(page), Offer::Install];
    let mut bench = bench(cx, state);
    assert!(bench.drawn("toast-1") && !bench.drawn("toast-copy-1"));
    assert!(!bench.drawn("toast-copy-2"));
    bench.click("toast-offer-20");
    let Message::OpenUrl(url) = bench.last() else {
        panic!("it opens nothing");
    };
    assert_eq!(url, "https://example.invalid/release");
    bench.click("toast-offer-21");
    let Message::Update(asked) = bench.last() else {
        panic!("it installs nothing");
    };
    assert!(matches!(*asked, UpdateMessage::InstallRequested));
}

#[gpui::test]
fn with_no_repository_open_it_offers_to_open_one(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.repos.clear();
    state.app.active = None;
    let mut bench = bench(cx, state);
    bench.click("welcome-open");
    assert!(matches!(bench.last(), Message::OpenDialogRequested));
    bench.click("welcome-clone");
    assert!(matches!(bench.last(), Message::ClonePromptRequested));
    assert!(bench.drawn("bar-repository"), "the others are in its list");
}

#[gpui::test]
fn one_that_is_opening_is_not_asked_for(cx: &mut TestAppContext) {
    let mut state = sample::repository();
    state.app.repos.clear();
    state.app.active = None;
    let _ = state.update(Message::OpenRepository("/work/website".into()));
    let mut bench = bench(cx, state);
    assert!(!bench.drawn("welcome"));
}

/// The window binds the arrows, Enter and Escape, and an open menu needs them.
#[gpui::test]
fn an_open_menu_has_the_keyboard_and_gives_it_back(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-sync-more");
    assert!(bench.drawn("menu"));
    bench.cx.simulate_keystrokes("down down up");
    assert!(bench.sent().is_empty(), "{:?}", bench.sent());
    bench.cx.simulate_keystrokes("escape");
    assert!(!bench.drawn("menu"));

    bench.cx.simulate_keystrokes("j");
    assert_eq!(
        bench.sent().len(),
        1,
        "the window hears its shortcuts again"
    );
}

/// The menus of macOS stay within reach of a panel, and what they open would be over it.
#[gpui::test]
fn a_panel_closes_when_something_opens_over_the_window(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::repository());
    bench.click("bar-branch");
    assert!(bench.drawn("picker"));
    bench
        .model
        .clone()
        .update_in(bench.cx, |model, window, cx| {
            model.send(Message::PaletteRequested, window, cx);
        });
    assert!(!bench.drawn("picker"));

    bench.cx.simulate_keystrokes("escape");
    bench.cx.simulate_keystrokes("j");
    assert!(
        matches!(bench.sent().last(), Some(Message::Repo(..))),
        "the window has the keyboard again"
    );
}

/// `s` stages and `j` moves; in a field they are letters, the first one included.
#[gpui::test]
fn what_is_typed_in_the_message_is_not_a_shortcut(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let composer = bench.cx.debug_bounds("composer").expect("it is drawn");
    let subject = point(composer.center().x, composer.top() + px(24.));
    bench.cx.simulate_click(subject, Modifiers::default());
    bench.cx.simulate_keystrokes("j s space j");
    bench.cx.run_until_parked();
    assert!(
        bench
            .sent()
            .iter()
            .all(|message| matches!(message, Message::Repo(0, RepoMessage::SubjectChanged(_)))),
        "{:?}",
        bench.sent()
    );
    let subject = bench.model.read_with(bench.cx, |model, _| {
        model.state().app.repos[0].draft.subject.clone()
    });
    assert_eq!(subject, "js j");
}

fn opened(message: &Message) -> Option<StagingRow> {
    match message {
        Message::Repo(0, RepoMessage::StagingRowSelected(row)) => Some(*row),
        _ => None,
    }
}

#[gpui::test]
fn the_arrows_move_the_files_of_a_commit_from_their_list_only(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::commit());
    let opened = |bench: &mut Bench<'_>| -> Vec<_> {
        let sent = bench.sent();
        sent.iter()
            .filter_map(|message| match message {
                Message::Repo(0, RepoMessage::FileSelected(at)) => Some(*at),
                _ => None,
            })
            .collect()
    };
    let moved = |bench: &mut Bench<'_>| {
        let moves =
            |message: &Message| matches!(message, Message::Repo(0, RepoMessage::SelectionMoved(_)));
        bench.sent().iter().filter(|one| moves(one)).count()
    };
    bench.click("commit-file-1");
    for key in ["down", "down", "up"] {
        bench.cx.simulate_keystrokes(key);
        bench.cx.run_until_parked();
    }
    assert_eq!(opened(&mut bench), [1, 2, 3, 2]);
    assert_eq!(moved(&mut bench), 0);

    // Back out, and they are the history's again.
    bench.cx.simulate_keystrokes("escape");
    bench.cx.simulate_keystrokes("down");
    assert_eq!(opened(&mut bench).len(), 4);
    assert_eq!(moved(&mut bench), 1);
}

/// The window gives the keyboard back to what is near when nothing has it, and that must
/// not be the field that was just left.
#[gpui::test]
fn escape_leaves_the_filter_of_the_changes_in_the_whole_window(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let first = bench.bounds("change-0");
    let filter = point(first.center().x, first.top() - px(48.));
    bench.cx.simulate_click(filter, gpui::Modifiers::default());
    bench.cx.simulate_input("graph");
    bench.cx.run_until_parked();
    assert!(!bench.drawn("change-1"), "it was typed in the filter");
    crate::press_keys(bench.cx, "escape");
    assert!(bench.drawn("change-1"));
    crate::press_keys(bench.cx, "escape");
    bench.cx.simulate_input("graph");
    bench.cx.run_until_parked();
    assert!(
        bench.drawn("change-1"),
        "the keyboard was still in the filter"
    );
}

#[gpui::test]
fn escape_empties_the_filter_of_a_commit_and_then_leaves_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::commit());
    // Into the commit, to what can be done with it, and to the filter.
    crate::press_keys(bench.cx, "enter tab tab");
    bench.cx.simulate_input("docs");
    let filter = |bench: &mut Bench<'_>| {
        let app = |model: &Model, _: &gpui::App| model.state().app.repos[0].file_filter.clone();
        bench.model.read_with(bench.cx, app)
    };
    assert_eq!(filter(&mut bench), "docs");
    crate::press_keys(bench.cx, "escape");
    assert_eq!(filter(&mut bench), "");
    bench.cx.simulate_input("j");
    assert_eq!(filter(&mut bench), "j", "the keyboard is still in it");

    // To the list it is for, and from there to the history.
    crate::press_keys(bench.cx, "escape escape down");
    assert!(matches!(
        bench.last(),
        Message::Repo(0, RepoMessage::FileSelected(1))
    ));
    crate::press_keys(bench.cx, "escape down");
    assert!(matches!(
        bench.last(),
        Message::Repo(0, RepoMessage::SelectionMoved(1))
    ));
}

#[gpui::test]
fn tab_goes_from_the_hash_to_the_files_in_a_few_steps(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::commit());
    let hash = sample::commit().app.repos[0].graph.commits[0]
        .id
        .to_string();
    // Into the commit, where the hash is the first control.
    crate::press_keys(bench.cx, "enter enter");
    let copied = bench.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied, Some(hash));
    // What can be done with it, the filter, and the list.
    crate::press_keys(bench.cx, "tab tab tab down");
    assert!(matches!(
        bench.last(),
        Message::Repo(0, RepoMessage::FileSelected(_))
    ));
}

/// They once moved the history behind it, and brought that up instead.
#[gpui::test]
fn the_arrows_move_the_list_on_screen(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("change-0");
    let rows = |bench: &mut Bench<'_>| -> Vec<_> {
        let sent = bench.sent();
        sent.iter()
            .filter_map(opened)
            .map(|row| row.section)
            .collect()
    };
    // In the order drawn: README.md, notes.txt, src/graph.rs.
    bench.cx.simulate_keystrokes("down");
    bench.cx.run_until_parked();
    bench.cx.simulate_keystrokes("down");
    bench.cx.run_until_parked();
    let seen = [Section::Staged, Section::Untracked, Section::Unstaged];
    assert_eq!(rows(&mut bench), seen);
    // It stops at the end, rather than going round or somewhere else.
    bench.cx.simulate_keystrokes("down");
    assert_eq!(rows(&mut bench), seen);

    bench.click("view-1");
    bench.cx.simulate_keystrokes("down");
    assert_eq!(rows(&mut bench), seen, "the history moves now");
}

#[gpui::test]
fn space_stages_the_file_the_arrows_opened(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("change-0");
    bench.cx.simulate_keystrokes("down");
    bench.cx.run_until_parked();
    bench.cx.simulate_keystrokes("space");
    assert!(matches!(
        bench.last(),
        Message::Repo(0, RepoMessage::StageToggleRequested)
    ));
}

#[gpui::test]
fn tab_reaches_the_controls_and_shift_goes_back(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let has = |bench: &mut Bench<'_>| bench.cx.update(|window, cx| window.focused(cx));
    let start = has(&mut bench);
    bench.cx.simulate_keystrokes("tab");
    let first = has(&mut bench);
    bench.cx.simulate_keystrokes("tab");
    let second = has(&mut bench);
    assert!(start != first && first != second);
    bench.cx.simulate_keystrokes("shift-tab");
    assert!(has(&mut bench) == first);
}

// ---- what a screen reader gets ----

/// Everything that is said of the window, one node to a line, and what has the keyboard.
fn heard(bench: &mut Bench<'_>) -> (String, String) {
    bench.cx.simulate_accessibility_activation();
    bench.cx.update(|window, _| window.refresh());
    bench.cx.run_until_parked();
    let tree = bench.cx.update(|window, _| window.debug_a11y_tree_json());
    let tree: serde_json::Value = serde_json::from_str(&tree.expect("there is a tree")).unwrap();
    let nodes = find(&tree, "nodes").and_then(|nodes| nodes.as_object());
    let say = |node: &serde_json::Value| {
        let word = |key| find(node, key).and_then(|word| word.as_str());
        let parts = [word("role"), word("label"), word("value")];
        parts.into_iter().flatten().collect::<Vec<_>>().join(": ")
    };
    let nodes = nodes.expect("it has nodes");
    let had = |key| find(&tree, key).and_then(|focus| focus.as_str());
    let focus = had("active_descendant_focus").or_else(|| had("gpui_focus"));
    let focus = focus.and_then(|id| nodes.get(id)).map(say);
    let all: Vec<_> = nodes.values().map(say).collect();
    (all.join("\n"), focus.unwrap_or_default())
}

fn find<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    let object = value.as_object()?;
    let deeper = || object.values().find_map(|value| find(value, key));
    object.get(key).or_else(deeper)
}

/// It had the names of the files, and neither what happened to them nor any of the
/// text beside them, and was told that the whole window had the keyboard.
#[gpui::test]
fn a_screen_reader_gets_the_files_and_the_lines_of_a_diff(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let (all, focus) = heard(&mut bench);
    assert!(all.contains(", changed, in the commit"), "{all}");
    assert!(all.contains(", added: "), "{all}");
    assert!(all.contains(", removed: "), "{all}");
    assert!(focus.contains(", changed, "), "{focus}");
}

#[gpui::test]
fn a_screen_reader_follows_the_selected_commit(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::history(100_000));
    let (all, focus) = heard(&mut bench);
    let rows = all.lines().filter(|line| line.starts_with("ListBoxOption"));
    assert!(rows.count() < 100, "only what is on screen");
    assert!(focus.starts_with("ListBoxOption"), "{focus}");
}

/// The column and the window have the keyboard of what is pressed in them.
#[gpui::test]
fn a_menu_of_the_right_button_has_the_keyboard(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    for place in ["change-0", "diff-row-1"] {
        let at = bench.at(place);
        let (right, none) = (gpui::MouseButton::Right, Modifiers::default());
        bench.cx.simulate_mouse_down(at, right, none);
        bench.cx.simulate_mouse_up(at, right, none);
        assert!(bench.drawn("menu"), "{place}");
        bench.cx.simulate_keystrokes("escape");
        assert!(!bench.drawn("menu"), "{place}");
    }
}

/// Windows acts on a press on one of its buttons, if nothing here stops it. What is in the
/// rest of the bar is pressed itself, and does not move the window.
#[gpui::test]
#[cfg_attr(not(target_os = "windows"), ignore = "the system draws its buttons")]
fn a_press_on_a_caption_button_is_left_to_windows(cx: &mut TestAppContext) {
    let mut asking = sample::changed();
    asking.app.shortcuts_open = true;
    for (state, covered) in [(sample::pull_requests(), false), (asking, true)] {
        let mut bench = bench(cx, state);
        assert_eq!(bench.drawn("layer"), covered);
        for button in ["caption-minimize", "caption-maximize", "caption-close"] {
            assert!(bench.leaves_a_press(button), "{button}, covered: {covered}");
        }
        if covered {
            // Its cross is red under the pointer, so nothing is over it.
            let red = gpui::Background::from(gpui::rgb(0xc42b1c));
            let quads = bench.cx.update(|window, _| window.painted_quads());
            assert!(quads.iter().any(|quad| quad.background == red));
            continue;
        }
        for cell in [
            "bar-menus",
            "bar-repository",
            "bar-branch",
            "bar-sync",
            "bar-sync-more",
            "bar-search",
            "bar-pull-requests",
            "bar-settings",
        ] {
            assert!(!bench.leaves_a_press(cell), "{cell}");
        }
    }
}

#[gpui::test]
fn the_list_of_pull_requests_opens_when_it_is_asked_for(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    assert!(!bench.drawn("picker"));
    let model = bench.model.clone();
    let ask = |_: &mut Model, cx: &mut Context<Model>| cx.emit(crate::model::PullRequestsWanted);
    bench.cx.update(|_, cx| model.update(cx, ask));
    assert!(bench.drawn("picker"));
}

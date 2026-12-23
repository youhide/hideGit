//! The changes view, driven by the pointer and the keyboard, and what it sent.

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use hidegit_app::Hidegit;
use hidegit_app::state::{Section, StagingRow};
use hidegit_core::model::{CommitDetail, RepoState};

use super::*;
use crate::sample;

struct Bench<'a> {
    model: Entity<Model>,
    view: Entity<Changes>,
    cx: &'a mut VisualTestContext,
}

fn bench(cx: &mut TestAppContext, state: Hidegit) -> Bench<'_> {
    cx.update(crate::init);
    let model = cx.new(|cx| Model::fixed(state, cx));
    let (view, cx) = cx.add_window_view({
        let model = model.clone();
        |window, cx| Changes::new(model, window, cx)
    });
    Bench { model, view, cx }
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

    /// What was sent about the repository, leaving out where the keyboard is.
    fn sent(&mut self) -> Vec<RepoMessage> {
        self.model.read_with(self.cx, |model, _| {
            model
                .sent()
                .iter()
                .filter_map(|message| match message {
                    Message::Repo(0, RepoMessage::EditingChanged(_)) => None,
                    Message::Repo(0, message) => Some(message.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    /// The selector of the row that `path` has.
    fn row_of(&mut self, path: &str) -> &'static str {
        let at = self.view.read_with(self.cx, |view, _| {
            let mut files = view.files.iter();
            files.position(|file| file.path == Path::new(path))
        });
        format!("change-{}", at.expect("it is listed")).leak()
    }

    /// What the open menu has in it.
    fn menu(&mut self) -> String {
        self.view.read_with(self.cx, |view, cx| {
            let menu = view.menu.as_ref().map(|(menu, _)| menu.read(cx));
            format!("{menu:?}")
        })
    }

    fn type_in(&mut self, field: fn(&Changes) -> &Entity<TextField>, text: &str) {
        self.view.update_in(self.cx, |view, window, cx| {
            field(view).focus_handle(cx).focus(window, cx);
        });
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }
}

fn unstaged_only() -> Hidegit {
    let mut state = sample::changed();
    state.app.repos[0].status.staged.clear();
    state
}

/// `README.md` is staged whole, `src/graph.rs` in part, and `notes.txt` is new.
#[gpui::test]
fn a_checkbox_ticks_and_unticks_and_does_not_open_the_file(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("change-staged-0");
    bench.click("change-staged-1");
    bench.click("change-staged-2");
    let sent = bench.sent();
    assert!(
        matches!(
            &sent[..],
            [
                RepoMessage::Ticked(readme, false),
                RepoMessage::Ticked(notes, true),
                RepoMessage::Ticked(graph, true),
            ] if readme == &[Path::new("README.md")]
                && notes == &[Path::new("notes.txt")]
                && graph == &[Path::new("src/graph.rs")]
        ),
        "{sent:?}"
    );
}

#[gpui::test]
fn pressing_a_file_opens_what_is_left_to_stage_in_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("change-2");
    assert!(matches!(
        bench.sent()[..],
        [RepoMessage::StagingRowSelected(StagingRow {
            section: Section::Unstaged,
            index: 0
        })]
    ));
}

#[gpui::test]
fn the_checkbox_above_them_all_takes_only_what_the_filter_shows(cx: &mut TestAppContext) {
    let mut bench = bench(cx, unstaged_only());
    bench.type_in(|view| &view.filter, "GRAPH");
    bench.click("changes-all");
    let sent = bench.sent();
    assert!(
        matches!(&sent[..], [RepoMessage::Ticked(paths, false)]
            if paths == &[Path::new("src/graph.rs")]),
        "{sent:?}"
    );
    // And the same press again takes it back.
    bench.click("changes-all");
    let sent = bench.sent();
    assert!(
        matches!(&sent[..], [_, RepoMessage::Ticked(paths, true)]
            if paths == &[Path::new("src/graph.rs")]),
        "{sent:?}"
    );
}

#[gpui::test]
fn a_filter_says_how_many_files_it_leaves_out(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let counted = |bench: &mut Bench<'_>| {
        bench.view.read_with(bench.cx, |view, _| {
            view.counted(false, &Catalogue::default())
        })
    };
    assert_eq!(counted(&mut bench), "3 changed files");
    bench.type_in(|view| &view.filter, "graph");
    assert_eq!(counted(&mut bench), "1 of 3 changed files");
}

#[gpui::test]
fn escape_clears_the_filter_and_then_leaves_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.type_in(|view| &view.filter, "graph");
    let left = |bench: &mut Bench<'_>| {
        bench.cx.simulate_keystrokes("escape");
        bench.cx.run_until_parked();
        bench.view.update_in(bench.cx, |view, window, cx| {
            let has_keys = view.filter.focus_handle(cx).is_focused(window);
            (view.files.len(), has_keys)
        })
    };
    assert_eq!(left(&mut bench), (3, true));
    assert_eq!(left(&mut bench), (3, false));
}

#[gpui::test]
fn a_message_and_enter_commit_what_is_staged(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("commit");
    assert!(bench.sent().is_empty(), "not without a message");

    bench.type_in(|view| &view.subject, "fix");
    bench.cx.simulate_keystrokes("enter");
    assert!(matches!(
        bench.sent().last(),
        Some(RepoMessage::CommitRequested)
    ));
}

#[gpui::test]
fn with_nothing_staged_the_button_commits_everything(cx: &mut TestAppContext) {
    let mut bench = bench(cx, unstaged_only());
    bench.type_in(|view| &view.subject, "fix");
    bench.click("commit");
    assert!(matches!(
        bench.sent().last(),
        Some(RepoMessage::CommitAllRequested)
    ));
}

#[gpui::test]
fn nothing_can_be_committed_in_the_middle_of_a_rebase(cx: &mut TestAppContext) {
    let mut state = sample::changed();
    state.app.repos[0].state = RepoState::Rebasing;
    state.app.repos[0].draft.subject = "fix".to_owned();
    let mut bench = bench(cx, state);
    bench.click("commit");
    assert!(bench.sent().is_empty());
}

/// The state writes the message in, and the fields have to show it.
#[gpui::test]
fn amending_brings_the_last_message_back(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("commit-amend");
    // Read from the repository, which has no task to run here.
    let commit = bench.model.read_with(bench.cx, |model, _| {
        model.state().app.repos[0].graph.commits[0].clone()
    });
    let read = RepoMessage::AmendedRead(Box::new(Ok(Some(CommitDetail {
        commit,
        changes: Vec::new(),
        stats: Default::default(),
    }))));
    bench.cx.update(|window, cx| {
        bench.model.update(cx, |model, cx| {
            model.send(Message::Repo(0, read), window, cx);
        });
    });
    bench.cx.run_until_parked();
    let subject = bench
        .view
        .read_with(bench.cx, |view, cx| view.subject.read(cx).text().to_owned());
    assert_eq!(subject, "commit 0");
}

/// Git leaves what is inside as it is, so there is nothing to offer.
#[gpui::test]
fn a_repository_of_its_own_is_not_offered_to_be_discarded(cx: &mut TestAppContext) {
    let mut state = sample::changed();
    state.app.repos[0].status.nested = vec!["notes.txt".into()];
    let mut bench = bench(cx, state);
    bench.press("change-1", MouseButton::Right);
    // The last one in the menu, which is another one here.
    bench.cx.simulate_keystrokes("up enter");
    bench.cx.run_until_parked();
    let sent = bench.sent();
    assert!(
        !(sent.iter()).any(|message| matches!(message, RepoMessage::DiscardRequested(_))),
        "{sent:?}"
    );
}

#[gpui::test]
fn the_right_button_offers_to_discard_and_it_asks_first(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.press("change-1", MouseButton::Right);
    // It is new, and Git has no copy of it.
    let offered = bench.menu();
    assert!(offered.contains("Delete…") && !offered.contains("Discard"));
    bench.cx.simulate_keystrokes("up enter");
    bench.cx.run_until_parked();
    assert!(matches!(
        &bench.sent()[..],
        [RepoMessage::DiscardRequested(paths)] if paths == &[Path::new("notes.txt")]
    ));
    assert!(bench.model.read_with(bench.cx, |model, _| {
        model.state().app.confirming.is_some()
    }));
    bench.press("change-2", MouseButton::Right);
    let offered = bench.menu();
    assert!(offered.contains("Discard changes…") && !offered.contains("Delete…"));
}

#[gpui::test]
fn the_last_commit_is_undone_from_the_composer(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::committed());
    bench.click("undo-commit");
    assert!(matches!(
        bench.sent()[..],
        [RepoMessage::UndoCommitRequested]
    ));
}

#[gpui::test]
fn what_is_listed_can_be_stashed_from_above_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("changes-stash");
    bench.click("menu-item-1");
    let prompt = bench.model.read_with(bench.cx, |model, _| {
        model.sent().iter().find_map(|message| match message {
            Message::PromptRequested(prompt) => Some(prompt.kind.clone()),
            _ => None,
        })
    });
    let expected = hidegit_app::state::PromptKind::StashPush {
        include_untracked: true,
    };
    assert_eq!(prompt, Some(expected));
}

#[gpui::test]
fn files_in_conflict_cannot_be_stashed(cx: &mut TestAppContext) {
    let state = sample::conflicted();
    let bench = bench(cx, state);
    bench.cx.run_until_parked();
    assert!(bench.cx.debug_bounds("changes-all").is_some());
    assert!(bench.cx.debug_bounds("changes-stash").is_none());
}

/// Only the box did it, which is sixteen pixels wide.
#[gpui::test]
fn the_words_beside_a_checkbox_tick_it_too(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let words = bench.cx.debug_bounds("commit-sign-off-worded").unwrap();
    let on_them = gpui::point(words.right() - px(4.), words.center().y);
    bench.cx.simulate_click(on_them, Modifiers::default());
    bench.cx.run_until_parked();
    // And the box once, not twice.
    bench.click("commit-sign-off");
    assert!(matches!(
        bench.sent()[..],
        [
            RepoMessage::SignOffToggled(true),
            RepoMessage::SignOffToggled(false)
        ]
    ));
}

#[gpui::test]
fn a_filter_that_matches_nothing_has_no_checkbox_that_does_nothing(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    assert!(bench.cx.debug_bounds("changes-all").is_some());
    bench.type_in(|view| &view.filter, "nothing is called that");
    assert!(bench.cx.debug_bounds("changes-all").is_none());
}

/// It opened at the pointer and lay over the button and what is beside it.
#[gpui::test]
fn the_menu_of_a_button_opens_below_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let button = bench.cx.debug_bounds("changes-stash").unwrap();
    bench.click("changes-stash");
    let menu = bench.cx.debug_bounds("menu").expect("it is open");
    assert!(menu.top() >= button.bottom(), "{menu:?} {button:?}");
}

/// "Delete…" is in that menu, and the row that was lit was another one.
#[gpui::test]
fn the_file_that_a_menu_is_about_is_known_until_it_closes(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    let about = |bench: &mut Bench<'_>| {
        bench
            .view
            .read_with(bench.cx, |view, _| view.menu_of.clone())
    };
    bench.press("change-1", MouseButton::Right);
    assert_eq!(about(&mut bench), Some("notes.txt".into()));
    bench.cx.simulate_keystrokes("escape");
    bench.cx.run_until_parked();
    assert_eq!(about(&mut bench), None);
    bench.click("changes-stash");
    assert_eq!(about(&mut bench), None);
}

/// Presses the entry of the open menu that is called `label`.
fn choose(bench: &mut Bench<'_>, label: &str) {
    let at = bench.view.read_with(bench.cx, |view, cx| {
        let (menu, _) = view.menu.as_ref().expect("a menu is open");
        menu.read(cx).place_of(label).expect("it is in the menu")
    });
    bench.click(format!("menu-item-{at}").leak());
}

#[gpui::test]
fn a_new_file_can_be_ignored_alone_or_with_all_like_it(cx: &mut TestAppContext) {
    let mut state = sample::changed();
    let new = ["notes.txt", "src/.DS_Store", "Makefile", "logs/"];
    state.app.repos[0].status.untracked = new.map(Into::into).into();
    state.app.repos[0].status.staged.clear();
    state.app.repos[0].status.unstaged = vec![hidegit_app::fixtures::change(
        "a.rs",
        ChangeStatus::Modified,
    )];
    let mut bench = bench(cx, state);
    for (row, label, line) in [
        ("notes.txt", "Ignore file (add to .gitignore)", "/notes.txt"),
        ("notes.txt", "Ignore all .txt files", "*.txt"),
        ("src/.DS_Store", "Ignore every .DS_Store", ".DS_Store"),
        ("logs/", "Ignore folder (add to .gitignore)", "/logs/"),
    ] {
        let row = bench.row_of(row);
        bench.press(row, MouseButton::Right);
        choose(&mut bench, label);
        let sent = bench.sent();
        let Some(RepoMessage::Ignored(rule)) = sent.last() else {
            panic!("{label}: {sent:?}");
        };
        assert_eq!(rule.line(), line);
    }
    // Every other file called so is somebody else's.
    let row = bench.row_of("Makefile");
    bench.press(row, MouseButton::Right);
    assert!(!bench.menu().contains("Ignore every"));
    bench.cx.simulate_keystrokes("escape");
    // Git goes on with what it has, whatever `.gitignore` says.
    let row = bench.row_of("a.rs");
    bench.press(row, MouseButton::Right);
    let offered = bench.menu();
    assert!(offered.contains("already in Git") && !offered.contains("Ignore all"));
}

#[gpui::test]
fn a_path_is_copied_whole_or_as_it_is_in_the_repository(cx: &mut TestAppContext) {
    let state = sample::changed();
    let root = state.app.repos[0].path.clone();
    let mut bench = bench(cx, state);
    let native = |path: &Path| match cfg!(windows) {
        true => path.display().to_string().replace('/', "\\"),
        false => path.display().to_string(),
    };
    for (label, path) in [
        ("Copy path", root.join("src/graph.rs")),
        ("Copy relative path", "src/graph.rs".into()),
    ] {
        let row = bench.row_of("src/graph.rs");
        bench.press(row, MouseButton::Right);
        choose(&mut bench, label);
        let copied = bench.cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied, Some(native(&path)));
    }
}

#[gpui::test]
fn a_file_that_would_run_is_not_offered_to_its_program(cx: &mut TestAppContext) {
    let mut state = sample::changed();
    state.app.repos[0].status.untracked = vec!["setup.command".into(), "notes.txt".into()];
    let mut bench = bench(cx, state);
    for (name, is_off) in [("setup.command", true), ("notes.txt", false)] {
        let row = bench.row_of(name);
        bench.press(row, MouseButton::Right);
        let offered = bench.menu();
        assert!(offered.contains("Open with default program"));
        assert_eq!(offered.contains("it could run"), is_off, "{name}");
        bench.cx.simulate_keystrokes("escape");
        bench.cx.run_until_parked();
    }
}

#[gpui::test]
fn everything_listed_can_be_discarded_from_above_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("changes-discard-all");
    let discarded = |bench: &mut Bench<'_>| match bench.sent().pop() {
        Some(RepoMessage::DiscardAllRequested(Some(paths))) => paths,
        other => panic!("{other:?}"),
    };
    assert_eq!(discarded(&mut bench).len(), 3);
    // What the filter hides stays.
    bench.type_in(|view| &view.filter, "graph");
    bench.click("changes-discard-all");
    assert_eq!(discarded(&mut bench), [Path::new("src/graph.rs")]);
}

#[gpui::test]
fn the_right_button_above_the_files_is_about_all_of_them(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.press("changes-heading", MouseButton::Right);
    let is_stashing = bench.view.read_with(bench.cx, |view, _| view.is_stashing);
    assert!(!is_stashing, "the button of the stash did not open this");
    let menu = bench.menu();
    assert!(menu.contains("Discard all changes…"), "{menu}");
    bench.click("menu-item-3");
    assert!(matches!(
        bench.sent().pop(),
        Some(RepoMessage::DiscardAllRequested(Some(_)))
    ));
}

#[gpui::test]
fn files_in_conflict_cannot_be_discarded_as_a_whole(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    bench.cx.run_until_parked();
    assert!(bench.cx.debug_bounds("changes-discard-all").is_none());
    bench.press("changes-heading", MouseButton::Right);
    let menu = bench.menu();
    assert!(menu.contains("Discard all changes…"), "{menu}");
    let before = bench.sent().len();
    bench.click("menu-item-0");
    assert_eq!(bench.sent().len(), before, "it is off");
}

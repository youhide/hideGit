//! The resolver in the window, by keyboard and pointer.

use gpui::{Modifiers, TestAppContext, VisualTestContext, point, size};
use hidegit_app::Hidegit;
use hidegit_app::conflicts::{OnDisk, Version, Whole};
use hidegit_app::keymap::Keymap;
use hidegit_app::state::Selection;

use hidegit_core::model::ConflictKind;
use hidegit_core::ops::Take;

use super::*;
use crate::shell::Shell;
use crate::{keys, sample};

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
    cx.simulate_resize(size(px(1280.), px(800.)));
    cx.run_until_parked();
    Bench { model, cx }
}

impl Bench<'_> {
    fn click(&mut self, selector: &'static str) {
        let at = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} was not drawn"))
            .center();
        self.cx.simulate_click(at, Modifiers::default());
        self.cx.run_until_parked();
    }

    fn keys(&mut self, keys: &str) {
        crate::press_keys(self.cx, keys);
    }

    fn drawn(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn open<T>(&mut self, read: impl FnOnce(&Open) -> T) -> T {
        self.model.read_with(self.cx, |model, _| {
            read(model.state().app.repos[0].resolver.as_ref().expect("open"))
        })
    }

    fn chosen(&mut self, at: usize) -> Resolution {
        self.open(|open| open.resolutions[at].clone())
    }

    /// Whether the last thing sent was that the file is done with.
    fn marked(&mut self) -> bool {
        self.model.read_with(self.cx, |model, _| {
            let last = model.sent().last();
            matches!(
                last,
                Some(Message::Repo(0, RepoMessage::ConflictMarkedResolved))
            )
        })
    }
}

#[gpui::test]
fn a_side_is_taken_and_can_be_given_back(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    assert!(bench.drawn("resolver.undecided"));
    assert!(!bench.drawn("start-over"));
    bench.click("take-ours");
    assert_eq!(bench.chosen(0), Resolution::Ours);
    assert!(!bench.drawn("start-over"), "on to the next one");
    bench.click("conflict-previous");
    // From here on it is changed, and stays where it is.
    for (button, expected) in [
        ("take-theirs", Resolution::Theirs),
        ("take-both", Resolution::Both),
        ("start-over", Resolution::Unresolved),
    ] {
        bench.click(button);
        assert_eq!(bench.chosen(0), expected);
    }
    assert!(bench.drawn("resolver.undecided"));
}

#[gpui::test]
fn typing_in_the_result_decides_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    bench.click("take-ours");
    bench.click("conflict-previous");
    bench.click("text-field-area");
    // Letters that are shortcuts elsewhere, `j` and `k` among them.
    bench.keys("secondary-a");
    bench.cx.simulate_input("jk s\n");
    assert_eq!(
        bench.chosen(0),
        Resolution::Custom(vec!["jk s\n".to_owned()])
    );
    assert!(bench.drawn("resolver.edited"));
    let sent = bench
        .model
        .read_with(bench.cx, |model, _| model.sent().len());

    // The caret stays where it was typed to: the field is not written over by
    // the answer to its own edit.
    bench.keys("left left");
    bench.cx.simulate_input("!");
    assert_eq!(
        bench.chosen(0),
        Resolution::Custom(vec!["jk !s\n".to_owned()])
    );
    let now = bench
        .model
        .read_with(bench.cx, |model, _| model.sent().len());
    assert_eq!(now, sent + 1, "the arrows moved the caret and nothing else");

    // Taking a side writes over what was typed.
    bench.click("take-theirs");
    assert_eq!(bench.chosen(0), Resolution::Theirs);
    assert!(!bench.drawn("resolver.edited"));
}

#[gpui::test]
fn emptying_the_result_removes_the_part(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    bench.click("take-ours");
    bench.click("conflict-previous");
    bench.click("text-field-area");
    bench.keys("secondary-a backspace");
    assert_eq!(bench.chosen(0), Resolution::Custom(Vec::new()));
    assert!(bench.drawn("resolver.removed"));

    // Ours has nothing here, and taking it says the same.
    bench.keys("secondary-]");
    bench.click("take-ours");
    bench.click("conflict-previous");
    assert!(bench.drawn("resolver.removed"));
}

#[gpui::test]
fn the_shortcut_goes_on_while_the_result_is_typed_in(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    bench.click("text-field-area");
    bench.cx.simulate_input("first\n");
    bench.keys("secondary-]");
    assert_eq!(bench.open(|open| open.focused), 1);
    bench.cx.simulate_input("second\n");
    bench.keys("secondary-[");
    bench.cx.simulate_input("more\n");
    let typed = |lines: &[&str]| Resolution::Custom(lines.iter().map(|l| (*l).into()).collect());
    assert_eq!(bench.chosen(0), typed(&["first\n", "more\n"]));
    assert_eq!(bench.chosen(1), typed(&["second\n"]));
}

#[gpui::test]
fn the_buttons_step_and_stop_at_the_ends(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    bench.click("conflict-previous");
    assert_eq!(bench.open(|open| open.focused), 0);
    for expected in [1, 2, 2] {
        bench.click("conflict-next");
        assert_eq!(bench.open(|open| open.focused), expected);
    }
}

#[gpui::test]
fn a_file_is_marked_resolved_once_everything_in_it_is_decided(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    for _ in 0..3 {
        bench.click("mark-resolved");
        assert!(!bench.marked());
        bench.click("take-theirs");
    }
    bench.click("mark-resolved");
    assert!(bench.marked());
}

#[gpui::test]
fn the_conflict_that_is_left_is_a_press_away(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    bench.click("conflict-next");
    bench.click("take-ours");
    assert_eq!(bench.open(|open| open.focused), 2);
    bench.click("conflicts-left");
    assert_eq!(bench.open(|open| open.focused), 0);
    bench.click("conflicts-left");
    bench.click("take-ours");
    assert_eq!(bench.open(|open| open.focused), 0);
    // The only one is on screen, so there is nowhere to go.
    assert!(!bench.drawn("conflicts-left"));
}

#[gpui::test]
fn a_decision_is_taken_back_with_the_keyboard(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    bench.keys("enter tab tab tab tab tab space space");
    bench.keys("secondary-z");
    assert_eq!(bench.open(|open| open.focused), 1);
    assert_eq!(bench.chosen(1), Resolution::Unresolved);
    assert_eq!(bench.chosen(0), Resolution::Ours);
    // And decided again from the same button.
    bench.keys("space");
    assert_eq!(bench.chosen(1), Resolution::Ours);
}

#[gpui::test]
fn a_file_that_changed_on_disk_is_read_again_from_the_note(cx: &mut TestAppContext) {
    let mut state = sample::conflicted();
    assert!(!bench(cx, sample::conflicted()).drawn("resolver-changed"));
    state.app.repos[0].resolver.as_mut().unwrap().changed = true;
    let mut bench = bench(cx, state);
    assert!(bench.drawn("resolver-changed"));
    bench.click("read-again");
    let last = bench
        .model
        .read_with(bench.cx, |model, _| model.sent().last().cloned());
    assert!(matches!(
        last,
        Some(Message::Repo(0, RepoMessage::ConflictReadAgain))
    ));
}

#[gpui::test]
fn in_a_small_window_the_result_goes_under_the_sides(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    let panes = |bench: &mut Bench<'_>| {
        ["pane-ours", "pane-result", "pane-theirs"].map(|pane| bench.cx.debug_bounds(pane).unwrap())
    };
    let [ours, result, theirs] = panes(&mut bench);
    assert!(ours.right() <= result.left() && result.right() <= theirs.left());

    bench.cx.simulate_resize(size(px(900.), px(560.)));
    bench.cx.run_until_parked();
    let [ours, result, theirs] = panes(&mut bench);
    assert!(ours.right() <= theirs.left() && ours.bottom() <= result.top());
    assert!(result.size.width > ours.size.width);
    for button in ["take-both", "mark-resolved"] {
        let button = bench.cx.debug_bounds(button).unwrap();
        assert!(button.right() <= px(900.) && button.bottom() <= px(560.));
    }
}

#[gpui::test]
fn a_side_is_shown_with_what_is_around_it_and_to_its_end(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    let line = |bench: &mut Bench<'_>, line| bench.cx.debug_bounds(line).unwrap();
    assert!(line(&mut bench, "before-0").bottom() <= line(&mut bench, "ours-0").top());
    // Only the lines next to it: the file has two more conflicts below.
    assert!(line(&mut bench, "after-1").top() >= line(&mut bench, "ours-4").bottom());
    assert!(!bench.drawn("after-2"));

    // One that a side deleted is where it was.
    bench.click("conflict-next");
    let (before, gone) = (line(&mut bench, "before-1"), line(&mut bench, "deleted-0"));
    assert_eq!(gone.top(), before.bottom());

    // A long line goes on below, and not out of the pane.
    bench.click("conflict-next");
    let (short, long) = (line(&mut bench, "ours-0"), line(&mut bench, "theirs-0"));
    assert_eq!(short.size.height, px(CODE_LINE));
    assert!(long.size.height > px(CODE_LINE));
    let pane = line(&mut bench, "pane-theirs");
    assert!(long.right() <= pane.right());
}

#[gpui::test]
fn a_file_read_again_shows_what_is_in_it_now(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    assert!(bench.drawn("ours-4"));
    let file = "<<<<<<< HEAD\nshort\n=======\nother\n>>>>>>> main\n";
    let file = hidegit_core::conflict::parse(file).unwrap();
    let loaded = Box::new(Ok(("src/lanes.rs".into(), file)));
    let model = bench.model.clone();
    bench.cx.update(|window, cx| {
        let message = Message::Repo(0, RepoMessage::ConflictFileLoaded(loaded));
        model.update(cx, |model, cx| model.send(message, window, cx));
    });
    bench.cx.run_until_parked();
    assert!(bench.drawn("ours-0") && !bench.drawn("ours-4"));
}

#[gpui::test]
fn only_what_replays_a_commit_explains_the_sides(cx: &mut TestAppContext) {
    let mut merging = bench(cx, sample::conflicted());
    assert!(!merging.drawn("resolver-note"));
    let mut state = sample::conflicted();
    state.app.repos[0].state = RepoState::Rebasing;
    let mut rebasing = bench(cx, state);
    assert!(rebasing.drawn("resolver-note"));
}

const FILE: Option<Version> = Some(Version::File {
    bytes: 2_048,
    picture: None,
});

/// What is offered for a path, in the order it is drawn.
fn offered(
    cx: &mut TestAppContext,
    kind: ConflictKind,
    sides: [Option<Version>; 2],
    disk: OnDisk,
) -> Vec<&'static str> {
    let mut bench = bench(cx, sample::whole("logo.bin", kind, sides, disk));
    assert!(bench.drawn("whole") && !bench.drawn("resolver"));
    let all = [
        "whole-ours",
        "whole-theirs",
        "whole-parts",
        "whole-disk",
        "whole-delete",
    ];
    all.into_iter()
        .filter(|button| bench.drawn(button))
        .collect()
}

#[gpui::test]
fn every_kind_of_conflict_offers_what_git_would_do(cx: &mut TestAppContext) {
    use ConflictKind::*;

    let both = offered(cx, BothModified, [FILE, FILE], OnDisk::Ready);
    assert_eq!(both, ["whole-ours", "whole-theirs", "whole-disk"]);
    let text = offered(cx, BothModified, [FILE, FILE], OnDisk::Parts);
    assert_eq!(text, ["whole-ours", "whole-theirs", "whole-parts"]);
    let broken = OnDisk::Broken("line 3".to_owned());
    let broken = offered(cx, BothAdded, [FILE, FILE], broken);
    assert_eq!(broken, ["whole-ours", "whole-theirs"]);
    let latin = offered(cx, BothModified, [FILE, FILE], OnDisk::Encoded);
    assert_eq!(latin, ["whole-ours", "whole-theirs"]);
    let deleted = offered(cx, DeletedByUs, [None, FILE], OnDisk::Ready);
    assert_eq!(deleted, ["whole-theirs", "whole-disk", "whole-delete"]);
    // Taking ours would stage the markers Git put into it.
    let renamed = offered(cx, AddedByUs, [Some(Version::Marked), None], OnDisk::Parts);
    assert_eq!(renamed, ["whole-parts", "whole-delete"]);
    let gone = offered(cx, BothDeleted, [None, None], OnDisk::Nothing);
    assert_eq!(gone, ["whole-delete"]);
}

#[test]
fn a_file_one_side_has_is_kept_by_a_button_that_is_there() {
    let whole = |kind, ours, theirs| Whole {
        path: "a.txt".into(),
        kind,
        ours,
        theirs,
        disk: OnDisk::Parts,
    };
    let keeps = |whole| super::whole::keeps(&whole);
    let ours = whole(ConflictKind::AddedByUs, FILE, None);
    assert_eq!(keeps(ours), Some("whole.keep.ours"));
    let theirs = whole(ConflictKind::AddedByThem, None, FILE);
    assert_eq!(keeps(theirs), Some("whole.keep.theirs"));
    // It cannot be taken, and what the side itself says is the way.
    let marked = whole(ConflictKind::AddedByUs, Some(Version::Marked), None);
    assert_eq!(keeps(marked), None);
}

#[gpui::test]
fn a_whole_file_is_settled_by_its_buttons(cx: &mut TestAppContext) {
    let kind = ConflictKind::DeletedByThem;
    let state = || sample::whole("logo.bin", kind, [FILE, None], OnDisk::Ready);
    let press = |cx: &mut TestAppContext, button| {
        let mut bench = bench(cx, state());
        bench.click(button);
        let sent = bench
            .model
            .read_with(bench.cx, |model, _| model.sent().last().cloned());
        match sent {
            Some(Message::Repo(0, message)) => message,
            other => panic!("{other:?}"),
        }
    };
    assert!(matches!(
        press(cx, "whole-ours"),
        RepoMessage::ConflictTaken(Take::Ours)
    ));
    assert!(matches!(
        press(cx, "whole-delete"),
        RepoMessage::ConflictTaken(Take::Neither)
    ));
    assert!(matches!(
        press(cx, "whole-disk"),
        RepoMessage::ConflictTakenAsIs
    ));
}

#[gpui::test]
fn a_text_file_can_be_settled_whole_and_back(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    bench.click("take-ours");
    bench.click("whole-file");
    let whole = Whole {
        path: "src/lanes.rs".into(),
        kind: ConflictKind::BothModified,
        ours: FILE,
        theirs: FILE,
        disk: OnDisk::Parts,
    };
    let send = |bench: &mut Bench<'_>, message| {
        let model = bench.model.clone();
        bench.cx.update(|window, cx| {
            model.update(cx, |model, cx| {
                model.send(Message::Repo(0, message), window, cx)
            });
        });
        bench.cx.run_until_parked();
    };
    let file = bench.open(|open| open.file.clone());
    send(
        &mut bench,
        RepoMessage::ConflictWholeLoaded(Box::new(whole)),
    );
    assert!(bench.drawn("whole") && !bench.drawn("resolver"));
    let loaded = Ok(("src/lanes.rs".into(), file));
    send(
        &mut bench,
        RepoMessage::ConflictFileLoaded(Box::new(loaded)),
    );
    assert!(bench.drawn("resolver") && !bench.drawn("whole"));
    assert_eq!(
        bench.chosen(0),
        Resolution::Ours,
        "what was decided is kept"
    );
}

#[gpui::test]
fn a_commit_that_is_selected_is_shown_instead(cx: &mut TestAppContext) {
    let mut state = sample::conflicted();
    let id = state.app.repos[0].graph.commits[0].id;
    state.app.repos[0].selection = Some(Selection::Commit(id));
    let mut bench = bench(cx, state);
    assert!(!bench.drawn("resolver"));
}

#[gpui::test]
fn a_long_side_is_only_drawn_where_it_is_seen(cx: &mut TestAppContext) {
    let many: String = (0..20_000).map(|at| format!("line {at}\n")).collect();
    let marked = format!("<<<<<<< HEAD\n{many}=======\nshort\n>>>>>>> main\n");
    let mut state = sample::conflicted();
    let file = hidegit_core::conflict::parse(&marked).unwrap();
    state.app.repos[0].resolver = Some(Open::new("src/lanes.rs".into(), file));
    let mut bench = bench(cx, state);
    assert!(bench.drawn("ours-0") && !bench.drawn("ours-60"));
    let pane = bench.cx.debug_bounds("pane-ours").unwrap();
    for by in [100., 1200.] {
        bench.cx.simulate_event(gpui::ScrollEvent {
            position: pane.center(),
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-by))),
            ..Default::default()
        });
        bench.cx.run_until_parked();
    }
    assert!(!bench.drawn("ours-0") && bench.drawn("ours-66"));

    // Another conflict starts from its top.
    let file = hidegit_core::conflict::parse(&marked.replace("line", "row")).unwrap();
    let loaded = Ok(("Cargo.lock".into(), file));
    let message = RepoMessage::ConflictFileLoaded(Box::new(loaded));
    let model = bench.model.clone();
    bench.cx.update(|window, cx| {
        model.update(cx, |model, cx| {
            model.send(Message::Repo(0, message), window, cx)
        });
    });
    bench.cx.run_until_parked();
    assert!(bench.drawn("ours-0"));
}

#[gpui::test]
fn a_file_is_resolved_without_the_pointer(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    let has = |bench: &mut Bench<'_>| bench.cx.update(|window, cx| window.focused(cx));
    let list = has(&mut bench);
    // The conflicts that are left, ours, the result, theirs, the next conflict, and what
    // to take. The keyboard stays there as one conflict after the other is decided.
    bench.keys("enter tab tab tab tab tab");
    for (at, next) in [(0, 1), (1, 2), (2, 2)] {
        bench.keys("space");
        assert_eq!(bench.chosen(at), Resolution::Ours);
        assert_eq!(bench.open(|open| open.focused), next);
    }
    // Theirs, both, starting over, the whole file, and being done.
    bench.keys("tab tab tab tab tab enter");
    assert!(bench.marked());
    bench.keys("escape");
    assert!(has(&mut bench) == list, "back in the list");
}

/// It once left the keyboard at the top of the window.
#[gpui::test]
fn a_button_that_goes_away_leaves_the_keyboard_where_it_was(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::conflicted());
    bench.keys("enter tab tab tab tab tab space secondary-[");
    bench.keys("tab tab tab space");
    assert!(!bench.drawn("start-over"));
    assert_eq!(bench.chosen(0), Resolution::Unresolved);
    bench.keys("tab tab tab");
    bench.cx.simulate_input("typed");
    let typed = Resolution::Custom(vec!["typed".to_owned()]);
    assert_eq!(bench.chosen(0), typed, "the third control is the result");
    // Out of the field, and on from there.
    bench.keys("escape tab tab tab tab tab tab space");
    assert_eq!(bench.chosen(0), Resolution::Ours);
}

#[gpui::test]
fn a_long_side_is_read_with_the_keyboard(cx: &mut TestAppContext) {
    let many: String = (0..200).map(|at| format!("line {at}\n")).collect();
    let marked = format!("<<<<<<< HEAD\n{many}=======\nshort\n>>>>>>> main\n");
    let mut state = sample::conflicted();
    let file = hidegit_core::conflict::parse(&marked).unwrap();
    state.app.repos[0].resolver = Some(Open::new("src/lanes.rs".into(), file));
    let mut bench = bench(cx, state);
    bench.keys("enter pagedown pagedown");
    assert!(!bench.drawn("ours-0") && !bench.drawn("ours-199"));
    bench.keys("end");
    assert!(bench.drawn("ours-199"));
    bench.keys("home down down");
    assert!(!bench.drawn("ours-0") && bench.drawn("ours-4"));
}

#[gpui::test]
fn a_whole_file_is_settled_without_the_pointer(cx: &mut TestAppContext) {
    let sides = [FILE, None];
    let state = sample::whole(
        "logo.bin",
        ConflictKind::DeletedByThem,
        sides,
        OnDisk::Ready,
    );
    let mut bench = bench(cx, state);
    let last = |bench: &mut Bench<'_>| {
        let sent = |model: &Model, _: &App| model.sent().last().cloned();
        match bench.model.read_with(bench.cx, sent) {
            Some(Message::Repo(0, message)) => message,
            other => panic!("{other:?}"),
        }
    };
    bench.keys("enter tab space");
    let taken = last(&mut bench);
    assert!(matches!(taken, RepoMessage::ConflictTaken(Take::Ours)));
    bench.keys("tab tab enter");
    let taken = last(&mut bench);
    assert!(matches!(taken, RepoMessage::ConflictTaken(Take::Neither)));
}

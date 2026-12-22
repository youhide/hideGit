//! What the window says, and what each thing in it does.

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use hidegit_app::Hidegit;

use super::*;
use crate::{press_keys, sample};

struct Bench<'a> {
    about: Entity<About>,
    model: Entity<Model>,
    cx: &'a mut VisualTestContext,
}

fn bench(cx: &mut TestAppContext, state: Hidegit) -> Bench<'_> {
    cx.update(crate::init);
    let model = cx.new(|cx| Model::fixed(state, cx));
    let (about, cx) = cx.add_window_view({
        let model = model.clone();
        |window, cx| About::new(model, Some("/doc/LICENSES.txt".to_owned()), window, cx)
    });
    cx.run_until_parked();
    Bench { about, model, cx }
}

impl Bench<'_> {
    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector);
        let at = bounds.unwrap_or_else(|| panic!("{selector} was not drawn"));
        self.cx.simulate_click(at.center(), Modifiers::default());
        self.cx.run_until_parked();
    }

    fn opened(&mut self) -> Vec<String> {
        let sent = self
            .model
            .read_with(self.cx, |model, _| model.sent().to_vec());
        let sent = sent.into_iter();
        sent.map(|message| match message {
            Message::OpenUrl(address) => address,
            other => panic!("{other:?}"),
        })
        .collect()
    }
}

#[gpui::test]
fn it_says_the_version_and_the_author(cx: &mut TestAppContext) {
    let bench = bench(cx, sample::changed());
    bench.cx.simulate_accessibility_activation();
    bench.cx.update(|window, _| window.refresh());
    bench.cx.run_until_parked();
    let read = bench.cx.update(|window, _| window.debug_a11y_tree_json());
    let read = read.expect("a screen reader is there").to_string();
    for said in [&format!("Version {CURRENT}"), AUTHOR, "MIT or Apache-2.0"] {
        assert!(read.contains(said), "{said} is not in {read}");
    }
}

#[gpui::test]
fn everything_leads_where_it_says(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    for link in [
        "about-author",
        "about-docs",
        "about-repository",
        "about-sponsor",
        "about-licences",
    ] {
        bench.click(link);
    }
    let wanted = [
        "https://github.com/youhide",
        "https://youhide.github.io/hideGit/docs/",
        "https://github.com/youhide/hideGit",
        "https://github.com/sponsors/youhide",
        "/doc/LICENSES.txt",
    ];
    assert_eq!(bench.opened(), wanted);
}

#[gpui::test]
fn a_click_on_the_version_copies_it_and_says_so_for_a_moment(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    bench.click("about-version");
    let copied = bench.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(CURRENT));
    let says_so = |bench: &mut Bench<'_>| {
        bench
            .about
            .read_with(bench.cx, |about, _| about.copied.is_some())
    };
    assert!(says_so(&mut bench));
    bench.cx.executor().advance_clock(COPIED);
    bench.cx.run_until_parked();
    assert!(!says_so(&mut bench));
}

#[gpui::test]
fn the_keyboard_reaches_everything_and_closes_it(cx: &mut TestAppContext) {
    let mut bench = bench(cx, sample::changed());
    // The version, the author, the three buttons and the licences.
    for _ in 0..6 {
        press_keys(bench.cx, "tab enter");
    }
    assert_eq!(bench.opened().len(), 5);
    assert!(bench.cx.read_from_clipboard().is_some());
    press_keys(bench.cx, "shift-tab space");
    assert_eq!(bench.opened().last().map(String::as_str), Some(SPONSOR));

    assert_eq!(bench.cx.windows().len(), 1);
    bench.cx.simulate_keystrokes("secondary-w");
    assert_eq!(bench.cx.windows().len(), 0);
}

/// GNOME draws no frame on Wayland.
#[cfg(target_os = "linux")]
#[gpui::test]
fn it_can_be_closed_with_the_mouse_where_the_system_draws_no_frame(cx: &mut TestAppContext) {
    let bench = bench(cx, sample::changed());
    assert!(bench.cx.debug_bounds("closing-bar").is_none());
    let tiling = gpui::Tiling::default();
    let window = bench.cx.window_handle();
    let own = gpui::Decorations::Client { tiling };
    bench.cx.simulate_window_decorations_change(window, own);
    bench.cx.update(|window, _| window.refresh());
    bench.cx.run_until_parked();
    let bar = bench.cx.debug_bounds("closing-bar").expect("its own");
    let cross = gpui::point(bar.right() - px(20.), bar.center().y);
    bench.cx.simulate_click(cross, Modifiers::default());
    bench.cx.run_until_parked();
    assert_eq!(bench.cx.windows().len(), 0);
}

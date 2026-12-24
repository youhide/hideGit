//! The window of hideGit, drawn with [GPUI](https://gpui.rs): its views, the
//! controls they are built from, the icons and the colours.
//!
//! What it shows is described in `docs/UI_SPEC.md`, and what hideGit is and does
//! is in `hidegit-app`. `cargo run -p hidegit-ui --example gallery` shows every
//! control, and `--features fixtures --example window` the window over a made-up
//! repository.

/// A keystroke with the platform's own command key: Command on macOS, Control
/// elsewhere. GPUI's `secondary-` says the same, but only for keys parsed at run
/// time.
#[macro_export]
macro_rules! secondary {
    ($keys:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $keys)
        } else {
            concat!("ctrl-", $keys)
        }
    };
}

pub mod about;
mod areas;
pub mod bar;
pub mod blame;
pub mod branches;
#[cfg(test)]
mod bridge_tests;
pub mod changes;
mod choice;
pub mod chrome;
pub mod code;
pub mod components;
pub mod detail;
pub mod diff;
#[cfg(target_os = "linux")]
pub mod drawing;
#[cfg(target_os = "linux")]
mod fonts;
pub mod graph;
pub mod history;
pub mod icons;
pub mod keys;
pub mod layers;
mod letters;
mod marks;
pub mod menu;
mod menus;
pub mod model;
mod motion;
mod outside;
pub mod picker;
mod pictures;
pub mod pull_request;
pub mod resolver;
#[cfg(any(test, feature = "fixtures"))]
pub mod sample;
#[cfg(any(test, feature = "fixtures"))]
pub mod screens;
mod scroll;
pub mod shell;
mod task;
pub mod text_field;
pub mod theme;
pub mod window;
mod workspace;

pub use icons::{Assets, Icon, icon};
pub use model::Model;
pub use theme::{ActiveTheme, Theme};
pub use window::run;

/// Registers what the controls need. Call it once, when the application starts.
pub fn init(cx: &mut gpui::App) {
    text_field::bind_keys(cx);
    menu::bind_keys(cx);
    picker::bind_keys(cx);
    layers::bind_keys(cx);
    about::bind_keys(cx);
    // `run` asks the system. A test and a picture want everything where it ends up.
    cx.set_reduce_motion(true);
}

/// Presses keys as a person does: a button acts when its key is let go, which
/// `simulate_keystrokes` never does.
#[cfg(test)]
pub(crate) fn press_keys(cx: &mut gpui::VisualTestContext, keys: &str) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        let os = cx.read(|cx| cx.platform_info().os);
        let keystroke = gpui::Keystroke::parse_with_os(key, os).expect("a key");
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        cx.run_until_parked();
    }
}

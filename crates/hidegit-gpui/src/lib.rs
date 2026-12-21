//! hideGit drawn with [GPUI](https://gpui.rs): design tokens, icons and the
//! controls the screens are built from.
//!
//! `cargo run -p hidegit-gpui --example gallery` shows all of it in one window.
//! See `docs/GPUI_MIGRATION.md` for how the rest of the interface gets here.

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

pub mod components;
pub mod icons;
pub mod menu;
pub mod text_field;
pub mod theme;

pub use icons::{Assets, Icon, icon};
pub use theme::{ActiveTheme, Theme};

/// Registers what the controls need. Call it once, when the application starts.
pub fn init(cx: &mut gpui::App) {
    text_field::bind_keys(cx);
}

//! iced screens and widgets, and the commit-graph canvas.
//!
//! What hideGit is and does lives in `hidegit-app`, which knows no toolkit. This
//! draws it, and [`adapter`] carries out what it asks for. The screen inventory
//! follows `docs/UI_SPEC.md`. iced types are confined to this crate on purpose.

pub mod adapter;
pub mod format;
pub mod metrics;
#[cfg(test)]
mod render;
pub mod theme;

pub mod screen {
    pub mod repository;
    pub mod welcome;
    pub mod window;
}

pub mod widget {
    pub mod blame;
    pub mod common;
    pub mod detail;
    pub mod diff;
    pub mod graph;
    pub mod overlay;
    pub mod palette;
    pub mod plan;
    pub mod pr;
    pub mod resolver;
    pub mod search;
    pub mod settings;
    pub mod shortcuts;
    pub mod sidebar;
    pub mod split;
    pub mod staging;
    pub mod tabs;
    pub mod text_area;
}

pub use adapter::Element;
pub use hidegit_app::{
    Hidegit, Message, RepoMessage, Task, app, commands, git, highlight, i18n, keyboard, keymap,
    layout, menus, message, running, shortcuts, state, task, tools, watcher,
};
pub use theme::{Palette, Theme};

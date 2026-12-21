//! The interface: what hideGit shows, and what it does when somebody acts on it.
//!
//! The application state, message shapes and screen inventory follow
//! `docs/UI_SPEC.md`.
//!
//! Two halves, on purpose. [`app`], [`state`], [`message`] and what they use know
//! no toolkit: they say what happened, what should run, and what only a window
//! can do. [`screen`] and [`widget`] draw it, and [`adapter`] is the one module
//! that translates between the two. Nothing in the first half may name a type
//! from the second half's toolkit.

pub mod adapter;
pub mod alerts;
pub mod app;
pub mod colour;
pub mod forge;
pub mod format;
pub mod highlight;
pub mod i18n;
pub mod keyboard;
pub mod keymap;
pub mod layout;
pub mod message;
pub mod metrics;
pub mod running;
pub mod state;
pub mod task;
pub mod theme;
pub mod watcher;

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
pub use app::Hidegit;
pub use message::{Message, RepoMessage};
pub use task::Task;
pub use theme::{Palette, Theme};

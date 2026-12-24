//! What hideGit is and does, with nothing said about how it is drawn.
//!
//! State, the messages that change it, `update`, the key bindings, the theme's
//! colours, the translations. The shapes follow `docs/UI_SPEC.md`.
//!
//! No toolkit may be a dependency here, not even an optional one. What only a
//! window can do is asked for with a [`UiRequest`](task::UiRequest), and what
//! should be going on is listed by [`Hidegit::running`]; a view carries both out
//! in whatever toolkit it is written in.

pub mod alerts;
pub mod app;
pub mod areas;
pub mod asking;
pub mod changes;
pub mod colour;
pub mod commands;
pub mod conflicts;
pub mod contained;
pub mod counted;
pub mod diff;
#[cfg(any(test, feature = "fixtures"))]
pub mod fixtures;
pub mod forge;
pub mod format;
pub mod git;
pub mod highlight;
pub mod i18n;
mod index_refresh;
pub mod keyboard;
pub mod keymap;
pub mod layout;
pub mod menus;
pub mod message;
pub mod next;
pub mod preview;
pub mod reflog;
mod refreshed_history;
pub mod running;
pub mod shortcuts;
pub mod shown_diffs;
pub mod state;
pub mod task;
pub mod theme;
pub mod ticks;
pub mod tools;
pub mod updates;
pub mod watcher;
pub mod whitespace;
pub mod working;
pub mod workspaces;

pub use app::Hidegit;
pub use message::{Message, RepoMessage};
pub use task::Task;
pub use theme::{Palette, Theme};

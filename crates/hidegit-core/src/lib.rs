//! Git domain model and repository access for hideGit.
//!
//! This crate has no UI and no network. That constraint is load-bearing: it is
//! what lets the graph algorithm and the diff model be exercised headless, in
//! CI, without a window and without a token.
//!
//! Everything that reads a repository goes through [`gix`]; everything that
//! writes to a remote or rewrites history shells out to the system `git`
//! binary. Both sides sit behind [`GitBackend`], which is what makes the split
//! auditable in one file. See `docs/adr/0002-git-backend-hybrid.md`.

pub mod ask;
pub mod backend;
pub mod clone;
pub mod conflict;
pub mod error;
pub mod gather;
pub mod graph;
mod ignore;
pub mod listed;
pub mod model;
pub mod ops;
pub mod patch;
pub mod process;
pub mod program;
pub mod redact;
pub mod reword;
pub mod watch;

#[cfg(any(test, feature = "fixture"))]
pub mod fixture;

pub use backend::{
    GitBackend, HybridBackend, fetch_one, is_repository, look_over, members, pull_one, summary,
    workspace_of,
};
pub use clone::clone_repository;
pub use error::{AuthError, AuthProblem, GitError, SigningError, SigningProblem, Version};
pub use ignore::IgnoreRule;
pub use model::*;
pub use process::MINIMUM_GIT_VERSION;
pub use program::choose_git;

#[cfg(any(test, feature = "fake"))]
pub use backend::{FakeBackend, WriteCall};

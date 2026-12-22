//! New messages for the commits a rebase replays.
//!
//! Git's `reword` opens an editor in the middle of the rebase, which hideGit
//! cannot answer, so a plan writes it as `edit` and Git stops there instead
//! ([ADR-0007](../../docs/adr/0007-rebase-plan-through-the-environment.md)).
//! These run the rebase, give the commit its message at each of those stops, and
//! go on. A message goes to Git on stdin, like every other one.

use std::collections::HashMap;

use crate::backend::GitBackend;
use crate::error::GitError;
use crate::model::ObjectId;
use crate::ops::{CommitOpts, RebasePlan, SequenceControl, SequenceOutcome};

/// What to call each commit, by the id it has before the rebase.
pub type Messages = HashMap<ObjectId, String>;

/// Rebases, giving the commits in `messages` theirs on the way.
pub fn rebase<B: GitBackend + ?Sized>(
    backend: &B,
    onto: &str,
    plan: &RebasePlan,
    messages: &Messages,
) -> Result<SequenceOutcome, GitError> {
    let outcome = backend.rebase(onto, plan)?;
    settle(backend, outcome, messages)
}

/// Continues, skips or aborts what is in progress. A commit in `messages` that
/// stopped on a conflict gets its message here, because Git does not stop at it
/// again.
pub fn control<B: GitBackend + ?Sized>(
    backend: &B,
    control: SequenceControl,
    messages: &Messages,
) -> Result<SequenceOutcome, GitError> {
    if control == SequenceControl::Continue && !messages.is_empty() {
        name(backend, messages)?;
    }
    let outcome = backend.control_sequence(control)?;
    if control == SequenceControl::Abort {
        return Ok(outcome);
    }
    settle(backend, outcome, messages)
}

/// Goes on for as long as the rebase stops only to be given a message.
fn settle<B: GitBackend + ?Sized>(
    backend: &B,
    mut outcome: SequenceOutcome,
    messages: &Messages,
) -> Result<SequenceOutcome, GitError> {
    while let SequenceOutcome::Stopped { conflicts, .. } = &outcome {
        if !conflicts.is_empty() || !name(backend, messages)? {
            break;
        }
        outcome = backend.control_sequence(SequenceControl::Continue)?;
    }
    Ok(outcome)
}

/// Gives the commit the rebase stopped at its message, if it has one to get.
fn name<B: GitBackend + ?Sized>(backend: &B, messages: &Messages) -> Result<bool, GitError> {
    let Some(paused) = backend.rebase_paused()? else {
        return Ok(false);
    };
    let Some(message) = messages.get(&paused.at) else {
        return Ok(false);
    };
    if !paused.applied {
        // Stopped on a conflict. What was resolved is staged and not committed
        // yet, unless it came to nothing, and then there is nothing to name.
        let status = backend.status()?;
        if !status.conflicted.is_empty() || status.staged.is_empty() {
            return Ok(false);
        }
    }
    let opts = CommitOpts {
        amend: paused.applied,
        // An empty commit was the user's to begin with.
        allow_empty: paused.applied,
        // Amending keeps the author by itself.
        author_of: (!paused.applied).then_some(paused.at),
        ..CommitOpts::default()
    };
    backend.create_commit(message, opts)?;
    Ok(true)
}

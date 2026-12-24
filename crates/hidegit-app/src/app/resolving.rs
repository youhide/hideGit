//! Conflicts, and going on with or giving up what stopped at them.

use std::fmt::Display;
use std::path::PathBuf;
use std::sync::Arc;

use hidegit_core::conflict::Resolution;
use hidegit_core::ops::{SequenceControl, SequenceOutcome};
use hidegit_core::reword;
use hidegit_core::watch::Change;

use super::work::{blocking, started};
use super::{Hidegit, operation_verb, unanswered};
use crate::conflicts;
use crate::message::{ErrorKind, Message, RepoMessage};
use crate::state::{Confirmation, OpenRepo};
use crate::task::Task;

impl Hidegit {
    pub(super) fn resolving(&mut self, index: usize, message: RepoMessage) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        match message {
            // ---- the conflict resolver ----
            RepoMessage::ConflictOpenRequested(path) => {
                // Already open on this file: reopening would throw away every
                // decision made so far, which is the one thing the resolver
                // must never do.
                if repo.resolver.as_ref().is_some_and(|r| r.path == path) {
                    return Task::none();
                }
                read_conflict(index, repo, path, false)
            }

            RepoMessage::ConflictReadAgain => match &repo.resolver {
                Some(open) => read_conflict(index, repo, open.path.clone(), false),
                None => Task::none(),
            },

            RepoMessage::ConflictWholeRequested => match &repo.resolver {
                Some(open) => read_conflict(index, repo, open.path.clone(), true),
                None => Task::none(),
            },

            RepoMessage::ConflictWholeLoaded(whole) => {
                repo.park_resolver();
                repo.whole = Some(*whole);
                Task::none()
            }

            RepoMessage::ConflictTaken(take) => {
                let Some(open) = repo.whole.as_ref().filter(|open| open.can_take(take)) else {
                    return Task::none();
                };
                let path = open.path.clone();
                let backend = Arc::clone(&repo.backend);
                blocking(move || backend.take(&path, take).map(|()| path)).map(move |result| {
                    Message::Repo(index, RepoMessage::ConflictSaved(Box::new(result)))
                })
            }

            RepoMessage::ConflictTakenAsIs => {
                let ready = |open: &&conflicts::Whole| open.disk == conflicts::OnDisk::Ready;
                let Some(open) = repo.whole.as_ref().filter(ready) else {
                    return Task::none();
                };
                let path = open.path.clone();
                let backend = Arc::clone(&repo.backend);
                blocking(move || backend.stage(&[path.as_path()]).map(|()| path)).map(
                    move |result| {
                        Message::Repo(index, RepoMessage::ConflictSaved(Box::new(result)))
                    },
                )
            }

            RepoMessage::ConflictFileLoaded(result) => {
                match *result {
                    Ok((path, file)) => {
                        repo.close_conflict();
                        repo.resolver = Some(repo.unpark_resolver(path, file));
                    }
                    Err(error) => {
                        // Leaving the file alone is the honest answer: it may
                        // have been hand-edited into a shape Git never writes,
                        // and rewriting it from a half-understood parse would
                        // lose a side.
                        repo.close_conflict();
                        self.app.toast(&error);
                    }
                }
                Task::none()
            }

            RepoMessage::ConflictResolved(at, resolution) => {
                if let Some(resolver) = &mut repo.resolver {
                    resolver.decide(at, resolution);
                }
                Task::none()
            }

            RepoMessage::ConflictUndone => {
                // The key is heard all over the window, and nothing changes out of sight.
                let is_shown = repo.resolving().is_some();
                if let Some(resolver) = repo.resolver.as_mut().filter(|_| is_shown) {
                    resolver.undo();
                }
                Task::none()
            }

            RepoMessage::ConflictLeftRequested => {
                if let Some(resolver) = &mut repo.resolver
                    && let Some(next) = resolver.next_left()
                {
                    resolver.show(next);
                }
                Task::none()
            }

            RepoMessage::ConflictStepped(delta) => {
                if let Some(resolver) = &mut repo.resolver {
                    resolver.step(delta);
                }
                Task::none()
            }

            RepoMessage::ConflictEditToggled => {
                if let Some(resolver) = &mut repo.resolver {
                    if resolver.editor.is_some() {
                        resolver.editor = None;
                    } else if let Some(region) = resolver.focused_region() {
                        // Seeded with what the current choice would produce, so
                        // editing starts from a preset rather than from blank.
                        let current = resolver
                            .resolutions
                            .get(resolver.focused)
                            .cloned()
                            .unwrap_or_default();
                        let seed = match current {
                            Resolution::Unresolved => region.ours.concat(),
                            other => region.resolved_lines(&other).concat(),
                        };
                        resolver.editor = Some(seed);
                    }
                }
                Task::none()
            }

            RepoMessage::ConflictEdited(text) => {
                // Text arriving after the pane closed belongs to a conflict that
                // is no longer being edited.
                if let Some(resolver) = &mut repo.resolver
                    && resolver.editor.is_some()
                {
                    let eol = resolver.focused_region();
                    let eol = eol.map_or("\n", |region| region.eol.as_str());
                    resolver.write(split_kept(&text, eol));
                    resolver.editor = Some(text);
                }
                Task::none()
            }

            RepoMessage::ConflictMarkedResolved => {
                let Some(resolver) = &repo.resolver else {
                    return Task::none();
                };
                if !resolver.is_resolved() {
                    return Task::none();
                }

                let contents = resolver.rendered();
                let relative = resolver.path.clone();
                let (file, workdir) = (resolver.file.clone(), repo.path.clone());
                let backend = Arc::clone(&repo.backend);

                blocking(move || {
                    conflicts::save(&*backend, &workdir, &relative, &file, &contents)?;
                    Ok(relative)
                })
                .map(move |result| {
                    Message::Repo(index, RepoMessage::ConflictSaved(Box::new(result)))
                })
            }

            RepoMessage::ConflictSaved(result) => match *result {
                Ok(path) => {
                    // The file is no longer conflicted, so the resolver has
                    // nothing left to show, unless another file was opened in it
                    // meanwhile. The refresh repopulates the list.
                    if repo.resolver.as_ref().is_some_and(|r| r.path == path) {
                        repo.resolver = None;
                    }
                    if repo.whole.as_ref().is_some_and(|open| open.path == path) {
                        repo.whole = None;
                    }
                    Task::done(Message::Repo(
                        index,
                        RepoMessage::RepositoryChanged(Change::Repository),
                    ))
                }
                Err(error) => {
                    // Said where the file is, with the way on beside it.
                    match &mut repo.resolver {
                        Some(open) if error.kind == ErrorKind::FileChanged => open.changed = true,
                        _ => self.app.toast(&error),
                    }
                    Task::none()
                }
            },

            RepoMessage::SequenceControlRequested(control) => {
                if control == SequenceControl::Abort {
                    // Abort throws away every resolution made so far and moves
                    // HEAD back. It says what it will do before doing it.
                    let verb = operation_verb(repo.state);
                    self.app.confirming = Some(Confirmation {
                        title: self
                            .app
                            .text
                            .fill("dialog.abort.title", &[("operation", &verb)]),
                        body: self
                            .app
                            .text
                            .fill("dialog.abort.body", &[("operation", &verb)]),
                        confirm_label: self
                            .app
                            .text
                            .fill("dialog.abort.confirm", &[("operation", &verb)]),
                        action: Box::new(Message::Repo(index, RepoMessage::SequenceAbortConfirmed)),
                    });
                    return Task::none();
                }

                let backend = Arc::clone(&repo.backend);
                let messages = repo.rewords.clone();
                let operation = self.app.text.fill(
                    "operation.continue",
                    &[("operation", &operation_verb(repo.state))],
                );
                started(
                    operation,
                    move || reword::control(&*backend, control, &messages),
                    |index, result| {
                        Message::Repo(index, RepoMessage::SequenceFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::SequenceAbortConfirmed => {
                repo.resolver = None;
                repo.whole = None;
                repo.parked.clear();
                repo.rewords.clear();
                let backend = Arc::clone(&repo.backend);
                blocking(move || backend.control_sequence(SequenceControl::Abort)).map(
                    move |result| {
                        Message::Repo(index, RepoMessage::SequenceFinished(Box::new(result)))
                    },
                )
            }

            RepoMessage::SequenceFinished(result) => {
                match *result {
                    Ok(outcome) => {
                        // Whatever stops next conflicts over something else.
                        repo.parked.clear();
                        // Stopping again is ordinary: a rebase hits conflicts on
                        // one commit after another, and each stop is a new file
                        // to resolve rather than a failure to report.
                        match outcome {
                            SequenceOutcome::Stopped { .. } => {
                                repo.resolver = None;
                                repo.whole = None;
                            }
                            SequenceOutcome::Completed(remarks) => {
                                repo.rewords.clear();
                                if remarks.stash_kept {
                                    self.app.note(
                                        "toast.autostash.title",
                                        "toast.autostash.body",
                                        &[],
                                    );
                                }
                                if remarks.dropped > 0 {
                                    let count = [("count", &remarks.dropped as &dyn Display)];
                                    let title = if remarks.dropped == 1 {
                                        "toast.dropped.title.one"
                                    } else {
                                        "toast.dropped.title.other"
                                    };
                                    self.app.note(title, "toast.dropped.body", &count);
                                }
                            }
                        }
                        Task::done(Message::Repo(
                            index,
                            RepoMessage::RepositoryChanged(Change::Repository),
                        ))
                    }
                    Err(error) => {
                        self.app.toast(&error);
                        // It may have got part of the way.
                        Task::done(Message::Repo(
                            index,
                            RepoMessage::RepositoryChanged(Change::Repository),
                        ))
                    }
                }
            }

            other => unanswered(&other),
        }
    }
}

/// Reads a path in conflict, to be settled by its parts when it has any, or as a
/// `whole` when that is asked for.
fn read_conflict(index: usize, repo: &OpenRepo, path: PathBuf, whole: bool) -> Task<Message> {
    let mut conflicted = repo.status.conflicted.iter();
    let Some(kind) = conflicted.find(|c| c.path == path).map(|c| c.kind) else {
        return Task::none();
    };
    let (backend, workdir) = (Arc::clone(&repo.backend), repo.path.clone());
    blocking(move || {
        let opened = conflicts::open(&*backend, &workdir, &path, kind, whole)?;
        Ok((path, opened))
    })
    .map(move |result| {
        let message = match result {
            Ok((path, conflicts::Opened::Parts(file))) => {
                RepoMessage::ConflictFileLoaded(Box::new(Ok((path, file))))
            }
            Ok((_, conflicts::Opened::Whole(whole))) => {
                RepoMessage::ConflictWholeLoaded(Box::new(whole))
            }
            Err(error) => RepoMessage::ConflictFileLoaded(Box::new(Err(error))),
        };
        Message::Repo(index, message)
    })
}

/// Splits text into lines that keep their own terminators.
///
/// The counterpart to what `hidegit_core::conflict` does when it parses, so a
/// hand-typed resolution goes back through `render` in the same shape every
/// other side is in. Without it a custom resolution would arrive as one line
/// containing newlines, and joining it to another side would glue them.
///
/// Text fields hold `\n` alone, so every line is given the file's own `eol`.
pub(super) fn split_kept(text: &str, eol: &str) -> Vec<String> {
    let text = text.replace("\r\n", "\n").replace('\n', eol);
    let mut lines = Vec::new();
    let mut rest = text.as_str();
    while !rest.is_empty() {
        match rest.find('\n') {
            Some(at) => {
                lines.push(rest[..=at].to_owned());
                rest = &rest[at + 1..];
            }
            None => {
                lines.push(rest.to_owned());
                break;
            }
        }
    }
    lines
}

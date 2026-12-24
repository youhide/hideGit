//! Putting files, hunks and lines in the next commit, taking them out, and discarding them.

use std::collections::HashSet;
use std::sync::Arc;

use hidegit_core::GitError;
use hidegit_core::model::Head;
use hidegit_core::ops::Patch;
use hidegit_core::patch::{self, Selection as PatchSelection};

use super::asks::{ask_about_nested, describe_discard, some_of};
use super::work::write_task;
use super::{Hidegit, borrowed, selected_path, unanswered};
use crate::changes::ChangedFile;
use crate::message::{Message, RepoMessage};
use crate::state::{Confirmation, DetailPane, OpenRepo, Section};
use crate::task::{Task, UiRequest};

impl Hidegit {
    pub(super) fn staging(&mut self, index: usize, message: RepoMessage) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        match message {
            RepoMessage::DiscardSelectedRequested => {
                let Some((section, path)) = selected_path(repo) else {
                    return Task::none();
                };
                // Discarding a staged change would mean unstaging and then
                // throwing it away, which is two decisions wearing one key.
                if matches!(section, Section::Staged | Section::Conflicted) {
                    return Task::none();
                }
                Task::done(Message::Repo(
                    index,
                    RepoMessage::DiscardRequested(vec![path]),
                ))
            }

            RepoMessage::StageToggleRequested => Task::ask(UiRequest::IsTyping)
                .map(move |typing| Message::Repo(index, RepoMessage::StageToggleResolved(!typing))),

            RepoMessage::StageToggleResolved(free) => {
                if !free {
                    // Something is being typed into. The key belongs to it.
                    return Task::none();
                }
                // What the checkbox of the open file does.
                let open = selected_path(repo).map(|(_, path)| path);
                let files = repo.changed_files();
                let open = files.iter().find(|file| Some(&file.path) == open.as_ref());
                match open.and_then(ChangedFile::toggled) {
                    Some(message) => self.update_repo(index, message),
                    None => Task::none(),
                }
            }

            RepoMessage::Ticked(paths, on) => self.tick(index, paths, on),

            RepoMessage::TicksWritten(result) => self.ticks_written(index, *result),

            RepoMessage::StageRequested(paths)
                if !repo.status.new_repositories(&paths).is_empty() =>
            {
                let nested = repo.status.new_repositories(&paths);
                let go = RepoMessage::StageConfirmed(paths);
                let ask = ask_about_nested(&nested, &self.app.text, Message::Repo(index, go));
                self.app.confirming = Some(ask);
                Task::none()
            }

            RepoMessage::StageRequested(paths) | RepoMessage::StageConfirmed(paths) => {
                self.stage(index, &paths, true)
            }

            RepoMessage::UnstageRequested(paths) => self.stage(index, &paths, false),

            // Discarding does not act. It asks, naming what will be lost —
            // there is no undo behind this one, so a generic confirmation
            // would be the wrong shape.
            RepoMessage::Ignored(rule) => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.ignore(&rule))
            }

            RepoMessage::DiscardRequested(_) | RepoMessage::DiscardAllRequested(_) => {
                let (paths, whole) = match message {
                    RepoMessage::DiscardRequested(paths) => (paths, false),
                    // A merge that is half thrown away is neither made nor given up.
                    _ if !repo.can_discard_all() => return Task::none(),
                    RepoMessage::DiscardAllRequested(Some(paths)) => (paths, true),
                    _ => {
                        let files = repo.changed_files();
                        (files.iter().map(|file| file.path.clone()).collect(), true)
                    }
                };
                // Git leaves another repository as it is, and says nothing.
                let status = &repo.status;
                let (left, paths): (Vec<_>, Vec<_>) =
                    paths.into_iter().partition(|path| status.is_nested(path));
                if paths.is_empty() {
                    if !left.is_empty() {
                        self.app.note(
                            "toast.discard-nested.title",
                            "toast.discard-nested.body",
                            &[],
                        );
                    }
                    return Task::none();
                }
                let text = &self.app.text;
                let fates = match whole {
                    true => repo.status.fates_to_the_commit(),
                    false => repo.status.fates(),
                };
                let (title, mut body, confirm) = describe_discard(&paths, &fates, text);
                if !left.is_empty() {
                    let files = some_of(&left, text);
                    let left = text.fill("dialog.discard.nested", &[("files", &files)]);
                    body = format!("{body}\n\n{left}");
                }
                if whole {
                    let staged = repo.status.staged.iter().map(|change| &change.path);
                    let staged: HashSet<_> = staged.collect();
                    let is_staged = paths.iter().any(|path| staged.contains(path));
                    let can_stash = !matches!(repo.head, Head::Unborn { .. });
                    let more = [
                        (is_staged, "dialog.discard.all.staged"),
                        (can_stash, "dialog.discard.all.stash"),
                    ];
                    for (_, key) in more.into_iter().filter(|(is_so, _)| *is_so) {
                        body = format!("{body}\n\n{}", text.get(key));
                    }
                }
                self.app.confirming = Some(Confirmation {
                    title,
                    body,
                    confirm_label: confirm,
                    action: Box::new(Message::Repo(
                        index,
                        match whole {
                            true => RepoMessage::DiscardAllConfirmed(paths),
                            false => RepoMessage::DiscardConfirmed(paths),
                        },
                    )),
                });
                Task::none()
            }

            RepoMessage::DiscardConfirmed(paths) => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.discard(&borrowed(&paths)))
            }

            RepoMessage::DiscardAllConfirmed(paths) => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.discard_all(&borrowed(&paths)))
            }

            RepoMessage::StagingRowSelected(row) => {
                if let DetailPane::WorkingDirectory {
                    selected, lines, ..
                } = &mut repo.detail
                {
                    // Indices are relative to the open file's diff, so opening
                    // a different one makes them meaningless rather than stale.
                    if *selected != Some(row) {
                        lines.clear();
                    }
                    *selected = Some(row);
                    repo.hunk = 0;
                }

                // A conflicted row opens the resolver on its file; any other row
                // closes it, so the decisions on screen always belong to the
                // file named above them.
                match row.section {
                    Section::Conflicted => {
                        match repo
                            .status
                            .conflicted
                            .get(row.index)
                            .map(|c| c.path.clone())
                        {
                            Some(path) => Task::done(Message::Repo(
                                index,
                                RepoMessage::ConflictOpenRequested(path),
                            )),
                            None => Task::none(),
                        }
                    }
                    _ => {
                        repo.close_conflict();
                        Task::none()
                    }
                }
            }

            RepoMessage::LinesPicked(places, picked) => {
                if crate::whitespace::is_abridged(repo) {
                    // They are places in another diff.
                } else if repo.ticks_lines() {
                    repo.tick_lines(places, picked);
                } else if let DetailPane::WorkingDirectory { lines, .. } = &mut repo.detail {
                    for place in places {
                        if picked {
                            lines.insert(place);
                        } else {
                            lines.remove(&place);
                        }
                    }
                }
                Task::none()
            }

            RepoMessage::HunkDiscardRequested(hunk) => {
                self.ask_to_discard(index, &PatchSelection::hunk(hunk));
                Task::none()
            }

            RepoMessage::SelectedLinesDiscardRequested => {
                // Where a tick is for the commit, those without one.
                let selection = match repo.ticks_lines() {
                    true => crate::ticks::selection(repo.lines_left_out()),
                    false => picked_lines(repo),
                };
                self.ask_to_discard(index, &selection);
                Task::none()
            }

            RepoMessage::PatchDiscardConfirmed(patch) => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.discard_patch(&patch))
            }

            RepoMessage::HunkStageRequested(hunk) => {
                self.apply_patch(index, PatchSelection::hunk(hunk))
            }

            RepoMessage::SelectedLinesStageRequested => {
                let selection = picked_lines(repo);
                self.apply_patch(index, selection)
            }

            other => unanswered(&other),
        }
    }

    /// Turns a selection into a patch and applies it to the index.
    ///
    /// Which direction it goes is decided by which list the open row is in:
    /// a staged file's patch is applied in reverse, which is what unstaging a
    /// hunk means.
    fn apply_patch(&mut self, index: usize, selection: PatchSelection) -> Task<Message> {
        let Some(repo) = self.app.repos.get(index) else {
            return Task::none();
        };
        let DetailPane::WorkingDirectory {
            staged,
            unstaged,
            selected: Some(row),
            ..
        } = &repo.detail
        else {
            return Task::none();
        };

        let (diff, reverse) = match row.section {
            Section::Staged => (staged, true),
            Section::Unstaged => (unstaged, false),
            // Untracked files have no diff to slice, and conflicts are M5.
            _ => return Task::none(),
        };
        let Some(file) = diff.files.get(row.index) else {
            return Task::none();
        };
        // A binary file, or a selection that resolves to nothing: there is no
        // patch to build, and an empty one is an error to `git apply` rather
        // than a no-op.
        let text = if crate::whitespace::is_abridged(repo) {
            Err(GitError::AbridgedDiff(file.path.clone()))
        } else if reverse {
            patch::serialize_reverse(file, &selection)
        } else {
            patch::serialize(file, &selection)
        };
        let text = match text {
            Ok(Some(text)) => text,
            Ok(None) => return Task::none(),
            Err(error) => {
                self.app.toast(&error.into());
                return Task::none();
            }
        };

        let patch = Patch {
            file: file.path.clone(),
            text,
            reverse,
        };
        let backend = Arc::clone(&repo.backend);
        if let Some(repo) = self.app.repos.get_mut(index) {
            repo.ticks.by_hand();
        }
        write_task(index, move || backend.stage_patch(&patch))
    }

    /// Asks before throwing away part of the open file. Only what is not staged
    /// can be thrown away: what is staged has to be unstaged first.
    fn ask_to_discard(&mut self, index: usize, selection: &PatchSelection) {
        let Some(repo) = self.app.repos.get(index) else {
            return;
        };
        let DetailPane::WorkingDirectory {
            selected: Some(row),
            ..
        } = &repo.detail
        else {
            return;
        };
        let Some(file) = crate::diff::open(&repo.detail) else {
            return;
        };
        if row.section != Section::Unstaged {
            return;
        }
        let text = match crate::whitespace::is_abridged(repo) {
            true => Err(GitError::AbridgedDiff(file.path.clone())),
            false => patch::serialize_reverse(file, selection),
        };
        let text = match text {
            Ok(Some(text)) => text,
            Ok(None) => return,
            Err(error) => {
                self.app.toast(&error.into());
                return;
            }
        };
        let changed = |line: &&str| line.starts_with(['+', '-']);
        // After the header, whose own lines start with the same signs.
        let shown = String::from_utf8_lossy(&text);
        let body = shown.split_once("\n@@").map_or("", |(_, body)| body);
        let count = body.lines().filter(changed).count();

        let say = &self.app.text;
        let what = if count == 1 {
            "dialog.discard.lines.one"
        } else {
            "dialog.discard.lines.other"
        };
        self.app.confirming = Some(Confirmation {
            title: say.get("dialog.discard.title").to_owned(),
            body: say.fill(what, &[("count", &count), ("path", &file.path.display())]),
            confirm_label: say.get("dialog.discard.confirm").to_owned(),
            action: Box::new(Message::Repo(
                index,
                RepoMessage::PatchDiscardConfirmed(Box::new(Patch {
                    file: file.path.clone(),
                    text,
                    reverse: true,
                })),
            )),
        });
    }
}

/// The lines picked out of the open file, as part of a patch.
fn picked_lines(repo: &OpenRepo) -> PatchSelection {
    let DetailPane::WorkingDirectory { lines, .. } = &repo.detail else {
        return PatchSelection::default();
    };
    crate::ticks::selection(lines.iter().copied())
}

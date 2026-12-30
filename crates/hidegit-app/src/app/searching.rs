//! Search and blame.

use std::sync::Arc;

use hidegit_core::ops::SearchQuery;

use super::work::blocking;
use super::{Hidegit, unanswered};
use crate::message::{ErrorKind, Message, RepoMessage};
use crate::state::{Selection, UntilDropped};
use crate::task::{Task, UiRequest};

/// How many search hits to stop at.
///
/// The list is scrolled, not paged, and a search matching ten thousand commits
/// needs narrowing rather than a longer list. The result says when it stopped
/// here, so the count is never mistaken for the whole answer.
const SEARCH_LIMIT: usize = 200;

/// How long the box has to go quiet before a query is searched for.
///
/// A search walks the whole history, so typing a ten-letter word used to order
/// ten of them. Short enough that a search still feels like it happens as you
/// type — comfortably inside the gap between deliberate keystrokes — and long
/// enough that the letters of one word collapse into a single walk.
const SEARCH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(150);

impl Hidegit {
    pub(super) fn searching(&mut self, index: usize, message: RepoMessage) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        match message {
            RepoMessage::SearchRequested => {
                repo.search.get_or_insert_with(Default::default);
                // Focused on open: a search you have to click into before
                // typing costs a click every single time.
                Task::request(UiRequest::Focus(crate::state::SEARCH_FIELD_ID))
            }

            RepoMessage::SearchDismissed => {
                repo.search = None;
                Task::none()
            }

            RepoMessage::SearchChanged(query) => {
                let Some(search) = &mut repo.search else {
                    return Task::none();
                };
                search.query = query.clone();
                search.selected = 0;

                if query.trim().is_empty() {
                    // Clearing the box clears the list rather than leaving the
                    // last search's hits under an empty query.
                    search.results = Default::default();
                    search.running = false;
                    return Task::none();
                }

                search.under_way = UntilDropped::default();
                // From here on what is listed answers another question, also while
                // nothing walks yet.
                search.running = true;

                // Not searched here. Searching walks the entire history, and a
                // ten-letter word typed at speed is one request for results, not
                // ten — the stale-result guard on `SearchFinished` stopped the
                // wrong answers from landing, but every one of those walks still
                // ran.
                Task::future(async move {
                    tokio::time::sleep(SEARCH_DEBOUNCE).await;
                    Message::Repo(index, RepoMessage::SearchDebounceElapsed(query))
                })
            }

            RepoMessage::SearchDebounceElapsed(query) => {
                let Some(search) = &mut repo.search else {
                    return Task::none();
                };
                // Typed past. A later timer is already pending for whatever is
                // in the box now, so this one has nothing to do — and this is
                // the arm that does the saving.
                if search.query != query {
                    return Task::none();
                }

                // There is one for the same word when it was typed, changed and typed again.
                search.under_way = UntilDropped::default();
                let cancel = search.under_way.0.clone();
                let backend = Arc::clone(&repo.backend);
                let answered = query.clone();
                blocking(move || {
                    let query = SearchQuery {
                        text: query,
                        limit: SEARCH_LIMIT,
                    };
                    backend.search(&query, &cancel)
                })
                .map(move |results| {
                    Message::Repo(
                        index,
                        RepoMessage::SearchFinished {
                            query: answered.clone(),
                            results: Box::new(results),
                        },
                    )
                })
            }

            RepoMessage::SearchFinished { query, results } => {
                let Some(search) = &mut repo.search else {
                    return Task::none();
                };
                // A slow search for a query the user has already moved on from
                // must not overwrite the results of a newer one. Typing is
                // faster than a walk of a large history, so this happens.
                let is_stopped = matches!(
                    &*results,
                    Err(error) if matches!(error.kind, ErrorKind::Cancelled { .. })
                );
                if search.query != query || is_stopped {
                    return Task::none();
                }
                search.running = false;
                match *results {
                    Ok(found) => {
                        search.results = found;
                        search.selected = 0;
                    }
                    Err(error) => {
                        search.results = Default::default();
                        self.app.toast(&error);
                    }
                }
                Task::none()
            }

            RepoMessage::SearchStepped(delta) => {
                let Some(search) = &mut repo.search else {
                    return Task::none();
                };
                // Zero is `Enter`: the key binding cannot know which commit is
                // under the selection, so it asks the state that does.
                if delta == 0 {
                    return match search.selected_commit() {
                        Some(id) => {
                            Task::done(Message::Repo(index, RepoMessage::SearchAccepted(id)))
                        }
                        None => Task::none(),
                    };
                }
                search.step(delta);
                Task::none()
            }

            RepoMessage::SearchAccepted(id) => {
                repo.search = None;
                // Selecting scrolls the graph to it, which is the whole point:
                // a search that found a commit and left you looking somewhere
                // else has not finished the job.
                // `restore_anchor` puts the row at the top of the viewport,
                // which is what a jump wants — the selection alone would leave
                // the commit off screen if it is far from where you were.
                repo.graph.restore_anchor(id);
                Task::done(Message::Repo(
                    index,
                    RepoMessage::Selected(Selection::Commit(id)),
                ))
            }

            RepoMessage::BlameRequested { path, at } => {
                let backend = Arc::clone(&repo.backend);
                let wanted = path.clone();
                blocking(move || {
                    let blame = backend.blame(&wanted, at)?;

                    // The commits the lines point at, so the gutter can show
                    // who and when. Distinct ids only — a file blames to a
                    // handful of commits however many lines it has.
                    let mut seen = std::collections::HashSet::new();
                    let mut commits = Vec::new();
                    for line in &blame.lines {
                        if !seen.insert(line.commit) {
                            continue;
                        }
                        // One unreadable commit costs its gutter entry, not the
                        // whole view.
                        commits.extend(backend.commit(line.commit));
                    }
                    Ok(crate::message::BlameLoad {
                        path: wanted,
                        at,
                        lines: blame.lines,
                        commits,
                    })
                })
                .map(move |result| Message::Repo(index, RepoMessage::BlameLoaded(Box::new(result))))
            }

            RepoMessage::BlameLoaded(result) => {
                match *result {
                    Ok(loaded) => {
                        repo.blame = Some(crate::state::BlameView {
                            path: loaded.path,
                            at: loaded.at,
                            lines: loaded.lines,
                            commits: loaded.commits.into_iter().map(|c| (c.id, c)).collect(),
                        });
                    }
                    Err(error) => {
                        repo.blame = None;
                        self.app.toast(&error);
                    }
                }
                Task::none()
            }

            RepoMessage::BlameDismissed => {
                repo.blame = None;
                Task::none()
            }

            other => unanswered(&other),
        }
    }
}

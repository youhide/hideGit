//! When the index is brought up to date after a status.

use std::sync::Arc;
use std::time::Duration;

use futures::stream::{self, StreamExt as _};

use crate::task::Task;
use crate::{Hidegit, Message};

/// How long after the status. Git goes by whole seconds, so an index written in the same one
/// as a file says nothing about it. And whatever touched the files may not be over yet.
const LATER: Duration = Duration::from_secs(2);

impl Hidegit {
    /// Has the index of the repository at `index` refreshed if its last status found files
    /// that were touched and did not change. Nobody is told of it, also when it fails: the
    /// next status takes longer than it had to.
    pub(crate) fn refresh_index(&self, index: usize) -> Task<Message> {
        let Some(repo) = self.app.repos.get(index) else {
            return Task::none();
        };
        if !repo.backend.is_index_behind() {
            return Task::none();
        }
        // It may be closed by then.
        let backend = Arc::downgrade(&repo.backend);
        let refreshed = async move {
            tokio::time::sleep(LATER).await;
            let backend = backend.upgrade()?;
            let done = tokio::task::spawn_blocking(move || backend.refresh_index());
            if let Ok(Err(error)) = done.await {
                tracing::debug!(%error, "the index was not refreshed");
            }
            None
        };
        Task::stream(stream::once(refreshed).filter_map(std::future::ready))
    }
}

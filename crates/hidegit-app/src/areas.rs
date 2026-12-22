//! The packages of a repository that has several: which file is in which, and the
//! history of one of them.
//!
//! The history is read in stretches, and each is shown when it arrives. It is a list
//! and not a graph: two commits that follow each other in it have others between them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hidegit_core::model::{RevSpec, Stretch};

use crate::Hidegit;
use crate::app::blocking;
use crate::changes::{ChangedFile, Commit};
use crate::message::{Message, RepoMessage, UiError};
use crate::state::{GraphView, OpenRepo};
use crate::task::Task;

/// The area that `path` is in. The innermost, for one inside another.
pub fn area_of<'a>(areas: &'a [PathBuf], path: &Path) -> Option<&'a Path> {
    let holds = areas.iter().filter(|area| path.starts_with(area));
    let innermost = holds.max_by_key(|area| area.components().count());
    innermost.map(PathBuf::as_path)
}

/// An area as it is shown: with `/`, as Git has it, wherever that runs.
pub fn shown(area: &Path) -> String {
    let parts = area.components().map(|part| part.as_os_str());
    let parts: Vec<_> = parts.map(|part| part.to_string_lossy()).collect();
    parts.join("/")
}

/// The commits that changed something in one area.
#[derive(Debug)]
pub struct Below {
    pub area: PathBuf,
    /// A stretch that was asked for by another one is not taken in.
    id: u64,
    pub view: GraphView,
    /// How far history was read for it, and how far it goes.
    pub read: usize,
    pub total: usize,
}

/// One line of the changes view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// What follows is in this one, or in none.
    Area(Option<PathBuf>),
    /// By its place among the files.
    File(usize),
}

/// Puts files that are in the same area together, below a heading for each. Without
/// `areas` they stay as they are, and have none.
pub fn by_area(files: Vec<ChangedFile>, areas: &[PathBuf]) -> (Vec<ChangedFile>, Vec<Line>) {
    if areas.is_empty() {
        let lines = (0..files.len()).map(Line::File).collect();
        return (files, lines);
    }
    let mut groups: Vec<(Option<PathBuf>, Vec<ChangedFile>)> = Vec::new();
    for file in files {
        let area = area_of(areas, &file.path).map(Path::to_path_buf);
        match groups.iter_mut().find(|(of, _)| *of == area) {
            Some((_, group)) => group.push(file),
            None => groups.push((area, vec![file])),
        }
    }
    // A conflict is what to begin with, and what is in none comes last.
    groups.sort_by_key(|(area, files)| {
        let is_calm = !files.iter().any(ChangedFile::is_conflicted);
        (is_calm, area.is_none(), area.clone())
    });
    let (mut all, mut lines) = (Vec::new(), Vec::new());
    for (area, files) in groups {
        lines.push(Line::Area(area));
        for file in files {
            lines.push(Line::File(all.len()));
            all.push(file);
        }
    }
    (all, lines)
}

impl OpenRepo {
    /// The commits of the history view: all, or those of one area.
    pub fn listed(&self) -> &GraphView {
        self.below.as_ref().map_or(&self.graph, |below| &below.view)
    }

    pub fn listed_mut(&mut self) -> &mut GraphView {
        match &mut self.below {
            Some(below) => &mut below.view,
            None => &mut self.graph,
        }
    }

    /// The one area whose changes are shown. None once nothing in it is changed.
    pub fn narrowed(&self) -> Option<&Path> {
        let area = self.changes_in.as_deref()?;
        let files = ChangedFile::all(&self.status);
        let mut of = files.iter().map(|file| area_of(&self.areas, &file.path));
        of.any(|of| of == Some(area)).then_some(area)
    }

    /// The areas that the next commit touches, by path.
    pub fn touched(&self) -> Vec<&Path> {
        if self.areas.is_empty() {
            return Vec::new();
        }
        let status = &self.status;
        let paths: Vec<&Path> = match Commit::of(self) {
            Commit::Nothing => return Vec::new(),
            Commit::Staged(_) | Commit::Amend => {
                let staged = status.staged.iter();
                staged.map(|change| change.path.as_path()).collect()
            }
            Commit::All(_) => {
                let changed = status.unstaged.iter().map(|change| change.path.as_path());
                changed
                    .chain(status.untracked.iter().map(PathBuf::as_path))
                    .collect()
            }
        };
        let of = paths
            .into_iter()
            .filter_map(|path| area_of(&self.areas, path));
        let mut touched: Vec<_> = of.collect();
        touched.sort_unstable();
        touched.dedup();
        touched
    }
}

impl Hidegit {
    /// Shows the history of one area, or all of it again.
    pub(crate) fn narrow_history(&mut self, index: usize, area: Option<PathBuf>) -> Task<Message> {
        self.next_operation_id += 1;
        let id = self.next_operation_id;
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        repo.below = area.map(|area| {
            let view = GraphView {
                viewport_rows: repo.graph.viewport_rows,
                loading_more: true,
                ..GraphView::default()
            };
            Below {
                area,
                id,
                view,
                read: 0,
                total: repo.graph.total,
            }
        });
        self.read_on(index)
    }

    /// Reads it again from the newest commit on. What is there stays until the first
    /// stretch has arrived.
    pub(crate) fn read_area_again(&mut self, index: usize) -> Task<Message> {
        self.next_operation_id += 1;
        let id = self.next_operation_id;
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        let is_gone = |below: &mut Below| !repo.areas.contains(&below.area);
        if repo.below.as_mut().is_some_and(is_gone) {
            repo.below = None;
        }
        if let Some(below) = &mut repo.below {
            (below.id, below.read) = (id, 0);
            below.view.loading_more = true;
        }
        self.read_on(index)
    }

    fn read_on(&self, index: usize) -> Task<Message> {
        let Some(repo) = self.app.repos.get(index) else {
            return Task::none();
        };
        let Some(below) = repo.below.as_ref().filter(|below| below.view.loading_more) else {
            return Task::none();
        };
        let backend = Arc::clone(&repo.backend);
        let (area, id, from) = (below.area.clone(), below.id, below.read);
        blocking(move || backend.log_below(&RevSpec::All, &area, from))
            .map(move |read| Message::Repo(index, RepoMessage::AreaRead(id, Box::new(read))))
    }

    pub(crate) fn area_read(
        &mut self,
        index: usize,
        id: u64,
        read: Result<Stretch, UiError>,
    ) -> Task<Message> {
        let below = self.app.repos.get_mut(index);
        let below = below.and_then(|repo| repo.below.as_mut());
        let Some(below) = below.filter(|below| below.id == id) else {
            return Task::none();
        };
        let stretch = match read {
            Ok(stretch) => stretch,
            Err(error) => {
                below.view.loading_more = false;
                self.app.toast(&error);
                return Task::none();
            }
        };
        let view = &mut below.view;
        let anchor = view.anchor();
        let selected = view.commits.get(view.selected).map(|commit| commit.id);
        if below.read == 0 {
            view.commits.clear();
        }
        view.commits.extend(stretch.commits);
        view.total = view.commits.len();
        view.loading_more = stretch.read < stretch.total;
        (below.read, below.total) = (stretch.read, stretch.total);
        let place = selected.and_then(|id| view.commits.iter().position(|one| one.id == id));
        view.selected = place.unwrap_or_default();
        if let Some(anchor) = anchor {
            view.restore_anchor(anchor);
        }
        view.clamp_scroll();
        self.read_on(index)
    }
}

#[cfg(test)]
mod tests;

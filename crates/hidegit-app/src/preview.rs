//! What a diff has no lines for: a file Git does not track yet, and pictures.
//!
//! Read when such a file is opened, on its own, because neither is needed to
//! list the changes and a picture can be large.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hidegit_core::GitBackend;
use hidegit_core::error::GitError;
use hidegit_core::model::{ChangeStatus, DiffTarget, FileDiff, FileDiffContent};

use crate::state::{DetailPane, OpenRepo, Section, StagingRow};

/// Which file a preview is of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Of {
    pub path: PathBuf,
    /// What it was called before, when it was renamed.
    from: Option<PathBuf>,
    /// The two versions to compare, or `None` for a file that is not tracked.
    target: Option<DiffTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// A file that is not tracked, as the diff that adding it would make.
    Added(FileDiff),
    /// The versions of a picture. One is missing where it was added or deleted.
    Picture {
        old: Option<Arc<Vec<u8>>>,
        new: Option<Arc<Vec<u8>>>,
    },
}

/// The preview of the file that is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub of: Of,
    /// `None` until it was read, and when there is nothing to show after all.
    pub content: Option<Content>,
}

/// The kinds of picture that can be drawn, by the ending of their name.
pub fn is_picture(path: &Path) -> bool {
    const ENDINGS: [&str; 9] = [
        "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff",
    ];
    path.extension()
        .and_then(|ending| ending.to_str())
        .is_some_and(|ending| ENDINGS.iter().any(|e| e.eq_ignore_ascii_case(ending)))
}

/// What the open file needs read, if its diff does not say it all.
pub fn wanted(repo: &OpenRepo) -> Option<Of> {
    let target = match &repo.detail {
        DetailPane::Commit { detail, .. } => DiffTarget::Commit(detail.commit.id),
        DetailPane::WorkingDirectory {
            selected: Some(StagingRow { section, index }),
            ..
        } => match section {
            Section::Staged => DiffTarget::Staged,
            Section::Unstaged => DiffTarget::Unstaged,
            Section::Untracked => {
                return Some(Of {
                    path: repo.status.untracked.get(*index)?.clone(),
                    from: None,
                    target: None,
                });
            }
            Section::Conflicted => return None,
        },
        _ => return None,
    };
    let file = crate::diff::open(&repo.detail)?;
    let unseen = matches!(
        file.content,
        FileDiffContent::Binary | FileDiffContent::TooLarge { .. }
    );
    if !unseen || !is_picture(&file.path) {
        return None;
    }
    let from = match &file.status {
        ChangeStatus::Renamed { from } | ChangeStatus::Copied { from } => Some(from.clone()),
        _ => None,
    };
    Some(Of {
        path: file.path.clone(),
        from,
        target: Some(target),
    })
}

/// Reads it. Blocking.
pub fn read(backend: &dyn GitBackend, of: &Of) -> Result<Option<Content>, GitError> {
    let picture = |target| {
        let from = of.from.as_deref().unwrap_or(&of.path);
        let sides = backend.sides(target, from, &of.path)?;
        Ok(Some(Content::Picture {
            old: sides.old.map(Arc::new),
            new: sides.new.map(Arc::new),
        }))
    };
    match &of.target {
        Some(target) => picture(target),
        // Against the index, an untracked file is one that was added.
        None if is_picture(&of.path) => picture(&DiffTarget::Unstaged),
        None => Ok(backend.untracked(&of.path)?.map(Content::Added)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Hidegit;
    use crate::fixtures::app_with;
    use crate::message::{Message, RepoMessage};

    fn send(app: &mut Hidegit, message: RepoMessage) {
        let _ = app.update(Message::Repo(0, message));
    }

    /// Two untracked files, the first of them open.
    fn two_new() -> Hidegit {
        let mut app = app_with(1);
        let repo = &mut app.app.repos[0];
        repo.status.untracked = vec!["a.txt".into(), "b.txt".into()];
        repo.detail = DetailPane::WorkingDirectory {
            staged: Box::default(),
            unstaged: Box::default(),
            selected: None,
            lines: std::collections::BTreeSet::new(),
        };
        open(&mut app, 0);
        app
    }

    fn open(app: &mut Hidegit, index: usize) {
        let section = Section::Untracked;
        let row = StagingRow { section, index };
        send(app, RepoMessage::StagingRowSelected(row));
    }

    fn added(path: &str) -> Content {
        Content::Added(FileDiff {
            modes: Default::default(),
            path: path.into(),
            status: ChangeStatus::Added,
            content: FileDiffContent::Binary,
        })
    }

    #[test]
    fn what_was_read_is_shown_only_while_its_file_is_open() {
        let mut app = two_new();
        let first = app.app.repos[0].preview.clone().expect("asked for");
        assert_eq!(first.of.path, Path::new("a.txt"));
        assert_eq!(first.content, None);

        open(&mut app, 1);
        let loaded = |of: &Of, content| {
            RepoMessage::PreviewLoaded(Box::new(of.clone()), Box::new(Ok(Some(content))))
        };
        send(&mut app, loaded(&first.of, added("a.txt")));
        let second = app.app.repos[0].preview.clone().expect("asked for");
        assert_eq!(second.content, None, "the first came too late");

        send(&mut app, loaded(&second.of, added("b.txt")));
        let shown = crate::diff::shown(&app.app.repos[0]).expect("a diff");
        assert_eq!(shown.path, Path::new("b.txt"));
    }

    #[test]
    fn only_pictures_that_have_no_lines_are_read() {
        assert!(is_picture(Path::new("a/B.PNG")));
        assert!(!is_picture(Path::new("a/png")));
        // Its source is worth more than its looks in a diff.
        assert!(!is_picture(Path::new("a.svg")));
    }
}

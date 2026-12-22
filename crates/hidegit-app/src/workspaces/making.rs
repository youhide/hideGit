//! Making a workspace, and adding repositories to one.
//!
//! The dialog says which ones. Then they are rows of the overview that are not there
//! yet, and each arrives in its row as a fetch does. One that fails keeps its row, with
//! the reason and a way to try again.

use std::path::{Path, PathBuf};

use hidegit_core::gather::{self, OnDisk, Place, Unmovable};
use hidegit_core::listed::{self, List, Listed, Saved};

use hidegit_core::redact::without_passwords;
use hidegit_core::watch::Change;

use super::rounds::Step;
use super::{Workspace, WorkspaceMessage, folder_name};
use crate::Hidegit;
use crate::app::{blocking, pick_folder, repository_name};
use crate::i18n::Catalogue;
use crate::message::{Message, RepoMessage, UiError};
use crate::task::Task;

/// A repository that is to be in a workspace and is not there yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coming {
    pub place: Place,
    pub source: Source,
    /// None while nobody has asked for it.
    pub step: Option<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Clone {
        url: String,
    },
    /// From where the list of the workspace says.
    Listed(Listed),
    /// From this folder, which is not there any more afterwards.
    Move {
        from: PathBuf,
    },
}

impl Source {
    /// The address or the folder, for somebody to agree to.
    pub fn said(&self, text: &Catalogue) -> String {
        match self {
            Self::Clone { url } => without_passwords(url).into_owned(),
            Self::Move { from } => from.display().to_string(),
            Self::Listed(listed) => match listed.branch() {
                Some(branch) => {
                    let what: [(&str, &dyn std::fmt::Display); 2] =
                        [("url", &listed.url()), ("branch", &branch)];
                    text.fill("list.with-branch", &what)
                }
                None => listed.url().to_owned(),
            },
        }
    }
}

/// One that somebody wants here, and from where.
pub type Pick = (Place, Source);

impl Coming {
    pub fn pick(&self) -> Pick {
        (self.place.clone(), self.source.clone())
    }

    pub fn is_listed(&self) -> bool {
        matches!(self.source, Source::Listed(_))
    }

    pub(super) fn is_under_way(&self) -> bool {
        self.step.as_ref().is_some_and(|step| !step.is_over())
    }
}

impl Workspace {
    /// Those of the list that are not here, and that nothing is being done about.
    pub fn missing(&self) -> impl Iterator<Item = &Coming> {
        let coming = self.coming.iter();
        coming.filter(|one| one.is_listed() && !one.is_under_way())
    }

    /// Whether the list has all that are here.
    pub fn is_listed(&self) -> bool {
        let mut members = self.members.iter();
        members.all(|one| self.list.has(&self.name_of(&one.path)))
    }

    /// Takes in what the list says now.
    pub(super) fn read_list(&mut self, list: List) {
        let is_known = |one: &Coming| match &one.source {
            Source::Listed(listed) => list.missing.contains(listed) || one.is_under_way(),
            _ => true,
        };
        self.coming.retain(|one| is_known(one));
        for listed in &list.missing {
            if self.coming.iter().any(|one| one.place == *listed.place()) {
                continue;
            }
            self.coming.push(Coming {
                place: listed.place().clone(),
                source: Source::Listed(listed.clone()),
                step: None,
            });
        }
        self.list = list;
    }
}

/// What the dialog has so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gathering {
    /// The workspace they are added to. None for a new one.
    pub into: Option<PathBuf>,
    /// The names that are taken in it.
    pub taken: Vec<String>,
    pub name: String,
    /// What the folder of a new one is made in.
    pub folder: Option<PathBuf>,
    /// Typed, and not added yet.
    pub url: String,
    pub members: Vec<Wanted>,
    /// It is being made.
    pub is_busy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub place: Place,
    pub from: From,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum From {
    Url(String),
    /// One on this machine. It is cloned from where it comes from and stays, unless
    /// somebody says that it is to be moved.
    Disk {
        found: Box<OnDisk>,
        is_moved: bool,
    },
}

impl Wanted {
    fn source(self) -> Source {
        match self.from {
            From::Url(url) => Source::Clone { url },
            From::Disk { found, is_moved } if is_moved => Source::Move { from: found.path },
            From::Disk { found, .. } => {
                let here = found.path.display().to_string();
                let url = found.url.unwrap_or(here);
                Source::Clone { url }
            }
        }
    }
}

impl Gathering {
    /// Where a new one would be.
    pub fn root(&self) -> Option<PathBuf> {
        let name = Place::new(self.name.trim()).ok()?;
        let is_one = !name.as_str().contains('/');
        let folder = self.folder.as_ref().filter(|_| is_one)?;
        Some(folder.join(name.as_str()))
    }

    /// What is needed before it can go ahead, by the key of what says so.
    pub fn lacks(&self) -> Option<&'static str> {
        let is_new = self.into.is_none();
        let has_some = !self.members.is_empty() || !self.url.trim().is_empty();
        if is_new && self.name.trim().is_empty() {
            Some("making.lacks.name")
        } else if is_new && self.folder.is_none() {
            Some("making.lacks.folder")
        } else if is_new && self.root().is_none() {
            Some("making.lacks.good-name")
        } else if !has_some {
            Some("making.lacks.repository")
        } else {
            None
        }
    }

    /// Whether there is enough to go ahead with.
    pub fn is_ready(&self) -> bool {
        self.lacks().is_none() && !self.is_busy
    }

    /// Takes in one that is called `name`, or `name-2` where that is taken.
    fn add(&mut self, name: &str, from: From) -> Result<(), UiError> {
        let is_taken = |name: &str| {
            let same = |other: &str| other.eq_ignore_ascii_case(name);
            self.taken.iter().any(|taken| same(taken))
                || self.members.iter().any(|one| same(one.place.as_str()))
        };
        let numbered = (2..).map(|number| format!("{name}-{number}"));
        let mut names = std::iter::once(name.to_owned()).chain(numbered);
        let free = names.find(|name| !is_taken(name)).unwrap_or_default();
        let place = Place::new(&free)?;
        self.members.push(Wanted { place, from });
        Ok(())
    }

    fn add_typed(&mut self) -> Result<(), UiError> {
        let url = self.url.trim().to_owned();
        if url.is_empty() {
            return Ok(());
        }
        self.add(&repository_name(&url), From::Url(url.clone()))?;
        self.url.clear();
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub enum MakingMessage {
    /// A new workspace, or more of the one on screen.
    Asked {
        is_new: bool,
    },
    Named(String),
    FolderAsked,
    FolderPicked(Option<PathBuf>),
    Typed(String),
    Added,
    DiskAsked,
    DiskPicked(Option<PathBuf>),
    Looked(Result<Box<OnDisk>, UiError>),
    /// Whether the one of that number is moved.
    Moved(usize, bool),
    Removed(usize),
    Accepted,
    Dismissed,
    Made(PathBuf, Vec<Coming>, Result<(), UiError>),
    /// Bring these, which are not there. A list can change while somebody looks at it,
    /// so this has what was on screen, and one that is not the same any more stays.
    Brought(Vec<Pick>),
    /// All that the list has and the folder does not. Every address is shown first.
    AllAsked,
    AllAccepted,
    AllDismissed,
    /// Write down which repositories there are, for whoever clones the workspace.
    ListAsked,
    ListSaved(PathBuf, Result<Saved, UiError>),
    /// Leave this one where it is.
    Forgotten(Place),
}

impl std::convert::From<MakingMessage> for Message {
    fn from(message: MakingMessage) -> Self {
        WorkspaceMessage::Making(message).into()
    }
}

/// The README of a new workspace: what it is, and what is in it.
fn readme(name: &str, coming: &[Coming], text: &Catalogue) -> String {
    let mut said = format!("# {name}\n\n{}\n\n", text.get("making.readme"));
    for one in coming {
        said += &format!("- {}\n", one.place);
    }
    said
}

/// Why one on this machine cannot be moved.
pub fn why_not(why: Unmovable, text: &Catalogue) -> String {
    let key = match why {
        Unmovable::HasWorktrees => "making.stays.worktrees",
        Unmovable::IsPartOfAnother => "making.stays.part",
        Unmovable::Around => "making.stays.around",
        Unmovable::OnAnotherDisk => "making.stays.disk",
    };
    text.get(key).to_owned()
}

impl Hidegit {
    pub(super) fn update_making(&mut self, message: MakingMessage) -> Task<Message> {
        match message {
            MakingMessage::Asked { is_new } => {
                self.ask_what_to_gather(is_new);
                return Task::none();
            }
            MakingMessage::Dismissed => {
                self.app.gathering = None;
                return Task::none();
            }
            MakingMessage::Made(root, coming, made) => return self.made(root, coming, made),
            MakingMessage::Brought(picks) => return self.bring(&picks),
            MakingMessage::AllAsked => {
                let missing = self.app.around().into_iter().flat_map(Workspace::missing);
                let missing: Vec<_> = missing.map(Coming::pick).collect();
                self.app.cloning = (!missing.is_empty()).then_some(missing);
                // Its rows are where they arrive.
                return self.go_to_overview();
            }
            MakingMessage::AllAccepted => {
                let picks = self.app.cloning.take().unwrap_or_default();
                return self.bring(&picks);
            }
            MakingMessage::AllDismissed => {
                self.app.cloning = None;
                return Task::none();
            }
            MakingMessage::ListAsked => return self.save_list(),
            MakingMessage::ListSaved(root, saved) => return self.list_saved(root, saved),
            MakingMessage::Forgotten(place) => {
                if let Some(workspace) = self.around_mut() {
                    workspace.coming.retain(|one| one.place != place);
                }
                return Task::none();
            }
            _ => {}
        }

        let pick = |key: &str| self.app.text.get(key).to_owned();
        let (where_to, which) = (pick("making.pick-folder"), pick("making.pick-disk"));
        let Some(gathering) = self.app.gathering.as_mut().filter(|one| !one.is_busy) else {
            return Task::none();
        };
        let mut refused = None;
        match message {
            MakingMessage::Named(name) => gathering.name = name,
            MakingMessage::Typed(url) => gathering.url = url,
            MakingMessage::Added => refused = gathering.add_typed().err(),
            MakingMessage::Removed(at) => {
                if at < gathering.members.len() {
                    gathering.members.remove(at);
                }
            }
            MakingMessage::Moved(at, now) => {
                if let Some(From::Disk { found, is_moved }) =
                    gathering.members.get_mut(at).map(|one| &mut one.from)
                {
                    *is_moved = now && found.unmovable.is_none();
                }
            }
            MakingMessage::FolderAsked => {
                return pick_folder(where_to)
                    .map(|picked| MakingMessage::FolderPicked(picked).into());
            }
            MakingMessage::FolderPicked(folder) => {
                gathering.folder = folder.or(gathering.folder.take());
            }
            MakingMessage::DiskAsked => {
                return pick_folder(which).map(|picked| MakingMessage::DiskPicked(picked).into());
            }
            MakingMessage::DiskPicked(Some(path)) => {
                return blocking(move || gather::look(&path).map(Box::new))
                    .map(|found| MakingMessage::Looked(found).into());
            }
            MakingMessage::Looked(Ok(found)) => {
                let is_there = gathering.members.iter().any(|one| match &one.from {
                    From::Disk { found: other, .. } => other.path == found.path,
                    From::Url(_) => false,
                });
                if !is_there {
                    let name = folder_name(&found.path);
                    let is_moved = false;
                    refused = gathering.add(&name, From::Disk { found, is_moved }).err();
                }
            }
            MakingMessage::Looked(Err(error)) => self.app.toast(&error),
            MakingMessage::Accepted => return self.gather(),
            _ => {}
        }
        if let Some(refused) = refused {
            self.app.toast(&refused);
        }
        Task::none()
    }

    fn ask_what_to_gather(&mut self, is_new: bool) {
        let around = self.app.around().filter(|_| !is_new);
        let taken = around.map(|workspace| {
            let members = workspace.members.iter();
            let members = members.map(|one| workspace.name_of(&one.path));
            let coming = workspace.coming.iter().map(|one| one.place.to_string());
            members.chain(coming).collect()
        });
        if !is_new && taken.is_none() {
            return;
        }
        // Beside what was worked on last is where a product usually is.
        let last = self.app.recents.first().and_then(|path| path.parent());
        self.app.gathering = Some(Gathering {
            into: around.map(|workspace| workspace.root.path.clone()),
            taken: taken.unwrap_or_default(),
            folder: last.filter(|_| is_new).map(Path::to_path_buf),
            ..Gathering::default()
        });
    }

    /// Does what the dialog says.
    fn gather(&mut self) -> Task<Message> {
        let Some(gathering) = self.app.gathering.as_mut().filter(|one| one.is_ready()) else {
            return Task::none();
        };
        // What was typed was meant, though nobody pressed the button beside it.
        if let Err(refused) = gathering.add_typed() {
            self.app.toast(&refused);
            return Task::none();
        }
        let coming = gathering.members.iter().cloned().map(|one| Coming {
            place: one.place.clone(),
            source: one.source(),
            step: None,
        });
        let coming: Vec<_> = coming.collect();
        if let Some(root) = gathering.into.clone() {
            let picks: Vec<_> = coming.iter().map(Coming::pick).collect();
            self.app.gathering = None;
            let mut all = self.app.workspaces.iter_mut();
            if let Some(workspace) = all.find(|one| one.root.path == root) {
                workspace.coming.extend(coming);
            }
            let go = self.go_to_overview();
            return Task::batch([go, self.bring_all(&root, &picks)]);
        }
        let Some(root) = gathering.root() else {
            return Task::none();
        };
        gathering.is_busy = true;
        let readme = readme(gathering.name.trim(), &coming, &self.app.text);
        let places: Vec<_> = coming.iter().map(|one| one.place.clone()).collect();
        let at = root.clone();
        blocking(move || gather::make_workspace(&at, &places, &readme))
            .map(move |made| MakingMessage::Made(root.clone(), coming.clone(), made).into())
    }

    fn made(
        &mut self,
        root: PathBuf,
        coming: Vec<Coming>,
        made: Result<(), UiError>,
    ) -> Task<Message> {
        if let Err(error) = made {
            // The dialog stays, with everything in it, to choose another name.
            if let Some(gathering) = &mut self.app.gathering {
                gathering.is_busy = false;
            }
            self.app.toast(&error);
            return Task::none();
        }
        self.app.gathering = None;
        let mut workspace = Workspace::new(root.clone(), Vec::new());
        let picks: Vec<_> = coming.iter().map(Coming::pick).collect();
        workspace.coming = coming;
        workspace.is_opening = true;
        self.app.workspaces.push(workspace);
        let bring = self.bring_all(&root, &picks);
        Task::batch([Task::done(Message::OpenRepository(root)), bring])
    }

    /// Brings what is not there to the workspace on screen.
    fn bring(&mut self, picks: &[Pick]) -> Task<Message> {
        let Some(root) = self.app.around().map(|one| one.root.path.clone()) else {
            return Task::none();
        };
        self.bring_all(&root, picks)
    }

    fn bring_all(&mut self, root: &Path, picks: &[Pick]) -> Task<Message> {
        let is_meant = |one: &Coming| picks.contains(&one.pick());
        // One that is moved is closed first: what is open is its old folder.
        let mut all = self.app.workspaces.iter();
        let workspace = all.find(|one| one.root.path == *root);
        let moved = workspace.into_iter().flat_map(|one| &one.coming);
        let moved = moved.filter(|one| is_meant(one)).filter_map(|one| {
            let Source::Move { from } = &one.source else {
                return None;
            };
            Some(from.clone())
        });
        let mut closing = Vec::new();
        for from in moved.collect::<Vec<_>>() {
            let mut open = self.app.repos.iter();
            if let Some(index) = open.position(|repo| repo.path == from) {
                closing.push(self.update(Message::CloseRepository(index)));
            }
            closing.push(self.update(Message::RepositoryForgotten(from)));
        }
        closing.push(self.begin_bringing(root, picks));
        Task::batch(closing)
    }

    fn save_list(&self) -> Task<Message> {
        let Some(workspace) = self.app.around() else {
            return Task::none();
        };
        let root = workspace.root.path.clone();
        let members = workspace.members.iter().map(|one| one.path.clone());
        let members: Vec<_> = members.collect();
        let at = root.clone();
        blocking(move || listed::save(&at, &members))
            .map(move |saved| MakingMessage::ListSaved(root.clone(), saved).into())
    }

    fn list_saved(&mut self, root: PathBuf, saved: Result<Saved, UiError>) -> Task<Message> {
        let saved = match saved {
            Ok(saved) => saved,
            Err(error) => {
                self.app.toast(&error);
                return Task::none();
            }
        };
        let left_out = saved.left_out.join(", ");
        let (title, body) = match (saved.added, saved.left_out.is_empty()) {
            (0, true) => ("list.saved.nothing", "list.saved.nothing.body"),
            (0, false) => ("list.saved.nothing", "list.saved.left-out"),
            (_, true) => ("list.saved", "list.saved.body"),
            (_, false) => ("list.saved", "list.saved.left-out"),
        };
        let what: [(&str, &dyn std::fmt::Display); 2] =
            [("file", &listed::NAME), ("names", &left_out)];
        self.app.note(title, body, &what);
        let mut open = self.app.repos.iter();
        let open = open.position(|repo| repo.path == root).map(|index| {
            let changed = RepoMessage::RepositoryChanged(Change::Repository);
            Task::done(Message::Repo(index, changed))
        });
        Task::batch([self.look_around(root)].into_iter().chain(open))
    }
}

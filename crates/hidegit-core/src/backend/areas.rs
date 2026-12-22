//! The packages of a repository that has several, and the history of one of them.
//!
//! An area is a folder. Which ones there are is what the tracked files say, and reading
//! them runs nothing: the manifests are parsed, and no package manager is asked.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::thread;

use gix::bstr::{BStr, BString, ByteSlice as _};
use gix::glob::wildmatch;
use gix::objs::FindExt as _;

use super::gix_read::{self, WalkEntry};
use crate::error::GitError;
use crate::model::Stretch;

/// What makes a folder below the root a package, when nothing at the root says which
/// are.
const MANIFESTS: [&str; 14] = [
    "Cargo.toml",
    "package.json",
    "go.mod",
    "pyproject.toml",
    "setup.py",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "Package.swift",
    "composer.json",
    "Gemfile",
    "mix.exs",
    "pubspec.yaml",
    "deno.json",
];

/// No manifest that somebody wrote is this large.
const LARGEST: usize = 1024 * 1024;

/// How many commits are read before what was found is shown.
const STRETCH: usize = 16_384;

/// Objects of one thread that are kept, in bytes.
const CACHE: usize = 4 * 1024 * 1024;

/// The folders of the packages, by path. None unless there are two.
pub(crate) fn find(repo: &gix::Repository) -> Result<Vec<PathBuf>, GitError> {
    let index = repo
        .index_or_empty()
        .map_err(|e| GitError::gix("reading the index", e))?;
    // Folder and manifest, for everything below the root, and what is at the root.
    let mut packages: Vec<(&BStr, &BStr)> = Vec::new();
    let mut root: BTreeMap<&BStr, gix::ObjectId> = BTreeMap::new();
    for entry in index.entries() {
        let path = entry.path(&index);
        let (folder, name) = match path.rfind_byte(b'/') {
            Some(at) => (path[..at].as_bstr(), path[at + 1..].as_bstr()),
            None => (BStr::new(b""), path),
        };
        if folder.is_empty() {
            root.insert(name, entry.id);
        } else if MANIFESTS.iter().any(|manifest| name == manifest) {
            packages.push((folder, name));
        }
    }

    let read = |name: &str| {
        let id = root.get(BStr::new(name))?;
        let header = repo.find_header(*id).ok()?;
        if header.size() > LARGEST as u64 {
            return None;
        }
        let blob = repo.find_blob(*id).ok()?;
        blob.data.to_str().ok().map(str::to_owned)
    };
    let declared = [
        ("Cargo.toml", read("Cargo.toml").map(|said| cargo(&said))),
        ("package.json", read("package.json").map(|said| npm(&said))),
        (
            "package.json",
            read("pnpm-workspace.yaml").map(|said| pnpm(&said)),
        ),
    ];
    let declared = declared
        .into_iter()
        .filter_map(|(manifest, globs)| Some((manifest, globs?)))
        .filter(|(_, globs)| !globs.is_empty());
    let mut found = BTreeSet::new();
    let mut is_declared = false;
    for (manifest, globs) in declared {
        is_declared = true;
        let of_its_kind = packages.iter().filter(|(_, name)| *name == manifest);
        let members = of_its_kind.filter(|(folder, _)| globs.take(folder));
        found.extend(members.map(|(folder, _)| *folder));
    }
    if !is_declared {
        let top = packages
            .iter()
            .filter(|(folder, _)| !folder.contains(&b'/'));
        found.extend(top.map(|(folder, _)| *folder));
    }
    if found.len() < 2 {
        return Ok(Vec::new());
    }
    let paths = found.into_iter().map(gix::path::from_bstr);
    Ok(paths.map(std::borrow::Cow::into_owned).collect())
}

/// Which folders a manifest at the root means.
#[derive(Debug, Default, PartialEq, Eq)]
struct Globs {
    of: Vec<BString>,
    not: Vec<BString>,
}

impl Globs {
    /// With `!` before what is left out, as npm and pnpm have it.
    fn new<'a>(said: impl IntoIterator<Item = &'a str>) -> Self {
        let mut globs = Self::default();
        for one in said {
            let (list, one) = match one.strip_prefix('!') {
                Some(one) => (&mut globs.not, one),
                None => (&mut globs.of, one),
            };
            let one = one.trim_start_matches("./").trim_end_matches('/');
            if !one.is_empty() {
                list.push(one.into());
            }
        }
        globs
    }

    fn is_empty(&self) -> bool {
        self.of.is_empty()
    }

    fn take(&self, folder: &BStr) -> bool {
        let mode = wildmatch::Mode::NO_MATCH_SLASH_LITERAL;
        let any = |globs: &[BString]| {
            globs
                .iter()
                .any(|glob| gix::glob::wildmatch(glob.as_bstr(), folder, mode))
        };
        any(&self.of) && !any(&self.not)
    }
}

fn cargo(said: &str) -> Globs {
    let Ok(manifest) = said.parse::<toml::Table>() else {
        return Globs::default();
    };
    let list = |name: &str| {
        let list = manifest.get("workspace")?.get(name)?.as_array()?;
        Some(list.iter().filter_map(toml::Value::as_str))
    };
    let mut globs = Globs::new(list("members").into_iter().flatten());
    globs.not = Globs::new(list("exclude").into_iter().flatten()).of;
    globs
}

fn npm(said: &str) -> Globs {
    let Ok(manifest) = serde_json::from_str::<serde_json::Value>(said) else {
        return Globs::default();
    };
    let list = manifest.get("workspaces").and_then(|said| {
        // Yarn has them one level further down.
        said.as_array().or_else(|| said.get("packages")?.as_array())
    });
    Globs::new(list.into_iter().flatten().filter_map(|one| one.as_str()))
}

/// The list below `packages:`. The file is YAML, and this is all of it that is needed.
fn pnpm(said: &str) -> Globs {
    let bare = |one: &str| {
        let one = one.trim();
        let quoted = |mark: char| {
            one.strip_prefix(mark)?
                .split(mark)
                .next()
                .map(str::to_owned)
        };
        quoted('\'').or_else(|| quoted('"')).unwrap_or_else(|| {
            let end = one.find(" #").unwrap_or(one.len());
            one[..end].trim().to_owned()
        })
    };
    let mut found = Vec::new();
    let mut is_inside = false;
    for line in said.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("packages:") {
            is_inside = true;
            let rest = rest.trim().strip_prefix('[');
            let rest = rest.and_then(|rest| rest.split(']').next());
            found.extend(rest.into_iter().flat_map(|rest| rest.split(',')).map(bare));
            continue;
        }
        match trimmed.strip_prefix('-') {
            Some(one) if is_inside => found.push(bare(one)),
            // Something else begins.
            _ => is_inside = false,
        }
    }
    Globs::new(found.iter().map(String::as_str))
}

/// Which of `entries` changed something below `folder`, read from `from` on for one
/// stretch.
///
/// A merge counts when it differs from all of its parents, which is when something was
/// decided in it. Only the ids of trees are compared, so the cost of a commit is to
/// read it and one tree for each part of `folder`.
pub(crate) fn below(
    repo: &gix::ThreadSafeRepository,
    entries: &[WalkEntry],
    folder: &Path,
    from: usize,
) -> Result<Stretch, GitError> {
    let from = from.min(entries.len());
    let read = entries.len().min(from.saturating_add(STRETCH));
    let stretch = &entries[from..read];
    let folder = gix::path::to_unix_separators_on_windows(gix::path::into_bstr(folder));
    let parts: Vec<&BStr> = folder.split_str("/").map(BStr::new).collect();

    let threads = thread::available_parallelism()
        .map_or(1, NonZero::get)
        .min(4);
    let share = stretch.len().div_ceil(threads).max(1);
    let found = thread::scope(|scope| {
        let work = stretch.chunks(share).map(|share| {
            let parts = &parts;
            scope.spawn(move || Reader::new(repo, parts).changed(share))
        });
        // All of them are started before the first is waited for.
        let work: Vec<_> = work.collect();
        let done = work.into_iter().map(|one| match one.join() {
            Ok(found) => found,
            Err(panic) => std::panic::resume_unwind(panic),
        });
        done.collect::<Result<Vec<_>, _>>()
    })?;

    let repo = repo.to_thread_local();
    let refs = gix_read::refs(&repo)?;
    Ok(Stretch {
        commits: gix_read::hydrate(&repo, &found.concat(), &refs)?,
        read,
        total: entries.len(),
    })
}

/// Reads what a folder is in one commit after the other.
struct Reader<'a> {
    repo: gix::Repository,
    parts: &'a [&'a BStr],
    /// What each part is in a tree. Most commits leave most trees as they are.
    trees: Vec<HashMap<gix::ObjectId, Option<gix::ObjectId>>>,
    commits: HashMap<gix::ObjectId, Option<gix::ObjectId>>,
    buffer: Vec<u8>,
}

impl<'a> Reader<'a> {
    fn new(repo: &gix::ThreadSafeRepository, parts: &'a [&'a BStr]) -> Self {
        let mut repo = repo.to_thread_local();
        repo.object_cache_size_if_unset(CACHE);
        Self {
            repo,
            parts,
            trees: vec![HashMap::new(); parts.len()],
            commits: HashMap::new(),
            buffer: Vec::new(),
        }
    }

    fn changed(mut self, entries: &[WalkEntry]) -> Result<Vec<WalkEntry>, GitError> {
        let mut found = Vec::new();
        for entry in entries {
            let now = self.at(&entry.id)?;
            let mut before = Vec::with_capacity(entry.parents.len());
            for parent in &entry.parents {
                before.push(self.at(parent)?);
            }
            let is_changed = match before.is_empty() {
                true => now.is_some(),
                false => before.iter().all(|before| *before != now),
            };
            if is_changed {
                found.push(entry.clone());
            }
        }
        Ok(found)
    }

    /// The id of the folder in a commit. None where it is not, and in one that a
    /// shallow clone has left out.
    fn at(&mut self, commit: &crate::model::ObjectId) -> Result<Option<gix::ObjectId>, GitError> {
        let commit = gix_read::to_gix_id(*commit);
        if let Some(known) = self.commits.get(&commit) {
            return Ok(*known);
        }
        let found = self.look(commit)?;
        self.commits.insert(commit, found);
        Ok(found)
    }

    fn look(&mut self, commit: gix::ObjectId) -> Result<Option<gix::ObjectId>, GitError> {
        if !self.repo.has_object(commit) {
            return Ok(None);
        }
        let objects = &self.repo.objects;
        let mut at = objects
            .find_commit_iter(&commit, &mut self.buffer)
            .map_err(|e| GitError::gix("reading a commit", e))?
            .tree_id()
            .map_err(|e| GitError::gix("decoding a commit", e))?;
        for (part, known) in self.parts.iter().zip(&mut self.trees) {
            let next = match known.get(&at) {
                Some(next) => *next,
                None => {
                    let tree = objects
                        .find_tree_iter(&at, &mut self.buffer)
                        .map_err(|e| GitError::gix("reading a tree", e))?;
                    let mut next = None;
                    for entry in tree {
                        let entry = entry.map_err(|e| GitError::gix("decoding a tree", e))?;
                        if entry.filename == *part {
                            next = entry.mode.is_tree().then(|| entry.oid.to_owned());
                            break;
                        }
                    }
                    known.insert(at, next);
                    next
                }
            };
            let Some(next) = next else {
                return Ok(None);
            };
            at = next;
        }
        Ok(Some(at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn takes(globs: &Globs, folder: &str) -> bool {
        globs.take(folder.into())
    }

    #[test]
    fn a_cargo_workspace_names_its_members() {
        let globs = cargo(
            "[workspace]\nmembers = [\"crates/*\", \"./xtask/\"]\nexclude = [\"crates/old\"]\n",
        );
        assert!(takes(&globs, "crates/core") && takes(&globs, "xtask"));
        assert!(!takes(&globs, "crates/old") && !takes(&globs, "crates/core/fuzz"));
        assert!(cargo("[package]\nname = \"one\"\n").is_empty());
        assert!(cargo("this is [ not toml").is_empty());
    }

    #[test]
    fn npm_and_yarn_say_it_in_two_ways() {
        for said in [
            r#"{"workspaces": ["packages/**", "!packages/old"]}"#,
            r#"{"workspaces": {"packages": ["packages/**", "!packages/old"]}}"#,
        ] {
            let globs = npm(said);
            assert!(takes(&globs, "packages/a") && takes(&globs, "packages/deep/b"));
            assert!(!takes(&globs, "packages/old") && !takes(&globs, "apps/web"));
        }
        assert!(npm("{\"name\": \"one\"}").is_empty() && npm("{").is_empty());
        assert!(npm(r#"{"workspaces": [1, null]}"#).is_empty());
    }

    #[test]
    fn pnpm_has_a_list_in_yaml() {
        let globs = pnpm(
            "# ours\npackages:\n  # all\n  - 'packages/*'\n  - \"apps/*\" # and these\n  \
             - tools # one\n  - '!apps/old'\ncatalog:\n  - react\n",
        );
        let wanted = Globs::new(["packages/*", "apps/*", "tools", "!apps/old"]);
        assert_eq!(globs, wanted);
        assert_eq!(pnpm("packages: ['a/*', b]\n"), Globs::new(["a/*", "b"]));
        assert!(pnpm("onlyBuiltDependencies:\n  - esbuild\n").is_empty());
    }
}

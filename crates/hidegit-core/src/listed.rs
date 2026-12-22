//! `workspace.toml`: the repositories of a workspace, for whoever clones it. See
//! ADR-0017.
//!
//! The file comes from a repository that anybody may have written. [`Listed`] can only
//! be made by checking what it says, so one that leads out of the workspace, or whose
//! address is a program to run, never gets as far as something that could be cloned.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::backend;
use crate::error::GitError;
use crate::gather::{self, Place};
use crate::ops::{CancelToken, ProgressSink};

/// What the file is called.
pub const NAME: &str = "workspace.toml";

/// More than this was not written by hand, nor by hideGit.
const LARGEST: u64 = 256 * 1024;

/// A repository of the list that can be cloned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    place: Place,
    url: String,
    branch: Option<String>,
}

impl Listed {
    pub fn new(path: &str, url: &str, branch: Option<&str>) -> Result<Self, Why> {
        let place = Place::new(path).map_err(|_| Why::Path)?;
        check_address(url)?;
        if branch.is_some_and(|branch| !is_branch(branch)) {
            return Err(Why::Branch);
        }
        Ok(Self {
            place,
            url: url.to_owned(),
            branch: branch.map(str::to_owned),
        })
    }

    pub fn place(&self) -> &Place {
        &self.place
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }
}

/// What is wrong with an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// It is not a folder of the workspace.
    Path,
    /// Another one is there, around it or in it.
    Twice,
    /// Not an address that a list may have.
    Address,
    /// It has a password or a token in it.
    Secret,
    Branch,
}

/// An entry that is not offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// Its path, as it is written. The address may have a password in it.
    pub path: String,
    pub why: Why,
}

/// What the list of a workspace comes to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct List {
    /// Those with nothing in their place.
    pub missing: Vec<Listed>,
    pub refused: Vec<Refused>,
    /// Why it cannot be read at all.
    pub broken: Option<String>,
    /// Every path in it, whatever it is worth.
    paths: Vec<String>,
}

impl List {
    /// What `said` comes to, wherever it is from. All of it is missing.
    pub fn parse(said: &str) -> Self {
        match entries(said) {
            Ok(entries) => check(&entries),
            Err(broken) => Self {
                broken: Some(broken),
                ..Self::default()
            },
        }
    }

    /// Whether it says anything of repositories.
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.refused.is_empty()
    }

    /// Whether it has the member at `path`, such as `site/docs`.
    pub fn has(&self, path: &str) -> bool {
        self.paths.iter().any(|known| known == path)
    }
}

/// Reads the list of the workspace around `root`. Empty where there is none.
pub fn read(root: &Path) -> List {
    let broken = |said: String| List {
        broken: Some(said),
        ..List::default()
    };
    let said = match text_of(&root.join(NAME)) {
        Ok(Some(said)) => said,
        Ok(None) => return List::default(),
        Err(error) => return broken(error.to_string()),
    };
    let mut list = List::parse(&said);
    // Something with a `.git` of any kind is one that is there, if not a member.
    let is_there = |one: &Listed| fs::symlink_metadata(one.place.below(root).join(".git")).is_ok();
    list.missing.retain(|one| !is_there(one));
    list
}

/// The text of the file, if there is one. A link is not followed: it could lead to a
/// file whose content nobody meant to show.
fn text_of(path: &Path) -> io::Result<Option<String>> {
    let about = match fs::symlink_metadata(path) {
        Ok(about) => about,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !about.is_file() {
        return Err(io::Error::other("it is not a file"));
    }
    if about.len() > LARGEST {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    fs::read_to_string(path).map(Some)
}

/// One of the file, as it is written.
struct Entry {
    path: String,
    url: String,
    branch: Option<String>,
}

fn entries(said: &str) -> Result<Vec<Entry>, String> {
    let table: toml::Table = said
        .parse()
        .map_err(|error: toml::de::Error| error.to_string())?;
    let all = match table.get("repository") {
        None => return Ok(Vec::new()),
        Some(toml::Value::Array(all)) => all,
        Some(_) => return Err("`repository` is not a list".to_owned()),
    };
    // What is missing, or is no text, is as wrong as what is empty.
    let text = |entry: &toml::Value, key: &str| {
        let value = entry.get(key)?;
        Some(value.as_str().unwrap_or_default().to_owned())
    };
    let all = all.iter().map(|entry| Entry {
        path: text(entry, "path").unwrap_or_default(),
        url: text(entry, "url").unwrap_or_default(),
        branch: text(entry, "branch"),
    });
    Ok(all.collect())
}

fn check(entries: &[Entry]) -> List {
    let mut list = List::default();
    // Some systems take `API` and `api` for the same folder.
    let mut taken: Vec<String> = Vec::new();
    for entry in entries {
        let folded = entry.path.to_lowercase() + "/";
        let clashes = |other: &String| other.starts_with(&folded) || folded.starts_with(other);
        let is_twice = taken.iter().any(clashes);
        match Listed::new(&entry.path, &entry.url, entry.branch.as_deref()) {
            Ok(_) if is_twice => list.refuse(entry, Why::Twice),
            Ok(listed) => {
                taken.push(folded);
                list.missing.push(listed);
            }
            Err(why) => list.refuse(entry, why),
        }
        list.paths.push(entry.path.clone());
    }
    list
}

impl List {
    fn refuse(&mut self, entry: &Entry, why: Why) {
        let path = entry.path.clone();
        self.refused.push(Refused { path, why });
    }
}

fn is_branch(said: &str) -> bool {
    let full = format!("refs/heads/{said}");
    !said.starts_with('-') && gix::validate::reference::name(full.as_str().into()).is_ok()
}

/// Whether an address is one that a list may have.
///
/// What Git would take for a path of this machine or for a helper to run is not, and
/// neither is one with a password. What is left is shown to somebody before it is
/// used, so all of it has to be visible.
fn check_address(url: &str) -> Result<(), Why> {
    if !url.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(Why::Address);
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        // `git@host:path`. Without a name `c:path` would be one, which is a disk.
        let (user, rest) = url.split_once('@').ok_or(Why::Address)?;
        let (host, path) = rest.split_once(':').ok_or(Why::Address)?;
        let is_good = is_name(user) && is_name(host) && is_path(path);
        return is_good.then_some(()).ok_or(Why::Address);
    };
    let is_http = matches!(scheme, "https" | "http");
    if !is_http && !matches!(scheme, "ssh" | "git") {
        return Err(Why::Address);
    }
    let (place, path) = rest.split_once('/').ok_or(Why::Address)?;
    let host = match place.rsplit_once('@') {
        Some((user, _)) if is_http || user.contains(':') => return Err(Why::Secret),
        Some((user, host)) if is_name(user) => host,
        Some(_) => return Err(Why::Address),
        None => place,
    };
    // A token can be there too, and no repository needs one.
    if is_http && path.contains(['?', '#']) {
        return Err(Why::Secret);
    }
    let is_port = |port: &str| port.parse::<u16>().is_ok();
    let is_host = match host.strip_prefix('[') {
        Some(rest) => rest.split_once(']').is_some_and(|(address, port)| {
            address.parse::<std::net::Ipv6Addr>().is_ok()
                && (port.is_empty() || port.strip_prefix(':').is_some_and(is_port))
        }),
        None => match host.split_once(':') {
            Some((host, port)) => is_name(host) && is_port(port),
            None => is_name(host),
        },
    };
    (is_host && is_path(path)).then_some(()).ok_or(Why::Address)
}

/// Whether it can be who logs in, or where. `ssh` would take one that begins with `-`
/// for an option.
fn is_name(said: &str) -> bool {
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-._".contains(&byte);
    !said.is_empty() && !said.starts_with(['-', '.']) && said.bytes().all(is_plain)
}

fn is_path(said: &str) -> bool {
    !said.is_empty() && !said.starts_with('-')
}

/// `url` as others can use it: without the name and the password of whoever has it
/// here. `None` for one that only means something on this machine.
fn shareable(url: &str) -> Option<String> {
    let url = match url.split_once("://") {
        Some((scheme @ ("https" | "http"), rest)) => {
            let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
            let (place, path) = rest.split_once('/')?;
            let host = place.rsplit_once('@').map_or(place, |(_, host)| host);
            format!("{scheme}://{host}/{path}")
        }
        Some((scheme, rest)) => {
            let (place, path) = rest.split_once('/')?;
            let place = match place.rsplit_once('@') {
                Some((who, host)) => {
                    let user = who.split_once(':').map_or(who, |(user, _)| user);
                    format!("{user}@{host}")
                }
                None => place.to_owned(),
            };
            format!("{scheme}://{place}/{path}")
        }
        None => url.to_owned(),
    };
    check_address(&url).is_ok().then_some(url)
}

/// What came of saving the list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Saved {
    /// How many are new in it.
    pub added: usize,
    /// Members that have no address others could use, by where they are.
    pub left_out: Vec<String>,
}

/// Adds to the list of the workspace around `root` those of its `members` that are not
/// in it. Everything in the file stays as it is.
pub fn save(root: &Path, members: &[PathBuf]) -> Result<Saved, GitError> {
    let path = root.join(NAME);
    let before = text_of(&path)?;
    let known = match &before {
        Some(said) => entries(said).map_err(GitError::BrokenList)?,
        None => Vec::new(),
    };

    let mut saved = Saved::default();
    let mut more = String::new();
    for member in members {
        let inside = member.strip_prefix(root).unwrap_or(member);
        let parts = inside.components().map(|part| part.as_os_str());
        let parts: Vec<_> = parts.map(|part| part.to_string_lossy()).collect();
        let at = parts.join("/");
        if known.iter().any(|entry| entry.path == at) {
            continue;
        }
        // One that cannot be read has no address that is known either.
        let url = backend::origin(member).ok().flatten();
        let url = url.as_deref().and_then(shareable);
        let Some(listed) = url.and_then(|url| Listed::new(&at, &url, None).ok()) else {
            saved.left_out.push(at);
            continue;
        };
        let text = |said: &str| toml::Value::String(said.to_owned()).to_string();
        more += "\n[[repository]]\n";
        more += &format!("path = {}\n", text(listed.place.as_str()));
        more += &format!("url = {}\n", text(&listed.url));
        saved.added += 1;
    }
    if saved.added == 0 {
        return Ok(saved);
    }

    let start = match &before {
        None => "# The repositories of this workspace, for whoever clones it.\n",
        Some(said) if said.is_empty() || said.ends_with('\n') => "",
        Some(_) => "\n",
    };
    let mut more = start.to_owned() + &more;
    let before = before.unwrap_or_default();
    // Somebody can have written the list in a form that cannot be added to.
    entries(&(before.clone() + &more)).map_err(GitError::BrokenList)?;
    if before.contains("\r\n") {
        more = more.replace('\n', "\r\n");
    }
    let mut file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)?;
    file.write_all(more.as_bytes())?;
    gather::unignore(root, NAME)?;
    Ok(saved)
}

/// Clones a repository of the list to its place.
pub fn clone_listed(
    root: &Path,
    listed: &Listed,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<(), GitError> {
    let from = crate::clone::From {
        url: &listed.url,
        branch: listed.branch.as_deref(),
        is_typed: false,
    };
    gather::bring(root, &listed.place, &from, progress, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_one_of_a_server_and_can_be_seen() {
        for good in [
            "https://git.example/team/api.git",
            "http://127.0.0.1:8080/api",
            "https://[::1]:8443/api.git",
            "ssh://git@git.example:2222/team/api.git",
            "git://git.example/api.git",
            "git@git.example:team/api.git",
            "git@git.example:~ana/api",
        ] {
            assert_eq!(check_address(good), Ok(()), "{good}");
            assert_eq!(shareable(good).as_deref(), Some(good));
        }
        for bad in [
            "",
            "/work/api",
            "../api",
            "file:///work/api",
            "C:\\work\\api",
            "c:work/api",
            "git.example:api",
            "ext::sh -c touch% x",
            "ext::https://git.example/api",
            "fd::3",
            "ftp://git.example/api",
            "HTTPS://git.example/api",
            "--upload-pack=touch x",
            "-u@git.example:api",
            "git@-oProxyCommand=x:api",
            "git@git.example:-x",
            "git@git.example:",
            "ssh://-oProxyCommand=x/api",
            "ssh://%2doProxyCommand/api",
            "ssh://-l@git.example/api",
            "https://git.example",
            "https:///api",
            "https://git.example:port/api",
            "https://git.example/a b",
            "https://git.example/a\nb",
            "https://git.example/a\u{202e}b",
            "https://git.ex\u{430}mple/api",
        ] {
            assert_eq!(check_address(bad), Err(Why::Address), "{bad:?}");
        }
        // Not to be mistaken for the first of the two.
        assert!(check_address("https://git.example\\@evil.example/api").is_err());
        for (secret, without) in [
            (
                "https://ghp_token@git.example/api",
                "https://git.example/api",
            ),
            ("https://ana:pw@git.example/api", "https://git.example/api"),
            (
                "https://git.example/api?private_token=x",
                "https://git.example/api",
            ),
            ("ssh://git:pw@git.example/api", "ssh://git@git.example/api"),
        ] {
            assert_eq!(check_address(secret), Err(Why::Secret), "{secret}");
            assert_eq!(shareable(secret).as_deref(), Some(without));
        }
    }

    #[test]
    fn a_branch_is_no_option() {
        let url = "https://git.example/api";
        for good in ["next", "team/next", "v1.x"] {
            assert!(Listed::new("api", url, Some(good)).is_ok(), "{good}");
        }
        for bad in ["", "-x", "--upload-pack=x", "a..b", "a b", "a\nb", "x.lock"] {
            let listed = Listed::new("api", url, Some(bad));
            assert_eq!(listed, Err(Why::Branch), "{bad:?}");
        }
    }

    #[test]
    fn no_two_are_in_the_same_folder_or_in_each_other() {
        let said = |paths: &[&str]| {
            let entries: Vec<_> = paths
                .iter()
                .map(|path| Entry {
                    path: (*path).to_owned(),
                    url: "https://git.example/r".to_owned(),
                    branch: None,
                })
                .collect();
            check(&entries)
        };
        let list = said(&[
            "api",
            "API",
            "api/docs",
            "apis",
            "site/docs",
            "site",
            "../x",
        ]);
        let missing: Vec<_> = list.missing.iter().map(|one| one.place.as_str()).collect();
        assert_eq!(missing, ["api", "apis", "site/docs"]);
        let refused: Vec<_> = list
            .refused
            .iter()
            .map(|one| (&*one.path, one.why))
            .collect();
        let twice = Why::Twice;
        let wrong = [
            ("API", twice),
            ("api/docs", twice),
            ("site", twice),
            ("../x", Why::Path),
        ];
        assert_eq!(refused, wrong);
        assert!(list.has("../x") && !list.has("docs"));
    }
}

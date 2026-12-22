//! The licences that have to travel with a package, in one file.
//!
//! hideGit's own, that of the fonts it carries, and those of every library that is
//! compiled into it. Most of them ask for exactly this: that their text goes along
//! with the program.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::Result;

const RULE: &str =
    "\n\n================================================================================\n\n";

/// How the files that hold a licence are named.
const NAMES: [&str; 6] = [
    "license",
    "licence",
    "copying",
    "copyright",
    "notice",
    "unlicense",
];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Library {
    name: String,
    version: String,
    licence: String,
    authors: String,
    home: String,
    folder: PathBuf,
}

/// Everything, for the systems a package is for, named as Rust names its targets.
pub fn all(root: &Path, targets: &[&str]) -> Result<String> {
    if targets.is_empty() {
        return Err("name at least one target, such as x86_64-unknown-linux-gnu".into());
    }
    let mut libraries = BTreeSet::new();
    for target in targets {
        libraries.extend(compiled_in(&metadata(root, target)?)?);
    }

    let mut said = format!(
        "hideGit is licensed under either of the two licences below, at your option.\n\n{}\n\n{}",
        fs::read_to_string(root.join("LICENSE-MIT"))?.trim_end(),
        fs::read_to_string(root.join("LICENSE-APACHE"))?.trim_end(),
    );
    if targets.iter().any(|target| !target.contains("apple")) {
        said += RULE;
        said += "The fonts inside hideGit are under a licence of their own.\n\n";
        said += fs::read_to_string(root.join("assets/fonts/LICENSE-DejaVu.txt"))?.trim_end();
    }
    said += RULE;
    said += &of_libraries(&libraries)?;
    Ok(said)
}

fn metadata(root: &Path, target: &str) -> Result<Value> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let answer = Command::new(cargo)
        .current_dir(root)
        .args(["metadata", "--format-version=1", "--locked"])
        .arg(format!("--filter-platform={target}"))
        .output()?;
    if !answer.status.success() {
        return Err(String::from_utf8_lossy(&answer.stderr).into_owned().into());
    }
    Ok(serde_json::from_slice(&answer.stdout)?)
}

/// What `hidegit` depends on, and what that depends on. Not what only builds or
/// tests it, and not the crates of this workspace, which have no source.
fn compiled_in(metadata: &Value) -> Result<BTreeSet<Library>> {
    let packages: BTreeMap<&str, &Value> = list(&metadata["packages"])
        .map(|package| (text(&package["id"]), package))
        .collect();
    let nodes: BTreeMap<&str, &Value> = list(&metadata["resolve"]["nodes"])
        .map(|node| (text(&node["id"]), node))
        .collect();

    let mut waiting: Vec<&str> = packages
        .iter()
        .filter(|(_, package)| package["name"] == "hidegit")
        .map(|(id, _)| *id)
        .collect();
    if waiting.is_empty() {
        return Err("cargo does not list hidegit".into());
    }
    let mut seen = BTreeSet::new();
    while let Some(id) = waiting.pop() {
        if !seen.insert(id) {
            continue;
        }
        waiting.extend(
            list(&nodes[id]["deps"])
                .filter(|dep| list(&dep["dep_kinds"]).any(|kind| kind["kind"].is_null()))
                .map(|dep| text(&dep["pkg"])),
        );
    }

    Ok(seen
        .into_iter()
        .map(|id| packages[id])
        .filter(|package| !package["source"].is_null())
        .map(|package| Library {
            name: text(&package["name"]).to_owned(),
            version: text(&package["version"]).to_owned(),
            licence: text(&package["license"]).to_owned(),
            authors: list(&package["authors"])
                .map(text)
                .collect::<Vec<_>>()
                .join(", "),
            home: text(&package["repository"]).to_owned(),
            folder: Path::new(text(&package["manifest_path"]))
                .parent()
                .unwrap_or(Path::new(""))
                .to_path_buf(),
        })
        .collect())
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// Each text once, under the names of the libraries that come with it.
fn of_libraries(libraries: &BTreeSet<Library>) -> Result<String> {
    // By its words, because the same licence is broken into lines in many ways.
    let mut texts: BTreeMap<String, (String, BTreeSet<String>)> = BTreeMap::new();
    let mut without = String::new();
    for library in libraries {
        let name = format!("{} {}", library.name, library.version);
        let found = texts_in(&library.folder)?;
        if found.is_empty() {
            if !["MIT", "Apache-2.0"]
                .iter()
                .any(|known| library.licence.contains(known))
            {
                return Err(format!(
                    "{name} is under `{}` and comes without its text",
                    library.licence
                )
                .into());
            }
            writeln!(without, "{name}, {}", library.licence)?;
            for line in [&library.authors, &library.home] {
                if !line.is_empty() {
                    writeln!(without, "    {line}")?;
                }
            }
        }
        for text in found {
            let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
            texts
                .entry(words)
                .or_insert_with(|| (text, BTreeSet::new()))
                .1
                .insert(name.clone());
        }
    }

    let mut said = String::from(
        "hideGit is made with the libraries below. Each text follows the names of the ones it\n\
         belongs to.\n\n\
         These come without a text of their own. They are under the MIT licence or the Apache\n\
         License 2.0 at the top of this file, with their authors in the place of hideGit's.\n\n\
         The Rust standard library, MIT OR Apache-2.0\n    https://github.com/rust-lang/rust\n",
    );
    said += without.trim_end();
    let mut texts: Vec<_> = texts.into_values().collect();
    texts.sort_by(|one, other| one.1.cmp(&other.1).then_with(|| one.0.cmp(&other.0)));
    for (text, names) in texts {
        said += RULE;
        for name in names {
            writeln!(said, "{name}")?;
        }
        write!(said, "\n{}", text.trim_matches(['\n', '\r']).trim_end())?;
    }
    said.push('\n');
    Ok(said.replace("\r\n", "\n"))
}

/// The licences in a library's folder, and in one named after them.
fn texts_in(folder: &Path) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        if !NAMES.iter().any(|known| name.starts_with(known)) || name.ends_with(".rs") {
            continue;
        }
        if path.is_dir() {
            for inside in fs::read_dir(&path)? {
                files.push(inside?.path());
            }
        } else {
            files.push(path);
        }
    }
    files.sort();
    let mut texts = Vec::new();
    for file in files.iter().filter(|file| file.is_file()) {
        let text = String::from_utf8_lossy(&fs::read(file)?).into_owned();
        if !text.trim().is_empty() {
            texts.push(text);
        }
    }
    Ok(texts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library(folder: &Path, name: &str, licence: &str, file: Option<&str>) -> Library {
        let folder = folder.join(name);
        fs::create_dir_all(&folder).unwrap();
        if let Some(text) = file {
            fs::write(folder.join("LICENSE-MIT"), text).unwrap();
        }
        Library {
            name: name.to_owned(),
            version: "1.0.0".to_owned(),
            licence: licence.to_owned(),
            authors: "Somebody".to_owned(),
            home: String::new(),
            folder,
        }
    }

    #[test]
    fn a_text_is_there_once_under_everything_it_belongs_to() {
        let folder = tempfile::tempdir().unwrap();
        let said = of_libraries(&BTreeSet::from([
            library(folder.path(), "one", "MIT", Some("Do as\nyou like.")),
            library(folder.path(), "two", "MIT", Some("Do as you\r\nlike.\r\n")),
            library(folder.path(), "three", "MIT", Some("Something else.")),
        ]))
        .unwrap();
        assert!(said.contains("one 1.0.0\ntwo 1.0.0\n\nDo as\nyou like."));
        assert_eq!(said.matches("Do as").count(), 1);
        assert!(said.contains("three 1.0.0\n\nSomething else."));
    }

    #[test]
    fn a_library_without_a_text_is_named_with_its_authors() {
        let folder = tempfile::tempdir().unwrap();
        let bare = library(folder.path(), "bare", "MIT OR Apache-2.0", None);
        let said = of_libraries(&BTreeSet::from([bare])).unwrap();
        assert!(said.contains("bare 1.0.0, MIT OR Apache-2.0\n    Somebody"));
    }

    #[test]
    fn a_licence_nobody_has_the_text_of_stops_the_package() {
        let folder = tempfile::tempdir().unwrap();
        let odd = library(folder.path(), "odd", "BSD-3-Clause", None);
        assert!(of_libraries(&BTreeSet::from([odd])).is_err());
    }

    #[test]
    fn only_what_is_compiled_in_counts() {
        let package = |name: &str, source: Option<&str>| {
            serde_json::json!({
                "id": name, "name": name, "version": "1.0.0", "license": "MIT",
                "authors": [], "manifest_path": "/x/Cargo.toml", "source": source,
            })
        };
        let dep = |name: &str, kind: Option<&str>| serde_json::json!({ "pkg": name, "dep_kinds": [{ "kind": kind }] });
        let metadata = serde_json::json!({
            "packages": [
                package("hidegit", None), package("used", Some("r")), package("under", Some("r")),
                package("builds", Some("r")), package("tests", Some("r")),
            ],
            "resolve": { "nodes": [
                { "id": "hidegit", "deps": [
                    dep("used", None), dep("builds", Some("build")), dep("tests", Some("dev")),
                ] },
                { "id": "used", "deps": [dep("under", None)] },
                { "id": "under", "deps": [] },
            ] },
        });
        let names: Vec<_> = compiled_in(&metadata)
            .unwrap()
            .into_iter()
            .map(|library| library.name)
            .collect();
        assert_eq!(names, ["under", "used"]);
    }
}

//! Adding to `.gitignore`.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::backend;
use crate::error::GitError;

pub(crate) const IGNORE: &str = ".gitignore";

/// One line for the `.gitignore` at the top of a repository, and the new file or folder
/// it was made for.
///
/// Names come from the repository, so each is written as what it is and never as a
/// pattern. There is none for a name that a line of that file cannot hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoreRule {
    line: String,
    path: PathBuf,
}

impl IgnoreRule {
    /// Only what is at `path`. A folder, with all that is in it, ends in a slash.
    pub fn only(path: &Path) -> Option<Self> {
        let name = with_slashes(path)?;
        Self::new(format!("/{}", literal(&name)), path)
    }

    /// Every file that ends like this one, such as `.log`. A name that only begins with
    /// a dot has no ending.
    pub fn ending(path: &Path) -> Option<Self> {
        let ending = path.extension()?.to_str()?;
        (!is_folder(path)).then_some(())?;
        Self::new(format!("*.{}", literal(ending)), path)
    }

    /// Every file or folder of this name, wherever it is.
    pub fn named(path: &Path) -> Option<Self> {
        let name = literal(path.file_name()?.to_str()?);
        // At the start of a line these two are something else.
        let quote = if name.starts_with(['#', '!']) {
            "\\"
        } else {
            ""
        };
        Self::new(format!("{quote}{name}"), path)
    }

    fn new(line: String, path: &Path) -> Option<Self> {
        let path = path.to_path_buf();
        (!line.contains(['\n', '\r', '\0'])).then_some(Self { line, path })
    }

    /// The line itself.
    pub fn line(&self) -> &str {
        &self.line
    }
}

fn is_folder(path: &Path) -> bool {
    path.to_string_lossy().ends_with(std::path::is_separator)
}

fn with_slashes(path: &Path) -> Option<String> {
    let name = path.to_str()?;
    Some(match cfg!(windows) {
        true => name.replace('\\', "/"),
        false => name.to_owned(),
    })
}

/// `name` with a backslash before all that would not stand for itself.
pub(crate) fn literal(name: &str) -> String {
    let mut line = String::with_capacity(name.len());
    for letter in name.chars() {
        if matches!(letter, '\\' | '*' | '?' | '[') {
            line.push('\\');
        }
        line.push(letter);
    }
    // Git leaves out the spaces at the end of a line.
    let kept = line.trim_end_matches(' ').len();
    let spaces = line.len() - kept;
    line.truncate(kept);
    line + &"\\ ".repeat(spaces)
}

/// Adds `rule` to the repository at `root`, unless what it is for is ignored already.
pub(crate) fn add(root: &Path, rule: &IgnoreRule) -> Result<(), GitError> {
    // Without the slash at its end.
    let path: PathBuf = rule.path.components().collect();
    if backend::is_ignored(root, &path, is_folder(&rule.path))? {
        return Ok(());
    }
    add_line(root, &rule.line)
}

/// Adds a line at the end of `.gitignore`. The last rule that fits a path wins.
pub(crate) fn add_line(root: &Path, rule: &str) -> Result<(), GitError> {
    let path = root.join(IGNORE);
    let before = match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
        // Git does not follow a link there either.
        Ok(about) if !about.is_file() => return Err(GitError::InTheWay(path)),
        Ok(_) => fs::read(&path)?,
    };
    let end = match before.windows(2).any(|two| two == b"\r\n") {
        true => "\r\n",
        false => "\n",
    };
    let mut line = String::new();
    if !before.is_empty() && !before.ends_with(b"\n") {
        line.push_str(end);
    }
    line.push_str(rule);
    line.push_str(end);
    let mut file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)?;
    file.write_all(line.as_bytes())?;
    Ok(())
}

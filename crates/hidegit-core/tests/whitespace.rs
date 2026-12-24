//! Diffs that leave out changes of whitespace, against what `git diff` says with
//! `--ignore-all-space`, and against the files themselves.

use std::fmt::Write as _;
use std::path::Path;

use hidegit_core::backend::{GitBackend, HybridBackend};
use hidegit_core::error::GitError;
use hidegit_core::fixture::{Repo, fixture};
use hidegit_core::model::{
    ChangeStatus, Diff, DiffLine, DiffTarget, FileDiff, FileDiffContent, Hunk, LineKind, ObjectId,
    Whitespace,
};
use hidegit_core::ops::Patch;
use hidegit_core::patch::{self, Selection};
use hidegit_core::process::GitCommand;

// ---- made up files ----

/// Numbers that are the same in every run.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % sides
    }

    fn one_in(&mut self, sides: usize) -> bool {
        self.roll(sides) == 0
    }

    fn pick<'a>(&mut self, from: &[&'a [u8]]) -> &'a [u8] {
        from[self.roll(from.len())]
    }
}

/// What a line can hold, with some that come often, some that are not UTF-8, and spaces
/// that are none to Git: the one that does not break, a form feed, a vertical tab.
const WORDS: &[&[u8]] = &[
    b"}",
    b"}",
    b"",
    b"end",
    b"let a = b;",
    b"let c  =  d;",
    b"if a b { c }",
    b"return  x",
    "título = é".as_bytes(),
    "日本 語".as_bytes(),
    b"caf\xe9 au lait",
    b"\xff\xfe x",
    "a\u{a0}b".as_bytes(),
    b"a\x0cb",
    b"a\x0bb",
];
const INDENTS: &[&[u8]] = &[b"", b"", b"  ", b"    ", b"\t", b"\t\t", b" \t "];

/// Lines with their indentation and their end, `\n` or `\r\n`.
fn file(dice: &mut Dice) -> Vec<Vec<u8>> {
    let end = dice.pick(&[b"\n", b"\n", b"\r\n"]);
    let count = [0, 1, 2, 5, 12, 40][dice.roll(6)];
    let mut lines: Vec<_> = (0..count)
        .map(|nth| {
            let own = format!("line {nth}").into_bytes();
            let words = match dice.one_in(2) {
                true => &own,
                false => dice.pick(WORDS),
            };
            [dice.pick(INDENTS), words, end].concat()
        })
        .collect();
    ending(&mut lines, dice);
    lines
}

/// Takes the newline away from the last line, now and then.
fn ending(lines: &mut Vec<Vec<u8>>, dice: &mut Dice) {
    let last = lines.last_mut();
    if let Some(last) = last.filter(|_| dice.one_in(4)) {
        while last.ends_with(b"\n") || last.ends_with(b"\r") {
            last.pop();
        }
        if last.is_empty() {
            lines.pop();
        }
    }
}

/// The same line in other whitespace.
fn respaced(line: &[u8], dice: &mut Dice) -> Vec<u8> {
    let bare = line.strip_suffix(b"\n").unwrap_or(line);
    let bare = bare.strip_suffix(b"\r").unwrap_or(bare);
    let words = bare.trim_ascii_start();
    let changed = match dice.roll(6) {
        0 => [dice.pick(INDENTS), words].concat(),
        1 => bare.replace(b"\t", b"    "),
        2 => [bare, dice.pick(&[b" ", b"\t", b"  "])].concat(),
        3 => bare.replace(b" ", b""),
        4 => [bare, b"\r"].concat(),
        _ => words.to_vec(),
    };
    [&changed[..], b"\n"].concat()
}

trait Replace {
    fn replace(&self, from: &[u8; 1], to: &[u8]) -> Vec<u8>;
}

impl Replace for [u8] {
    fn replace(&self, from: &[u8; 1], to: &[u8]) -> Vec<u8> {
        let each = self.iter().map(|byte| match *byte == from[0] {
            true => to.to_vec(),
            false => vec![*byte],
        });
        each.flatten().collect()
    }
}

/// `old` as somebody left it who changed whitespace, `words` or both.
fn edited(old: &[Vec<u8>], spaces: bool, words: bool, dice: &mut Dice) -> Vec<Vec<u8>> {
    let mut new = Vec::new();
    let often = [1, 3, 10][dice.roll(3)];
    for line in old {
        if words && dice.one_in(8) {
            match dice.roll(4) {
                0 => continue,
                1 => new.push([&b"new "[..], line].concat()),
                2 => {
                    new.push(b"added\n".to_vec());
                    new.push(line.clone());
                }
                _ => {
                    new.push(b"\n".to_vec());
                    new.push(line.clone());
                }
            }
        } else if spaces && dice.one_in(often) {
            new.push(respaced(line, dice));
        } else {
            new.push(line.clone());
        }
    }
    // Only the last line can be without a newline.
    let count = new.len();
    for line in new.iter_mut().take(count.saturating_sub(1)) {
        if !line.ends_with(b"\n") {
            line.push(b'\n');
        }
    }
    if spaces {
        ending(&mut new, dice);
    }
    new
}

/// The two versions of a file.
type Versions = (Vec<u8>, Vec<u8>);

/// A repository with `count` files that were changed in its last commit, or that are
/// changed and not committed.
fn made_up(count: usize, seed: u64, committed: bool) -> (Repo, Vec<Versions>) {
    let repo = fixture().build();
    let dice = &mut Dice(seed);
    let files: Vec<_> = (0..count)
        .map(|nth| {
            let old = file(dice);
            let new = edited(&old, nth % 4 != 3, nth % 4 != 0, dice);
            (old.concat(), new.concat())
        })
        .collect();
    let write = |which: fn(&Versions) -> &Vec<u8>| {
        for (nth, file) in files.iter().enumerate() {
            std::fs::write(repo.path().join(format!("{nth:05}")), which(file)).unwrap();
        }
    };
    write(|file| &file.0);
    repo.git(["add", "--all"]);
    repo.git(["commit", "--quiet", "-m", "old"]);
    write(|file| &file.1);
    if committed {
        repo.git(["commit", "--quiet", "--all", "--allow-empty", "-m", "new"]);
    }
    (repo, files)
}

// ---- what Git says ----

/// The hunks that `git diff` prints, by file, as this renders them too.
fn from_git(path: &Path, args: &[&str]) -> Vec<(String, String)> {
    let said = GitCommand::new("diff")
        .args(["--no-color", "--no-ext-diff", "--histogram", "-U3"])
        .args(args.iter().copied())
        .cwd(path)
        .run()
        .expect("git diff works");
    let mut files: Vec<(String, String)> = Vec::new();
    for line in said.stdout.split_inclusive(|byte| *byte == b'\n') {
        let line = String::from_utf8_lossy(line);
        if let Some(names) = line.strip_prefix("diff --git a/") {
            let name = names.split(" b/").next().unwrap();
            files.push((name.to_owned(), String::new()));
            continue;
        }
        let Some((_, hunks)) = files.last_mut() else {
            continue;
        };
        if let Some(heading) = line.strip_prefix("@@") {
            // What follows is the function that Git takes it to be in.
            let (range, _) = heading.split_once("@@").unwrap();
            writeln!(hunks, "@@{range}@@").unwrap();
        } else if !hunks.is_empty() {
            hunks.push_str(&line);
        }
    }
    files
}

/// Hunks as `git diff` prints them.
fn printed(hunks: &[Hunk]) -> String {
    let range = |start: u32, count: u32| match count {
        0 => format!("{},0", start - 1),
        1 => start.to_string(),
        _ => format!("{start},{count}"),
    };
    let mut out = String::new();
    for hunk in hunks {
        let old = range(hunk.old_start, hunk.old_lines);
        let new = range(hunk.new_start, hunk.new_lines);
        writeln!(out, "@@ -{old} +{new} @@").unwrap();
        for line in &hunk.lines {
            let mark = match line.kind {
                LineKind::Context => ' ',
                LineKind::Added => '+',
                LineKind::Removed => '-',
            };
            writeln!(out, "{mark}{}", line.text).unwrap();
            if line.no_newline {
                out.push_str("\\ No newline at end of file\n");
            }
        }
    }
    out
}

fn head(backend: &HybridBackend) -> ObjectId {
    backend.head().unwrap().target().unwrap()
}

// ---- what has to hold ----

/// The lines of a text, each with its newline.
fn lines(text: &[u8]) -> Vec<&[u8]> {
    text.split_inclusive(|byte| *byte == b'\n').collect()
}

fn bare(line: &[u8]) -> Vec<u8> {
    let is_kept = |byte: &u8| !b" \t\r\n".contains(byte);
    line.iter().copied().filter(is_kept).collect()
}

/// The line of a file that a line of a diff says it is.
fn real(line: &DiffLine) -> Vec<u8> {
    let end: &[u8] = if line.no_newline { b"" } else { b"\n" };
    [line.raw(), end].concat()
}

/// Goes through both files with a diff, as somebody who reads it in two columns: each has
/// the lines of its own file under their numbers, and what is not in any hunk is the same
/// but for whitespace. Gives whether whitespace differs in what is not said to change.
fn read_through(content: &FileDiffContent, old: &[u8], new: &[u8]) -> bool {
    let (old, new) = (lines(old), lines(new));
    let (mut was, mut is) = (0, 0);
    let mut hides = false;
    let mut both = |was: &mut usize, is: &mut usize| {
        assert_eq!(bare(old[*was]), bare(new[*is]), "taken for the same line");
        hides |= old[*was] != new[*is];
        *was += 1;
        *is += 1;
    };
    for hunk in content.hunks() {
        while was + 1 < hunk.old_start as usize {
            both(&mut was, &mut is);
        }
        assert_eq!(
            (hunk.old_start, hunk.new_start),
            (was as u32 + 1, is as u32 + 1)
        );
        for line in &hunk.lines {
            let on_the_left = content.old_line(line);
            assert_eq!(on_the_left.old_lineno, line.old_lineno);
            if line.kind != LineKind::Added {
                assert_eq!(line.old_lineno, Some(was as u32 + 1));
                assert_eq!(real(on_the_left), old[was]);
            }
            if line.kind != LineKind::Removed {
                assert_eq!(line.new_lineno, Some(is as u32 + 1));
                assert_eq!(real(line), new[is]);
            }
            match line.kind {
                LineKind::Context => both(&mut was, &mut is),
                LineKind::Removed => was += 1,
                LineKind::Added => is += 1,
            }
        }
        let read = (
            was as u32 + 1 - hunk.old_start,
            is as u32 + 1 - hunk.new_start,
        );
        assert_eq!(read, (hunk.old_lines, hunk.new_lines));
    }
    while was < old.len() {
        both(&mut was, &mut is);
    }
    assert_eq!(is, new.len());
    hides
}

fn text_of<'a>(files: &'a [Versions], file: &FileDiff) -> &'a Versions {
    &files[file.path.to_str().unwrap().parse::<usize>().unwrap()]
}

fn one<'a>(diff: &'a Diff, path: &str) -> &'a FileDiff {
    let found = diff.files.iter().find(|file| file.path == Path::new(path));
    found.unwrap_or_else(|| panic!("{path} is not in the diff"))
}

/// Of what kind the content of `new` is, after `old`, with whitespace left out.
fn read(old: &str, new: &str) -> FileDiffContent {
    let repo = fixture().edit("f", old, "old").write("f", new).build();
    let backend = repo.backend();
    let diff = backend.diff_with(&DiffTarget::Unstaged, Whitespace::Ignored);
    one(&diff.unwrap(), "f").content.clone()
}

#[test]
fn it_says_what_git_says() {
    let (mut hunks, mut others) = (0, 0);
    for (seed, whitespace, option) in [
        (1, Whitespace::Shown, None),
        (2, Whitespace::Ignored, Some("--ignore-all-space")),
        (3, Whitespace::Ignored, Some("--ignore-all-space")),
    ] {
        let (repo, _) = made_up(1000, seed * 7919, true);
        let backend = repo.backend();
        let target = DiffTarget::Commit(head(&backend));
        let diff = backend.diff_with(&target, whitespace).unwrap();
        let args: Vec<_> = option.into_iter().chain(["HEAD~1", "HEAD"]).collect();
        let git = from_git(repo.path(), &args);
        assert!(git.len() > 200, "enough of them have something to show");

        for file in &diff.files {
            let name = file.path.to_str().unwrap();
            let theirs = git.iter().find(|(path, _)| path == name);
            let shown = printed(file.content.hunks());
            // Git leaves a file out of which only whitespace changed.
            let is_there = file.content != FileDiffContent::WhitespaceOnly;
            assert_eq!(is_there, theirs.is_some(), "{name}\n{shown}");
            let Some((_, theirs)) = theirs else { continue };
            hunks += 1;
            // Where a change can be said in two ways the two may choose differently, with
            // the option and without. That ours is right is for the next test.
            others += usize::from(shown != *theirs);
        }
    }
    assert!(
        others * 100 <= hunks,
        "{others} of {hunks} are not as in Git"
    );
}

#[test]
fn every_line_is_the_one_of_its_file_and_nothing_is_hidden_unsaid() {
    let (repo, files) = made_up(1500, 104_729, true);
    let backend = repo.backend();
    let target = DiffTarget::Commit(head(&backend));
    let whole = backend.diff(&target).unwrap();
    let ignored = backend.diff_with(&target, Whitespace::Ignored).unwrap();
    assert_eq!(
        whole,
        backend.diff_with(&target, Whitespace::Shown).unwrap()
    );

    let (mut same, mut abridged, mut only) = (0, 0, 0);
    let names = |diff: &Diff| -> Vec<_> { diff.files.iter().map(|f| f.path.clone()).collect() };
    assert_eq!(
        names(&whole),
        names(&ignored),
        "a place in one is one in the other"
    );
    for (whole, file) in whole.files.iter().zip(&ignored.files) {
        let (old, new) = text_of(&files, file);
        assert!(!read_through(&whole.content, old, new));
        let hides = read_through(&file.content, old, new);
        assert_eq!(hides, file.content.is_abridged(), "{:?}", file.path);
        match &file.content {
            FileDiffContent::Text { .. } => {
                assert_eq!(file, whole, "what hides nothing is the whole diff");
                same += 1;
            }
            FileDiffContent::Abridged { hunks, .. } => {
                assert!(!hunks.is_empty());
                abridged += 1;
            }
            FileDiffContent::WhitespaceOnly => only += 1,
            other => panic!("{other:?}"),
        }
    }
    assert!(
        same > 50 && abridged > 50 && only > 50,
        "{same} {abridged} {only}"
    );
}

#[test]
fn whitespace_is_what_it_is_to_git() {
    let only = FileDiffContent::WhitespaceOnly;
    for (old, new, what) in [
        ("a\nb\n", "\ta\n    b\n", "indentation"),
        ("a\nb\n", "a \nb\t\n", "the end of a line"),
        ("a\nb\n", "a\r\nb\r\n", "the end of a line in Windows"),
        ("a b\n", "ab\n", "words that were joined"),
        ("a\nb\n", "a\nb", "the newline at the end"),
        ("a\n\nb\n", "a\n  \nb\n", "what is in a blank line"),
        (" \n", "\t\n", "a file of nothing else"),
    ] {
        assert_eq!(read(old, new), only, "{what}");
    }
    for (old, new, what) in [
        ("a\nb\n", "a\n\nb\n", "a new blank line"),
        (" \n", "", "a line of spaces that is gone"),
        ("a b\n", "a\u{a0}b\n", "the space that does not break"),
        ("a b\n", "a\x0cb\n", "a form feed"),
        ("a b\n", "a\nb\n", "a line that was split"),
    ] {
        let content = read(old, new);
        assert!(matches!(content, FileDiffContent::Text { .. }), "{what}");
        assert!(!content.hunks().is_empty(), "{what}");
    }
}

#[test]
fn a_context_line_has_both_texts() {
    let content = read("if x {\none\ntwo\n}\n", "if x {\n    one\n    2\n}\n");
    let FileDiffContent::Abridged { hunks, before } = &content else {
        panic!("{content:?}");
    };
    assert_eq!(
        printed(hunks),
        "@@ -1,4 +1,4 @@\n if x {\n     one\n-two\n+    2\n }\n"
    );
    assert_eq!(before.len(), 1);
    let one = &hunks[0].lines[1];
    assert_eq!(content.old_line(one).text, "one");
    let same = &hunks[0].lines[0];
    assert_eq!(content.old_line(same), same);
}

#[test]
fn a_file_of_which_only_whitespace_changed_is_told_from_the_others() {
    let repo = fixture()
        .edit("spaces", "a\nb\n", "one")
        .edit("moved", "a\nb\nc\nd\ne\nf\n", "two")
        .edit("run", "a\nb\n", "three")
        .edit("same", "a\n", "four")
        .build();
    repo.git(["mv", "moved", "there"]);
    std::fs::write(repo.path().join("there"), "a\n  b\nc\nd\ne\nf\n").unwrap();
    std::fs::write(repo.path().join("spaces"), "  a\nb\n").unwrap();
    std::fs::write(repo.path().join("run"), "a \nb\n").unwrap();
    repo.git(["add", "--all"]);
    repo.git(["update-index", "--chmod=+x", "run", "same"]);

    let backend = repo.backend();
    let diff = backend.diff_with(&DiffTarget::Staged, Whitespace::Ignored);
    let diff = diff.unwrap();
    assert_eq!(diff.stats.files_changed, 4);
    assert_eq!((diff.stats.insertions, diff.stats.deletions), (0, 0));

    let only = FileDiffContent::WhitespaceOnly;
    assert_eq!(one(&diff, "spaces").content, only);
    let there = one(&diff, "there");
    assert_eq!(there.content, only);
    assert!(matches!(there.status, ChangeStatus::Renamed { .. }));
    let run = one(&diff, "run");
    assert_eq!(run.content, only);
    assert_eq!(
        (run.modes.old, run.modes.new),
        (Some(0o100_644), Some(0o100_755))
    );
    // Of this one it is the mode, and nothing in it.
    let same = &one(&diff, "same").content;
    assert_eq!(*same, FileDiffContent::Text { hunks: Vec::new() });
}

#[test]
fn what_has_no_lines_to_compare_is_read_as_ever() {
    let pointer = |size: u32| {
        let oid = "a".repeat(64);
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n")
    };
    let repo = fixture()
        .with_submodule("lib")
        .binary("picture", "one")
        .edit("large", "a\n", "two")
        .edit("stored", &pointer(1), "three")
        .edit("gone", " a\n\n", "four")
        .edit("link", "to\n", "five")
        .build();
    let write = |path: &str, data: &[u8]| std::fs::write(repo.path().join(path), data).unwrap();
    write("picture", b"\0 other");
    write("large", &b" a\n".repeat(2_000_000));
    write("stored", pointer(2).as_bytes());
    write("new", b" \n\ta\n");
    std::fs::remove_file(repo.path().join("gone")).unwrap();
    #[cfg(unix)]
    {
        std::fs::remove_file(repo.path().join("link")).unwrap();
        std::os::unix::fs::symlink("to", repo.path().join("link")).unwrap();
    }
    repo.git(["add", "--all"]);
    let lib = repo.path().join("lib");
    Repo::git_in(&lib, ["config", "user.name", "T"]);
    Repo::git_in(&lib, ["config", "user.email", "t@example.invalid"]);
    Repo::git_in(&lib, ["commit", "--allow-empty", "--quiet", "-m", "moved"]);

    let backend = repo.backend();
    let whole = |target| backend.diff(&target).unwrap();
    let ignored = |target| backend.diff_with(&target, Whitespace::Ignored).unwrap();
    let staged = &ignored(DiffTarget::Staged);
    let unstaged = &ignored(DiffTarget::Unstaged);
    assert_eq!(whole(DiffTarget::Staged), *staged);
    assert_eq!(whole(DiffTarget::Unstaged), *unstaged);

    assert_eq!(one(staged, "picture").content, FileDiffContent::Binary);
    assert_eq!(one(unstaged, "lib").content, FileDiffContent::Binary);
    let large = &one(staged, "large").content;
    assert!(matches!(large, FileDiffContent::TooLarge { .. }));
    assert!(matches!(
        one(staged, "stored").content,
        FileDiffContent::Lfs { .. }
    ));
    assert_eq!(one(staged, "new").content.hunks()[0].lines.len(), 2);
    assert_eq!(one(staged, "gone").content.hunks()[0].lines.len(), 2);
    // A path is no version of the line that was there, with a newline or without.
    #[cfg(unix)]
    assert_eq!(one(staged, "link").content.hunks()[0].lines.len(), 2);
}

#[test]
fn a_conflict_is_there_as_before() {
    let repo = fixture()
        .edit("f", "a\n", "base")
        .branch("other")
        .edit("f", "b\n", "theirs")
        .checkout("main")
        .edit("f", " a\n", "ours")
        .conflict("other")
        .build();
    let backend = repo.backend();
    let whole = backend.diff(&DiffTarget::Unstaged).unwrap();
    let ignored = backend.diff_with(&DiffTarget::Unstaged, Whitespace::Ignored);
    assert_eq!(backend.status().unwrap().conflicted.len(), 1);
    assert_eq!(whole, ignored.unwrap());
}

// ---- no patch out of it ----

#[test]
fn no_patch_is_made_of_a_diff_that_hides_something() {
    let (repo, _) = made_up(400, 15_485_863, false);
    let backend = repo.backend();
    let refused = |target: &DiffTarget| {
        let whole = backend.diff(target).unwrap();
        let ignored = backend.diff_with(target, Whitespace::Ignored).unwrap();
        let mut refused = 0;
        for (whole, file) in whole.files.iter().zip(&ignored.files) {
            for of in [
                Selection::everything(),
                Selection::hunk(0),
                Selection::lines(0, [0]),
            ] {
                for make in [patch::serialize, patch::serialize_reverse] {
                    let made = make(file, &of);
                    if !file.content.is_abridged() {
                        // It is the patch that is made with the option off.
                        assert_eq!(made.unwrap(), make(whole, &of).unwrap());
                        continue;
                    }
                    let is_refused = matches!(&made, Err(GitError::AbridgedDiff(path))
                        if *path == file.path);
                    assert!(is_refused, "{made:?}");
                    refused += 1;
                }
            }
            if file.content.is_abridged() {
                assert!(!file.is_divisible());
            }
        }
        refused
    };
    assert!(refused(&DiffTarget::Unstaged) > 500);
    repo.git(["add", "--all"]);
    assert!(refused(&DiffTarget::Staged) > 500);
}

/// The ones that can be made are of files where nothing is hidden, and are right.
#[test]
fn a_patch_from_a_file_that_hides_nothing_applies() {
    let (repo, files) = made_up(200, 32_452_843, false);
    let backend = repo.backend();
    let ignored = backend.diff_with(&DiffTarget::Unstaged, Whitespace::Ignored);
    let ignored = ignored.unwrap();
    let mut staged = 0;
    for file in ignored.files.iter().filter(|file| file.is_divisible()) {
        let text = patch::serialize(file, &Selection::everything());
        let Some(text) = text.unwrap() else { continue };
        let patch = Patch {
            file: file.path.clone(),
            text,
            reverse: false,
        };
        backend.stage_patch(&patch).unwrap();
        let name = format!(":{}", file.path.display());
        let shown = GitCommand::new("show").arg(&name).cwd(repo.path()).run();
        assert_eq!(shown.unwrap().stdout, text_of(&files, file).1);
        staged += 1;
    }
    assert!(staged > 20, "{staged}");
}

#[test]
fn whole_files_are_staged_and_discarded_with_all_their_whitespace() {
    let repo = fixture()
        .edit("a", "one\ntwo\n", "a")
        .edit("b", "one\ntwo\n", "b")
        .write("a", "  one\n2\n")
        .write("b", "  one\ntwo\n")
        .build();
    let backend = repo.backend();
    let both = [Path::new("a"), Path::new("b")];
    let kinds = |target: &DiffTarget| {
        let diff = backend.diff_with(target, Whitespace::Ignored).unwrap();
        let abridged = diff.files.iter().filter(|file| file.content.is_abridged());
        abridged.count()
    };
    assert_eq!(kinds(&DiffTarget::Unstaged), 2);

    backend.stage(&both).unwrap();
    assert_eq!(repo.git(["show", ":a"]).trim_end(), "  one\n2");
    assert_eq!(repo.git(["show", ":b"]).trim_end(), "  one\ntwo");
    assert_eq!(
        (kinds(&DiffTarget::Unstaged), kinds(&DiffTarget::Staged)),
        (0, 2)
    );

    backend.unstage(&both).unwrap();
    assert_eq!(
        (kinds(&DiffTarget::Unstaged), kinds(&DiffTarget::Staged)),
        (2, 0)
    );

    backend.discard(&both).unwrap();
    let on_disk = |path| std::fs::read_to_string(repo.path().join(path)).unwrap();
    assert_eq!(
        (on_disk("a"), on_disk("b")),
        ("one\ntwo\n".into(), "one\ntwo\n".into())
    );
}

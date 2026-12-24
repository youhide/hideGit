//! What reading a diff takes, as it is and with changes of whitespace left out.
//!
//! ```sh
//! cargo bench -p hidegit-core --bench diff
//! ```

use std::fmt::Write as _;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use hidegit_core::backend::GitBackend;
use hidegit_core::fixture::{Repo, fixture};
use hidegit_core::model::{DiffTarget, Whitespace};

/// Lines like those of a program. In the `new` ones every tenth is another one, and
/// every other is indented by so much more.
fn source(lines: usize, new: bool, more: usize) -> String {
    let mut text = String::new();
    for line in 0..lines {
        let indent = " ".repeat(4 * (line % 5) + if new && line % 2 == 0 { more } else { 0 });
        let name = if new && line % 10 == 0 {
            "other"
        } else {
            "value"
        };
        match line % 7 {
            0 => writeln!(text, "{indent}}}"),
            1 => writeln!(text),
            _ => writeln!(text, "{indent}let {name}_{line} = call({line}, \"text\");"),
        }
        .expect("a string can be written to");
    }
    text
}

/// A commit that changes `files` files of `lines` lines each.
fn commit(files: usize, lines: usize, more: usize) -> Repo {
    let repo = fixture().build();
    for (new, message) in [(false, "old"), (true, "new")] {
        for file in 0..files {
            let path = repo.path().join(format!("{file}.rs"));
            std::fs::write(path, source(lines, new, more)).expect("the fixture is writable");
        }
        repo.git(["add", "--all"]);
        repo.git(["commit", "--quiet", "-m", message]);
    }
    repo
}

fn diffs(c: &mut Criterion) {
    let mut group = c.benchmark_group("diff");
    group.sample_size(10);
    // With no whitespace to leave out, the lines are compared twice. The large
    // file is 4 MB, and one of over 5 is not compared at all.
    for (name, files, lines, more) in [
        ("commit_of_1000_files", 1_000, 300, 4),
        ("commit_of_1000_files_not_indented", 1_000, 300, 0),
        ("file_of_110k_lines", 1, 110_000, 4),
        ("file_of_110k_lines_not_indented", 1, 110_000, 0),
    ] {
        let repo = commit(files, lines, more);
        let backend = repo.backend();
        let head = backend.head().expect("there is a commit").target();
        let target = DiffTarget::Commit(head.expect("there is a commit"));
        for (with, whitespace) in [
            ("shown", Whitespace::Shown),
            ("ignored", Whitespace::Ignored),
        ] {
            group.bench_function(format!("{name}/whitespace_{with}"), |b| {
                b.iter(|| black_box(backend.diff_with(&target, whitespace).expect("a diff")));
            });
        }
    }
    group.finish();
}

criterion_group!(benches, diffs);
criterion_main!(benches);

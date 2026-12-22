//! What Git writes over without a word, foretold and then done: each case asks
//! hideGit, runs Git, and looks for the bytes that were there.

use std::path::{Path, PathBuf};
use std::process::Command;

use hidegit_core::backend::{GitBackend, HybridBackend};
use hidegit_core::model::ObjectId;
use hidegit_core::ops::{
    CancelToken, CheckoutTarget, Incoming, NoProgress, PullOpts, PullOutcome, SequenceControl,
    StartPoint,
};

struct Repo(tempfile::TempDir);

impl Repo {
    /// `side` adds `u`, `i.log`, `logs/x` and `d/x` to `main`, where `*.log` and
    /// `logs/` are ignored, and has changed `f` before that.
    fn new() -> Self {
        let repo = Self(tempfile::tempdir().unwrap());
        repo.sh("git init -q -b main . && git config user.name T
             git config user.email t@example.invalid && git config core.autocrlf false
             echo 0 > f && printf '*.log\nlogs/\n' > .gitignore && git add . && git commit -qm 0
             git switch -q -c side && echo side > f && git commit -qam change
             mkdir d logs && for n in u i.log logs/x d/x; do echo theirs > $n; done
             git add -f . && git commit -qm add && git switch -q main");
        repo
    }

    /// Runs a script that may fail, and gives what it printed.
    fn sh(&self, script: &str) -> String {
        let out = Command::new("sh")
            .args(["-c", script])
            .current_dir(self.0.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_EDITOR", "true")
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
    }

    fn backend(&self) -> HybridBackend {
        HybridBackend::open(self.0.path()).unwrap()
    }

    fn id(&self, revision: &str) -> ObjectId {
        ObjectId::from_hex(&self.sh(&format!("git rev-parse {revision}"))).unwrap()
    }

    /// How many files still hold what the user wrote.
    fn mine(&self) -> usize {
        let found = self.sh("grep -rl MINE . --exclude-dir=.git");
        found.lines().count()
    }
}

/// What the user has where Git is about to write, and the path that would be named.
const THERE: [(&str, &str); 9] = [
    ("echo MINE > u", "u"),
    ("echo MINE > i.log", "i.log"),
    ("mkdir -p logs && echo MINE > logs/x", "logs/x"),
    ("mkdir -p i.log && echo MINE > i.log/deep", "i.log"),
    ("mkdir -p u && echo MINE > u/deep", "u"),
    ("mkdir -p u && echo MINE > u/a.log", "u"),
    ("mkdir -p u && echo MINE > u/a.log && echo MINE > u/b", "u"),
    ("echo MINE > d", "d"),
    ("echo MINE > unrelated.log", "unrelated.log"),
];

/// Sets up with `before`, puts down each of [`THERE`], and compares.
fn compare(name: &str, before: &str, by: impl Fn(&Repo) -> Incoming, git: &str) {
    for (there, path) in THERE {
        let repo = Repo::new();
        repo.sh(before);
        repo.sh(there);
        let had = repo.mine();
        assert!(had > 0, "{name}: {there}");
        let foretold = repo.backend().overwrites(&by(&repo)).unwrap();
        repo.sh(git);
        let kept = repo.mine() == had;
        let expected: &[&Path] = if kept { &[] } else { &[Path::new(path)] };
        assert_eq!(foretold, expected, "{name}, after `{there}`");
    }
}

#[test]
fn a_hard_reset() {
    let by = |repo: &Repo| Incoming::HardReset(repo.id("side"));
    compare("onto another", "", by, "git reset --hard side");
    // The way back, to a commit that has files which have since been let go of.
    let gone = "git merge -q side; git rm -q -r --cached u i.log logs d
                rm -rf u i.log logs d; git commit -qm gone";
    let by = |repo: &Repo| Incoming::HardReset(repo.id("HEAD~1"));
    compare("back", gone, by, "git reset --hard HEAD~1");
}

#[test]
fn a_switch() {
    let by = |_: &Repo| Incoming::Checkout(CheckoutTarget::Branch("side".to_owned()));
    compare("to a branch", "", by, "git switch side");
    let by = |repo: &Repo| Incoming::Checkout(CheckoutTarget::Commit(repo.id("side")));
    compare("to a commit", "", by, "git switch --detach side");
    let by = |_: &Repo| {
        Incoming::Checkout(CheckoutTarget::NewBranch {
            name: "new".to_owned(),
            from: StartPoint::Ref("side".to_owned()),
        })
    };
    compare("to a new branch", "", by, "git switch -c new side");
}

#[test]
fn a_merge() {
    let by = |_: &Repo| Incoming::Merge("side".to_owned());
    compare("fast-forward", "", by, "git merge side");
    let own = "echo m > m; git add m; git commit -qm m";
    compare("with a commit of its own", own, by, "git merge side");
}

#[test]
fn a_rebase() {
    let onto = |onto: &str, ordinary| {
        let onto = onto.to_owned();
        move |_: &Repo| Incoming::Rebase {
            onto: onto.clone(),
            ordinary,
        }
    };
    let own = "echo m > m; git add m; git commit -qm m";
    compare("onto them", own, onto("side", true), "git rebase side");
    compare(
        "onto them, nothing of its own",
        "",
        onto("side", true),
        "git rebase side",
    );
    compare(
        "with nothing to do",
        own,
        onto("HEAD~1", true),
        "git rebase HEAD~1",
    );
    // Onto its own past, there is something to do when there is a merge to flatten.
    let merged = "echo m > m; git add m; git commit -qm m; git merge -q side
                  git rm -q -r --cached u i.log logs d; rm -rf u i.log logs d; git commit -qm gone";
    compare(
        "over a merge",
        merged,
        onto("HEAD~2", true),
        "git rebase HEAD~2",
    );
    // The files come and go in the middle, and are in neither end.
    let passing = "git merge -q side; git rm -q -r --cached u i.log logs d
                   rm -rf u i.log logs d; git commit -qm gone
                   git switch -q -c base main~3; echo b > b; git add b; git commit -qm b
                   git switch -q main";
    compare(
        "over a commit in between",
        passing,
        onto("base", true),
        "git rebase base",
    );
}

#[test]
fn a_cherry_pick_and_a_revert() {
    let by = |repo: &Repo| Incoming::CherryPick(vec![repo.id("side")]);
    compare("pick", "", by, "git cherry-pick side");
    let gone = "git merge -q side; git rm -q -r --cached u i.log logs d
                rm -rf u i.log logs d; git commit -qm gone";
    let by = |repo: &Repo| Incoming::Revert(vec![repo.id("HEAD")]);
    compare("revert", gone, by, "git revert --no-edit HEAD");
}

#[test]
fn a_stash() {
    let stashed = "git merge -q side; for n in u i.log logs/x d/x; do echo 2 >> $n; done
                   git stash push -q; git rm -q -r --cached u i.log logs d
                   rm -rf u i.log logs d; git commit -qm gone";
    let by = |repo: &Repo| Incoming::Stash(repo.id("stash"));
    compare("of tracked files", stashed, by, "git stash pop");
    let new = "echo 1 > u; echo 1 > i.log; mkdir logs d; echo 1 > logs/x; echo 1 > d/x
               git stash push -q --all";
    compare("of files Git did not know", new, by, "git stash pop");
}

#[test]
fn a_pull_stops_after_the_fetch_and_goes_on_when_told_to() {
    for rebase in ["false", "true"] {
        for (there, path) in THERE {
            let repo = Repo::new();
            repo.sh(&format!(
                "git init -q --bare .git/far.git && git remote add origin .git/far.git
                 git push -q origin side:main && git fetch -q && git branch -q -u origin/main
                 git update-ref -d refs/remotes/origin/main && git config pull.rebase {rebase}
                 echo m > m && git add m && git commit -qm m",
            ));
            repo.sh(there);
            let (had, backend) = (repo.mine(), repo.backend());
            let pull = |overwrite| {
                let opts = PullOpts {
                    overwrite,
                    ..PullOpts::default()
                };
                backend.pull(&opts, &NoProgress, &CancelToken::new())
            };
            let head = repo.id("HEAD");
            let first = pull(false);
            assert_eq!(repo.mine(), had, "`{there}` is there still");
            if let Ok(PullOutcome::WouldOverwrite(named)) = first {
                assert_eq!(named, [Path::new(path)]);
                assert_eq!(repo.id("HEAD"), head);
                let second = pull(true).unwrap();
                assert!(matches!(second, PullOutcome::Integrated(_)), "{second:?}");
                assert_ne!(repo.mine(), had, "`{there}` was named for nothing");
            } else if first.is_ok() {
                assert_eq!(pull(false).unwrap(), PullOutcome::UpToDate);
            }
        }
    }
}

/// What was made while a conflict was open.
#[test]
fn going_on_and_going_back() {
    let own = "echo main > f; git commit -qam main;";
    let rebasing = &format!("{own} git switch -q side; git rebase main");
    let picking = &format!("{own} git cherry-pick main..side");
    let merging = &format!("{own} git merge side; git reset -q; rm -rf u i.log logs d");
    let by = |control| move |_: &Repo| Incoming::Control(control);
    let (abort, skip) = (SequenceControl::Abort, SequenceControl::Skip);
    let resolve = "echo both > f; git add f;";
    let go_on = |verb: &str| format!("{resolve} git {verb} --continue");
    compare("rebase --abort", rebasing, by(abort), "git rebase --abort");
    compare("rebase --skip", rebasing, by(skip), "git rebase --skip");
    let on = SequenceControl::Continue;
    compare("rebase --continue", rebasing, by(on), &go_on("rebase"));
    compare(
        "cherry-pick --abort",
        picking,
        by(abort),
        "git cherry-pick --abort",
    );
    compare(
        "cherry-pick --continue",
        picking,
        by(on),
        &go_on("cherry-pick"),
    );
    compare("merge --abort", merging, by(abort), "git merge --abort");
}

/// Nothing is lost where the same is written again.
#[test]
fn a_file_that_is_the_same_already_is_not_named() {
    let repo = Repo::new();
    repo.sh("echo theirs > u; echo theirs > i.log");
    let by = Incoming::HardReset(repo.id("side"));
    assert_eq!(
        repo.backend().overwrites(&by).unwrap(),
        Vec::<PathBuf>::new()
    );
}

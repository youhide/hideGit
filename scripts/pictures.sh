#!/bin/sh
# Draws the pictures the README and the site show, from the application itself.
# All but `alerts.png`: the system draws a notification, so that one is a drawing.
#
#   ./scripts/pictures.sh [<folder for the pictures>]
#
# Needs this repository's own history, because the pictures are of it, and macOS,
# because that is the font they are drawn in. Nothing of whoever runs it can
# appear: the repositories are clones in a temporary folder, the home folder is
# an empty one, and the keychain is off.
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-$here/site/assets}
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cd "$here"
cargo build --quiet -p hidegit-ui --features fixtures --example portraits
target=$(cargo metadata --format-version 1 --no-deps | sed 's/.*"target_directory":"\([^"]*\)".*/\1/')

export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_AUTHOR_NAME=hideGit GIT_AUTHOR_EMAIL=hidegit@example.com
export GIT_COMMITTER_NAME=hideGit GIT_COMMITTER_EMAIL=hidegit@example.com

# Only the commits a picture needs, so that no branch of whoever runs it shows.
clone() { # <folder> <branch> <commit> <what main is>
	git init --quiet --initial-branch main "$work/$1/hideGit"
	cd "$work/$1/hideGit"
	git remote add origin https://github.com/youhide/hideGit
	git fetch --quiet --no-tags "$here" "$3" "$4"
	git update-ref refs/remotes/origin/main "$4"
	git reset --quiet --hard "$4"
	git branch --quiet --set-upstream-to origin/main main
	[ "$2" = main ] || git switch --quiet --create "$2" "$3"
}

# A real change, taken back out of its commit.
clone working tooltips e1ddfd80c66fe3203264ecdd0da89b744620f991 d331de1379f8b61039c987d44311c1ec59a34e9e
git reset --quiet HEAD~1
git branch --quiet docs/window dd139bf
git branch --quiet menu-return 406a48d

# One function, changed on both sides.
clone conflict main d331de1379f8b61039c987d44311c1ec59a34e9e d331de1379f8b61039c987d44311c1ec59a34e9e
file=crates/hidegit-core/src/graph.rs
line='        self.lanes.iter().all(Option::is_none)'
git switch --quiet --create lanes
sed -i.bak "s|^$line\$|        let mut lanes = self.lanes.iter();\\
        lanes.all(Option::is_none)|" "$file"
git commit --quiet --message 'refactor(core): name the lanes' "$file"
git switch --quiet main
sed -i.bak "s|^$line\$|        let free = Option::is_none;\\
        self.lanes.iter().all(free)|" "$file"
git commit --quiet --message 'refactor(core): name what a free lane is' "$file"
rm -f "$file.bak"
git merge --quiet lanes > /dev/null 2>&1 || true

# Commits worth putting in order.
clone rebase window 460c8aac62ebe4a2856aa7674f8367df080e5e58 d331de1379f8b61039c987d44311c1ec59a34e9e

# A product that is several repositories, with a task in three of them. All of it is
# made up here.
git init --quiet --initial-branch main "$work/product"
cd "$work/product"
printf '/*\n!/.gitignore\n!/README.md\n' > .gitignore
echo '# product' > README.md
git add .
git commit --quiet --message 'chore: the workspace'
commits() { # <how many> <message>
	left=$1
	while [ "$left" -gt 0 ]; do
		git commit --quiet --allow-empty --message "$2"
		left=$((left - 1))
	done
}
member() { # <name> <branch> <commits to push> <commits to pull> <files>...
	git init --quiet --initial-branch main "$work/product/$1"
	cd "$work/product/$1"
	branch=$2 ahead=$3 behind=$4
	git remote add origin "https://git.example/team/$1.git"
	shift 4
	for path in "$@"; do
		mkdir -p "$(dirname "$path")"
		echo 'before' > "$path"
	done
	echo 'read me' > README.md
	git add .
	git commit --quiet --message 'feat: start'
	git update-ref refs/remotes/origin/main HEAD
	git branch --quiet --set-upstream-to origin/main main
	[ "$branch" = main ] || git switch --quiet --create "$branch"
	commits "$behind" 'fix: theirs'
	git update-ref "refs/remotes/origin/$branch" HEAD
	git reset --quiet --hard "HEAD~$behind"
	git branch --quiet --set-upstream-to "origin/$branch"
	commits "$ahead" 'feat: ours'
	for path in "$@"; do echo 'after' > "$path"; done
	echo "$(git rev-parse HEAD)		branch" > .git/FETCH_HEAD
}
member api feature/passkey 2 0 src/session.rs src/token.rs
echo new > src/passkey.rs
member app feature/passkey 1 0 src/screens/login.tsx package.json
member docs feature/passkey 0 0
member infra main 0 3
member site main 0 0 index.html

# And others beside it, for the list to have something to fold.
other() { # <folder>
	git init --quiet --initial-branch main "$work/$1"
	cd "$work/$1"
	echo 'before' > README.md
	git add .
	git commit --quiet --message 'feat: start'
}
other games
other games/engine
echo 'after' > README.md
other games/levels
other notes
echo 'after' > README.md

cd "$work"
mkdir home
HOME="$work/home" HIDEGIT_NO_KEYCHAIN=1 "$target/debug/examples/portraits" "$work" "$out"

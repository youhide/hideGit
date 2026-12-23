# Several packages in one repository

When a repository holds several packages, you usually work on one or two. hideGit calls each package an **area**, and
lets you see the changes and the history of only that one.

## Which areas there are

hideGit reads them from the files your tools use already: the members of a Cargo workspace, the workspaces of npm and
Yarn, and `pnpm-workspace.yaml`. Without one of those, every folder at the top with a package file of its own is an area:
`package.json`, `Cargo.toml`, `go.mod`, `pyproject.toml`, `pom.xml` and others.

There is nothing to set up. A repository with fewer than two packages has no areas, and looks as it always did.

## Your changes, by area

**Changes** shows the files below the name of their area. What belongs to none is last, below **In no area**.

- **Take or leave a whole area:** press the box beside its name.
- **See only one:** press **All areas**, above the list, and choose. Choose **All areas** to go back.

If a commit touches more than one area, a line above the button names them. It is there for you to know, and does not
stop the commit.

## The history of one area

In **History**, press **All areas** and choose one. You see the commits that changed something in its folder.

- They are in a list, without the coloured lines: there are other commits between them.
- In a large repository the first ones appear at once, and the others while hideGit reads.
- If the folder had another name before, the commits from then are not in the list.

Choose **All areas** to have the whole history back.

# Keyboard shortcuts

`Cmd` is for macOS. On Windows and Linux, press `Ctrl`. `Cmd+/` shows this list in hideGit.

## Everywhere

| Press | To |
|---|---|
| `Cmd+P` | Open the command palette, and do anything by its name |
| `Cmd+O` | Open a repository |
| `Cmd+Shift+O` | Clone a repository |
| `Cmd+1` … `Cmd+9` | Go to an open repository |
| `Cmd+0` | Go to the overview of the [workspace](./workspaces.md) |
| `Cmd+Shift+E` | Open it in your editor |
| `Cmd+Shift+T` | Open it in your terminal |
| `Cmd+,` | Open the settings |
| `Esc` | Close what is open |

## Changes and history

| Press | To |
|---|---|
| `↑` `↓` | Move through the files or the commits |
| `Page Up` `Page Down` | Move by twenty |
| `Tab` `Shift+Tab` | Go to the next or the previous control |
| `Space` | Put the open file in the commit, or leave it out |
| `Cmd+Enter` | Commit |
| `Cmd+Shift+Enter` | Commit and push |
| `Cmd+Backspace` | Discard the changes of the open file. It asks first |
| `Cmd+F` | Search the commits |
| `G`, then `W` | Go to your changes |
| `J` `K` | Go to the next or the previous change in a diff |
| `Enter` | Go from the files into the lines of the diff |
| `↑` `↓`, in the diff | Go to the next or the previous changed line |
| `Space`, in the diff | Put the line in the commit, or leave it out |
| `Shift+↑` `Shift+↓`, in the diff | Do the same to the next lines |
| `Cmd+D` | Show the diff in one column or side by side |

## Syncing

| Press | To |
|---|---|
| `Cmd+Shift+F` | Fetch |
| `Cmd+Shift+P` | Pull |
| `Cmd+Shift+U` | Push |

## Conflicts and rebase

| Press | To |
|---|---|
| `Cmd+]` `Cmd+[` | Go to the next or the previous conflict |
| `Cmd+Shift+.` | Continue the merge or the rebase |
| `P` `R` `E` `S` `F` `D` | In the rebase plan: pick, reword, edit, squash, fixup, drop |
| `Cmd+↑` `Cmd+↓` | In the rebase plan: move the commit |

## Use your own

Add them to [the settings file](./settings.md#the-settings-file), under `[shortcuts]`:

```toml
[shortcuts]
push = "Cmd+U"
refresh-pull-requests = "Cmd+R"
```

The names you can use are `open`, `clone`, `settings`, `updates`, `shortcuts`, `open-editor`, `open-terminal`,
`show-files`, `fetch`, `pull`, `push`, `commit`, `commit-and-push`, `undo-commit`, `discard`, `discard-all`, `search`,
`reflog`, `diff-mode`, `continue`, `refresh-pull-requests`, `connect`, `workspace`, `new-workspace`, `add-repository`, `save-list`,
`start-task`, `fetch-all` and `pull-all`.

The new shortcut takes the place of the old one. The arrows, `Tab`, `Space`, `J` and `K` cannot be changed.

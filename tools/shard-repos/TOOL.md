# shard-repos

Show the state of several git repos, one line each.

## Use it when

- You're starting work across a few repos or worktrees and want to know which branch each is on, what's uncommitted and what's unpushed.
- You'd otherwise loop over folders with `git status`, `git branch` and `git log` calls and `echo` lines between them.
- You want to check that everything is clean and pushed before you say you're finished.

## Not for

- Seeing the changes themselves. Use `git diff` in that repo.
- Finding repos on disk. Give it the folders, for example with a glob like `projects/*/`.
- Finding out what's new on the remote. It never fetches, so run `git fetch` first if that matters.

## Input

Folders as arguments. With no arguments, the same one per line on stdin, where blank lines and spaces around a path are skipped. stdin isn't read when there are arguments. All of stdin is read before anything prints.

A worktree works like any other repo. On Windows, a Git Bash path like `/c/work/api` is read as `c:/work/api`. Other Git Bash paths such as `/tmp/api` aren't found when they come from stdin.

`git` has to be on the `PATH`, version 2.18 or later.

## Output

JSON Lines on stdout, one record per folder, in the order given:

| Field | Meaning |
| --- | --- |
| `path` | The folder as given. |
| `root` | Only when `path` is a folder inside a repo and not its top. The top of that repo, which is what the rest of the record is about. |
| `branch` | The current branch, or `null` when HEAD is detached. |
| `upstream` | The branch it tracks, like `origin/main`, or `null`. |
| `ahead`, `behind` | Commits the upstream doesn't have, and commits it has that you don't, as of the last fetch. `null` when there's no upstream, or when it's set but no longer exists. |
| `staged` | Tracked files with changes in the index. |
| `changed` | Tracked files with changes that aren't staged. A file can be both staged and changed. |
| `untracked` | Files git doesn't know, leaving out ignored ones. A folder with nothing tracked in it counts as one, the same as in `git status`. |
| `conflicted` | Only when there are merge conflicts, how many files have one. They aren't in `staged` or `changed`. |
| `commit`, `subject`, `date` | The last commit's short hash, first line and commit date. `null` when there are no commits yet. |

With `-f <n>` two more fields come last:

- `files`: up to `n` files, each written like a line of `git status --short`: two letters, a space, then the name from the top of the repo. The first letter is the staged state and the second the unstaged one, so `M  a.ts` is staged, ` M a.ts` is changed and `?? a.ts` is untracked. Names are never quoted or escaped beyond what JSON needs.
- `more_files`: only when some were left out, how many.

A renamed file counts as a deleted one and an added one. Matching them up can need file contents, which git would fetch in a partial clone.

A folder that can't be read gets `{"path":"docs","error":"not_a_repo","message":"not a git repo"}` in its place, and the others still print. The errors are:

| Error | Meaning |
| --- | --- |
| `not_a_repo` | Neither the folder nor anything above it is a git repo. |
| `no_work_tree` | A bare repo or a `.git` folder, so there are no files to compare. |
| `read_dir` | The path is missing, isn't a folder or can't be read. |
| `no_git` | `git` isn't on the `PATH`. |
| `git` | git failed for another reason, given in `message`. |

This tool runs the `git` command, up to three times per folder and for up to eight folders at once. It's read only: it doesn't fetch, write to the repo or take git's index lock, so it's safe while something else is working there. It turns off `core.fsmonitor`, so a repo can't use that setting to have its own program run.

The same repos in the same state always give the same output. The state is on disk and not in the input, so it can change between runs.

## Arguments

| Argument | Meaning |
| --- | --- |
| `<dir>...` | The folders to look at. Left out, they come from stdin. |
| `-f`, `--files <n>` | Also list up to `n` files per repo. `0` lists them all. |
| `-h`, `--help` | Print the contract to stdout and exit 0. |

A folder whose name starts with `-` has to be written as `./-name`.

## Exit codes

| Code | Meaning | stderr |
| --- | --- | --- |
| 0 | Done. Also when stdin has no folders, and when the reader downstream closes early (`\| head`). | empty |
| 1 | At least one folder failed. Every folder still has its record. | `{"tool":"shard-repos","error":"not_a_repo","message":"docs: not a git repo","line":2}` |
| 2 | Bad usage. Nothing read. | `{"tool":"shard-repos","error":"usage","message":"..."}` |

On exit 1, `message` lists every failure, separated by `; `. `error` and `line` are for the first one, and `line` is only there when the folders came from stdin. `error` can also be `read` or `write`, when stdin couldn't be read or stdout couldn't be written.

## Examples

```sh
$ export GIT_AUTHOR_NAME=Kiri GIT_AUTHOR_EMAIL=kiri@example.com GIT_AUTHOR_DATE='2026-01-02T03:04:05+13:00'
$ export GIT_COMMITTER_NAME=Kiri GIT_COMMITTER_EMAIL=kiri@example.com GIT_COMMITTER_DATE='2026-01-02T03:04:05+13:00'
$ git init -q -b main api
$ printf 'one\n' > api/a.txt
$ git -C api add a.txt
$ git -C api commit -q -m 'Add a'
$ git clone -q api web
$ printf 'two\n' > web/b.txt
$ git -C web add b.txt
$ git -C web commit -q -m 'Add b'
$ printf 'more\n' >> web/a.txt
$ printf 'new\n' > web/c.txt
$ mkdir docs

$ shard-repos api web
{"path":"api","branch":"main","upstream":null,"ahead":null,"behind":null,"staged":0,"changed":0,"untracked":0,"commit":"07679b2","subject":"Add a","date":"2026-01-02T03:04:05+13:00"}
{"path":"web","branch":"main","upstream":"origin/main","ahead":1,"behind":0,"staged":0,"changed":1,"untracked":1,"commit":"2bbd71d","subject":"Add b","date":"2026-01-02T03:04:05+13:00"}

$ shard-repos -f 1 web
{"path":"web","branch":"main","upstream":"origin/main","ahead":1,"behind":0,"staged":0,"changed":1,"untracked":1,"commit":"2bbd71d","subject":"Add b","date":"2026-01-02T03:04:05+13:00","files":[" M a.txt"],"more_files":1}

$ printf 'docs\napi\n' | shard-repos
{"path":"docs","error":"not_a_repo","message":"not a git repo"}
{"path":"api","branch":"main","upstream":null,"ahead":null,"behind":null,"staged":0,"changed":0,"untracked":0,"commit":"07679b2","subject":"Add a","date":"2026-01-02T03:04:05+13:00"}
{"tool":"shard-repos","error":"not_a_repo","message":"docs: not a git repo","line":1}
```

Run these outside any git repo, or `docs` counts as part of the repo around it.

## Pairs with

- `shard-jpick`, for just the fields you care about: `shard-repos */ | shard-jpick path,branch,ahead`.
- `git worktree list --porcelain | sed -n 's/^worktree //p' | shard-repos`, for every worktree of a repo.

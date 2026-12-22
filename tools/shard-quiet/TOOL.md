# shard-quiet

Run a command and show only what matters from its output.

## Use it when

- You're running a build, test suite, install or linter that prints far more than you need to read.
- You want the exit code, the lines that look like errors and the end of the output, with the full log on disk if you need more.
- You'd otherwise write `cmd > out.log 2>&1; echo $?; tail out.log; grep -i error out.log`.

## Not for

- Commands whose output is the thing you want, like `cat` or `git diff`. Run those directly.
- Commands that ask questions. The prompt goes to the log, so you won't see it.
- Time limits or retries. shard-quiet waits as long as the command takes.

## Input

The command and its arguments. stdin is passed straight through to the command.

shard-quiet runs one program, not a shell line. For `&&`, pipes, redirects or shell builtins, run a shell: `shard-quiet -- bash -c 'npm ci && npm test'`.

On Windows, `.com`, `.exe`, `.bat` and `.cmd` programs are found on the `PATH`, so `npm`, `pnpm` and `npx` work by name. Run other scripts through their interpreter: `shard-quiet -- bash build.sh`, `shard-quiet -- powershell -File build.ps1`. In Windows PowerShell, plain `bash` can mean WSL instead of Git Bash.

## Output

One JSON record on stdout when the command finishes.

| Field | Meaning |
| --- | --- |
| `exit` | The command's exit code. |
| `ms` | How long it took, in milliseconds. |
| `log` | Absolute path to the full output, with `/` between folders on every system. |
| `lines` | How many lines are in the log. |
| `errors_found` | Only on failure. How many lines look like errors, repeats included. |
| `errors` | Only on failure. The first of those lines as `{"line":12,"text":"..."}`, where `line` is the line number in the log. Repeats are left out, and so are lines already in `tail`, so this can be empty when `errors_found` isn't 0. |
| `tail` | The last non-blank lines, as strings. |

In `errors` and `tail`, colour codes and other control characters are removed, a progress line that redraws itself shows only its final state, and lines over 300 characters are cut and end in `...`.

A line looks like an error if it has a word like `error`, `failed`, `fatal`, `panicked` or `TypeError`, a phrase like `command not found`, or a failed test marker (`✕`, `not ok`, pytest's `E   `). File names (`src/error.rs`), counts of none (`0 errors`) and passing tests (`... ok`, `✓`) don't count. After a match, Rust's `--> file:line` counts too. It's a guess, so read `tail` too, then the log if those don't explain the failure.

### The log

The log holds stdout and stderr together, in the order they were written, byte for byte. It goes in the system temp folder as `quiet-<program>-<time>-<process id>.log`, or where `--log` says. shard-quiet never deletes a finished log.

The log fills as the command runs. If shard-quiet itself is killed there's no record, so use `--log` when you want to know the path up front.

A process the command leaves running in the background doesn't hold shard-quiet up. Anything it prints later still goes to the log, but isn't in the record.

On Linux and in Git Bash, a script that writes with `> /dev/stderr` or `> /dev/stdout` empties the log at that point, because the system opens the file again. `>&2` is fine.

### Exceptions to the core principles

- shard-quiet exits with the command's exit code, not the shared ones. See below.
- stdin belongs to the command, so shard-quiet doesn't read it.
- `ms`, the default log path and whatever the command does can change from run to run. The rest of the record depends only on the command's output.

## Arguments

| Argument | Meaning |
| --- | --- |
| `[--] <command> [<arg>...]` | Required. The program to run and its arguments. `--` is optional, options for shard-quiet have to come first. |
| `--log <path>` | Write the log here instead. Replaces the file if it exists. The folder has to exist. |
| `--errors <n>` | Show at most this many error lines. Default 10. |
| `--tail <n>` | Show this many lines from the end. Default 10 on failure, 2 on success. |
| `-h`, `--help` | Print the contract to stdout and exit 0. |

## Exit codes

| Code | Meaning | stdout | stderr |
| --- | --- | --- | --- |
| the command's | It ran. On macOS and Linux, a command killed by a signal gives 128 plus the signal number. Windows codes can be bigger than a shell like Git Bash can show, so trust `exit` in the record. Same code if the reader downstream closes early. | the record | empty |
| 1 | shard-quiet couldn't run the command or handle the log. | empty | `{"tool":"shard-quiet","error":"not_found","message":"..."}` |
| 2 | Bad usage. Nothing run. | empty | `{"tool":"shard-quiet","error":"usage","message":"..."}` |

A command can exit 1 or 2 as well. If there's a record on stdout, the code is the command's.

The errors with code 1 are `not_found` (no such program), `spawn` (it's there but couldn't be started), `log` (the log couldn't be created or read), `wait` and `write`.

## Examples

```sh
$ shard-quiet -- bash -c 'echo "step 1"; echo "step 2"; echo "all done"'
{"exit":0,"ms":42,"log":"/tmp/quiet-bash-1767225600000-4321.log","lines":3,"tail":["step 2","all done"]}

$ shard-quiet --log build.log --tail 1 -- bash -c 'echo "building"; echo "a.ts(3,7): error TS2322: wrong type" >&2; echo "stopped"; exit 2'
{"exit":2,"ms":40,"log":"/work/build.log","lines":3,"errors_found":1,"errors":[{"line":2,"text":"a.ts(3,7): error TS2322: wrong type"}],"tail":["stopped"]}

$ shard-quiet -- no-such-program
{"tool":"shard-quiet","error":"not_found","message":"can't find no-such-program"}
```

## Pairs with

- `jpick exit,errors,tail` to keep only part of the record. The pipe's exit code is then jpick's, so read `exit` from the record.

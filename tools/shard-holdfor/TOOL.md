# shard-holdfor

Wait until a URL, a port or a line in a file is ready.

## Use it when

- You've started a server in the background and need to know when it's up before the next step.
- You're waiting for a line like `ready in 300 ms` to turn up in a log.
- You'd otherwise write `sleep 10`, or `until curl -s localhost:3000; do sleep 1; done` with no time limit.

## Not for

- `https://` URLs. Only plain http is built in, because https would make the tool several times bigger. `shard-holdfor port example.com:443` tells you the port is open.
- Reading the answer. You get the status, not the body.
- Waiting for two things at once. Run it twice with `&&`.
- Waiting for a command to finish.

## Input

One condition, given as arguments:

| Condition | Met when |
| --- | --- |
| `url <url>` | A GET to the `http://` URL gets any HTTP answer, even a 404 or 500. With `--status`, only that status will do. |
| `port <[host:]port>` | A TCP connection is accepted. The host is `localhost` if you leave it out. |
| `line <file> <pattern>` | A line in the file matches the regular expression. |

stdin isn't read.

**url and port.** Every address the host name has is tried, so a server listening on only one of `127.0.0.1` and `::1` is found through `localhost`. A connection gets 5 seconds before it's tried again. Once connected, a slow answer is waited for until the timeout. Redirects aren't followed, and proxy settings are ignored. Something in front of your server, like Docker, can accept connections before the server is ready, so prefer `url` when there's one to ask.

**line.** The file doesn't have to exist yet. Lines already in it count, so if a log is left over from an earlier run, delete it before you start the server. Colour codes and other control characters are removed before matching. UTF-8 and the UTF-16 that Windows PowerShell's `>` writes both work. A last line with no line ending is only checked once it has stopped growing, so you don't get half a line. If the file gets shorter it's read again from the top.

The pattern matches anywhere in the line and is case sensitive. Start it with `(?i)` to ignore case. Escape `.`, `(`, `[`, `?` and the like with `\` to match them literally.

## Output

One JSON record on stdout, whether or not the condition was met.

| Field | Meaning |
| --- | --- |
| `met` | `true`, or `false` if time ran out. |
| `ms` | How long it waited, in milliseconds. |
| `status` | Only for `url`, when met. The HTTP status. |
| `line` | Only for `line`, when met. The line number, from 1. |
| `text` | Only for `line`, when met. The matching line, cut to 1000 characters and ending in `...` if it's longer. |
| `last` | Only when not met. What it saw last, like `status 503`, `connection refused`, `file not found` or `no matching line`. |

### Exceptions to the core principles

- Running out of time exits 1 with the record on stdout, not an error on stderr, because "not ready" is the answer.
- `url` and `port` use the network. That's the job.
- `ms` changes from run to run, and the rest depends on what's being waited for.

## Arguments

| Argument | Meaning |
| --- | --- |
| `url <url>`, `port <[host:]port>` or `line <file> <pattern>` | Required. Exactly one. |
| `--status <code>` | Only for `url`. The status to wait for, 200 to 599. Default is any answer. |
| `--timeout <seconds>` | Give up after this long. 0.01 to 86400, default 60. |
| `--interval <seconds>` | Time between checks. 0.01 to 86400, default 0.5. |
| `--` | Everything after this is not an option, for a pattern that starts with `-`. |
| `-h`, `--help` | Print the contract to stdout and exit 0. |

In Git Bash, an argument that starts with `/` is turned into a Windows path. Start the pattern with something else, like `[/]health`.

## Exit codes

| Code | Meaning | stdout | stderr |
| --- | --- | --- | --- |
| 0 | The condition was met. | the record | empty |
| 1 | Time ran out. | the record, with `"met":false` | empty |
| 1 | It could never be met, because `<file>` is a folder or something else that isn't a file. | empty | `{"tool":"shard-holdfor","error":"not_a_file","message":"..."}` |
| 2 | Bad usage. | empty | `{"tool":"shard-holdfor","error":"usage","message":"..."}` |

The code is the same if the reader downstream closes early.

## Examples

```sh
$ shard-holdfor url http://localhost:3000/health --status 200
{"met":true,"ms":2140,"status":200}

$ shard-holdfor port 5432 --timeout 5
{"met":false,"ms":5000,"last":"connection refused"}

$ printf 'starting\nListening on http://localhost:3000\n' > dev.log
$ shard-holdfor line dev.log 'Listening on|EADDRINUSE'
{"met":true,"ms":1,"line":2,"text":"Listening on http://localhost:3000"}

$ shard-holdfor url https://example.com
{"tool":"shard-holdfor","error":"usage","message":"https isn't supported, only http://. To check the port is open: shard-holdfor port example.com:443"}
```

Match the failure as well as the success, like `EADDRINUSE` above, and you find out straight away instead of at the timeout.

## Pairs with

- `shard-jpick text` to keep only the matching line. The pipe's exit code is then shard-jpick's.

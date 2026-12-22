# shard-peek

Print chosen line ranges from several files.

## Use it when

- You know which lines you want (from a search, a stack trace or a diff) and they're spread over several files.
- You'd otherwise chain `sed -n '10,40p'` calls with an `echo` between them, or make one read call per range.
- One of the files might be minified or huge and you don't want a giant line in your context.

## Not for

- Finding the lines. Use a search tool, then feed the places it found to shard-peek.
- Whole files. A range is required, though `a.ts:1-` works if you mean it.
- Binary or UTF-16 files. A file with NUL bytes near the start is reported as `not_text`.

## Input

One spec per range, as arguments. With no arguments, the same specs one per line on stdin, where blank lines and spaces around a spec are skipped. stdin isn't read when there are arguments.

| Spec | Lines |
| --- | --- |
| `<file>:10-40` | 10 to 40, both included. |
| `<file>:10` | Just line 10. |
| `<file>:10-` | 10 to the end of the file. |

Lines count from 1. The range is whatever follows the last `:`, so Windows paths like `C:\work\a.ts:10-40` work. In Git Bash, quote a path that has backslashes. On Windows a path like `/c/work/a.ts` is read as `c:/work/a.ts`, because Git Bash doesn't convert a path with a range on the end. Other Git Bash paths such as `/tmp/a.ts` aren't found on Windows.

Files are read as UTF-8. Bytes that aren't valid UTF-8 print as `�`.

## Output

Plain text on stdout, in the order the specs were given. Ranges are never merged or sorted. For each one:

- A header, `== ` and then the spec as given.
- Each line as its number, a tab and its text. The line ending is dropped, `\r` included, and so is a BOM at the start of the file.
- If the range goes past the end, `-- file ends at line 12` (or `-- file is empty`) after the lines that do exist. That isn't an error.

Every line of a file starts with its number, so headers and notes can't be mistaken for content.

A line longer than 500 bytes is cut, never in the middle of a character, and ends with ` [cut, 500 of 12034 bytes]`. Change the limit with `-m`.

With `--json`, JSON Lines instead, one record per line of a file and no headers:

- `file`: the path as given. `line`: the line number. `text`: the line.
- `cut_from`: only when the line was cut, its full length in bytes. `text` then has no `[cut ...]` on the end.
- A range that goes past the end finishes with `{"file":"a.ts","ends_at":12}`.

shard-peek stops reading a file after the last line it needs. If one spec fails, the others still print, and a single error at the end covers everything that failed.

## Arguments

| Argument | Meaning |
| --- | --- |
| `<file>:<range>...` | The ranges to print. Left out, they come from stdin. |
| `-j`, `--json` | Print JSON Lines instead of plain text. |
| `-m`, `--max-bytes <n>` | Cut lines longer than `n` bytes. Default 500. `0` never cuts. |
| `-h`, `--help` | Print the contract to stdout and exit 0. |

A file whose name starts with `-` has to be written as `./-name:1-5`.

## Exit codes

| Code | Meaning | stderr |
| --- | --- | --- |
| 0 | Done. Also when a range goes past the end, when stdin has no specs, and when the reader downstream closes early (`\| head`). | empty |
| 1 | At least one spec failed. Every other range has been printed. | `{"tool":"shard-peek","error":"read_file","message":"b.ts: no such file","line":2}` |
| 2 | Bad usage, including a bad spec given as an argument. Nothing read. | `{"tool":"shard-peek","error":"usage","message":"..."}` |

`message` lists every failure, separated by `; `. `error` and `line` are for the first one, and `line` is only there when the specs came from stdin. The errors are:

| Error | Meaning |
| --- | --- |
| `bad_spec` | A line on stdin isn't a file and a range. |
| `read_file` | A file is missing, is a folder or can't be read. |
| `not_text` | A file has NUL bytes near the start, so it's binary or UTF-16. |
| `read`, `write` | stdin couldn't be read or stdout couldn't be written. |

## Examples

```sh
$ printf 'one\ntwo\nthree\nfour\n' > a.txt
$ printf 'red\r\ngreen\r\n' > b.txt

$ shard-peek a.txt:2-3 b.txt:2-9 a.txt:1
== a.txt:2-3
2	two
3	three
== b.txt:2-9
2	green
-- file ends at line 2
== a.txt:1
1	one

$ printf 'a.txt:4\nb.txt:1\n' | shard-peek --json
{"file":"a.txt","line":4,"text":"four"}
{"file":"b.txt","line":1,"text":"red"}

$ shard-peek -m 3 a.txt:3
== a.txt:3
3	thr [cut, 3 of 5 bytes]

$ shard-peek nope.txt:1-5 a.txt:1
== a.txt:1
1	one
{"tool":"shard-peek","error":"read_file","message":"nope.txt: no such file"}
```

## Pairs with

- A search with line numbers, to see each hit in full: `rg -n TODO src | cut -d: -f1,2 | shard-peek`.
- `shard-jpick -r text` after `--json`, for just the text of the lines.

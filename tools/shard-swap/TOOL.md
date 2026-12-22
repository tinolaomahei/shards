# shard-swap

Make exact text replacements across files.

## Use it when

- You have several exact edits to make, in one file or many, and want all of them or none of them.
- You'd otherwise write a script that reads a file, checks the old text is there, replaces it and writes it back.
- The files might use CRLF line endings and you don't want to think about it.

## Not for

- Patterns or regular expressions. The old text is matched exactly, including case and spaces.
- Creating, deleting or renaming files.
- UTF-16 files. Text is matched as UTF-8 bytes, so nothing in them will match.

## Input

JSON Lines on stdin, one edit per line. Blank lines are skipped. Input has to be UTF-8.

| Field | Meaning |
| --- | --- |
| `file` | Required. Path to an existing file, relative to the current folder or absolute. |
| `old` | Required. The exact text to find. Can't be empty. |
| `new` | Required. The text to put there. Empty deletes the old text. Can't be the same as `old`. |
| `count` | How many matches there must be, a whole number from 1. All of them are replaced. Default 1. |

Any other field is an error, so a typo can't be ignored by accident.

Edits to the same file apply in order, and each one sees the result of the ones before it.

Line endings in `old` and `new` can be `\n` or `\r\n`, it makes no difference. A line break in `old` matches either kind in the file. Line breaks in `new` are written the way the file does it:

- Text at the start and end that `old` and `new` share isn't touched.
- In the part that does change, each line break takes the ending of the one it replaces, in order. Extra ones copy the last one replaced.
- If no line break is being replaced, the next one in the file is copied, or the one before if there isn't a next.
- If the file has no line breaks at all, the ones in `new` are written as given.

Everything else in the file stays the same byte for byte, including a BOM, a missing final line break and bytes that aren't valid UTF-8.

In Git Bash on Windows, write paths as `C:/work/a.txt`. Git Bash doesn't convert `/c/work/a.txt` inside JSON. In Windows PowerShell 5.1, run `$OutputEncoding = [Text.UTF8Encoding]::new($false)` first if an edit has non-ASCII text, otherwise PowerShell sends it as `?`.

## Output

JSON Lines on stdout, one record per file changed, in the order the files first appear in the input.

- `file`: the path as first given.
- `edits`: how many edits were applied to it.
- `replacements`: how many matches were replaced in total.

A file whose edits cancel out isn't written and gets no record.

Every edit is checked before anything is written, and so is whether each file can be written to. If any check fails, no file changes. If a write then fails partway (a full disk, say), shard-swap puts back the files it had already written and says so if it couldn't.

shard-swap breaks two core principles because of its job: it changes files as well as writing to stdout, and it holds the edited files in memory instead of streaming, because it can't write until every edit has been checked.

## Arguments

| Argument | Meaning |
| --- | --- |
| `-n`, `--dry-run` | Do every check and print the same records, but write nothing. |
| `-h`, `--help` | Print the contract to stdout and exit 0. |

## Exit codes

| Code | Meaning | stderr |
| --- | --- | --- |
| 0 | Done. Also when the reader downstream closes early (`\| head`). | empty |
| 1 | A bad edit or a file problem. No files changed. | `{"tool":"shard-swap","error":"no_match","message":"...","line":2,"file":"a.txt"}` |
| 2 | Bad usage. Nothing read. | `{"tool":"shard-swap","error":"usage","message":"..."}` |

`line` is the input line of the edit that failed, and only the first failure is reported. The errors are:

| Error | Meaning |
| --- | --- |
| `invalid_json` | The line isn't JSON. |
| `bad_edit` | A field is missing, unknown or has the wrong kind of value. |
| `no_match` | The old text isn't in the file. |
| `wrong_count` | It's there, but not the expected number of times. |
| `overlap` | Matches overlap (`aa` in `aaa`), so which one to replace is unclear. Give more surrounding text. |
| `read`, `read_file` | stdin or the file couldn't be read. |
| `write_file`, `write` | The file or stdout couldn't be written. If it's stdout, the files have already changed. |

## Examples

```sh
$ printf 'port = 80\nhost = "a"\n' > app.toml
$ printf 'Runs on port 80.\n' > notes.md

$ shard-swap --dry-run <<'END'
{"file":"app.toml","old":"port = 80","new":"port = 8080"}
{"file":"notes.md","old":"port 80","new":"port 8080"}
{"file":"app.toml","old":"host = \"a\"\n","new":""}
END
{"file":"app.toml","edits":2,"replacements":2}
{"file":"notes.md","edits":1,"replacements":1}

$ echo '{"file":"app.toml","old":"o","new":"0","count":2}' | shard-swap
{"file":"app.toml","edits":1,"replacements":2}

$ cat app.toml
p0rt = 80
h0st = "a"

$ echo '{"file":"notes.md","old":"port 81","new":"port 82"}' | shard-swap
{"tool":"shard-swap","error":"no_match","message":"old text not found in notes.md","line":1,"file":"notes.md"}
```

## Pairs with

- `shard-jpick -r file` to list just the files that changed.

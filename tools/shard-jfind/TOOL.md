# shard-jfind

Find a key anywhere in nested JSON.

## Use it when

- You know the name of a field but not where it sits in an API response, a config or a log.
- You want every value of a key, however deep it is.
- You'd otherwise print the whole document to work out its shape, or write a recursive walk or a `jq '.. | .id?'` one-liner.

## Not for

- Fields whose path you already know. Use `shard-jpick`.
- Finding a value when you don't know its key. Use a text search.
- Patterns. The key has to match exactly, upper and lower case included.

## Input

JSON or JSON Lines, from the file if you give one, otherwise from stdin. A document can be spread over many lines, and any number of values can follow each other. Blank lines, `\r\n` and a BOM at the start are fine. Input has to be UTF-8.

Each top-level value is held in memory while it's searched, so JSON Lines of any length are cheap but one huge document isn't. Values nested more than 127 deep are reported as `invalid_json`.

## Output

JSON Lines on stdout, one record per match, in the order they appear. A match inside another match is printed too, after the outer one.

- `line`: the line its top-level value starts on. In JSON Lines that's the record's line. For a single document it's the same for every match.
- `path`: where the match is inside that top-level value.
- `value`: the whole value, whatever type it is.

`path` is in the form `shard-jpick` takes: `items.0.id`. If shard-jpick couldn't address it, it's in jq form instead, which always starts with a `.`: `.hosts["a.b"].id`. That happens when a key on the way is empty, contains a `.` or `,` or starts or ends with a space, or when the path would start with `-`. With `--jq` every path is in jq form.

With `-r`, just the bare value per line, the same way `shard-jpick -r` prints it: strings unquoted, everything else as JSON. A string that contains a line break stays quoted, so it's always one line per match.

No matches means no output and exit 0. If an object repeats a key, only the last one counts. Whole numbers too big for 64 bits come out as floating point.

## Arguments

| Argument | Meaning |
| --- | --- |
| `<key>` | Required. The exact key to find. |
| `[<file>]` | Read this file instead of stdin. |
| `-c`, `--contains <text>` | Only matches whose value contains this exact text. A string is searched as it is, anything else as compact JSON (`{"id":1}`). |
| `-r`, `--raw` | Print only the values. Can't be used with `--jq`. |
| `-q`, `--jq` | Print every path in jq form. |
| `--` | Everything after this is the key and the file, for a key that starts with `-`. |
| `-h`, `--help` | Print the contract to stdout and exit 0. |

## Exit codes

| Code | Meaning | stderr |
| --- | --- | --- |
| 0 | Done, whether or not anything matched. Also when the reader downstream closes early (`\| head`). | empty |
| 1 | Bad input. Matches from the values before the bad one have already been written. | `{"tool":"shard-jfind","error":"invalid_json","message":"...","line":2}` |
| 2 | Bad usage. Nothing read. | `{"tool":"shard-jfind","error":"usage","message":"..."}` |

With exit 1, `error` is `invalid_json`, `read_file` (the file is missing, is a folder or can't be opened), `read` (reading failed part way) or `write`. `line` is where the JSON went wrong, counted from the start of the input.

## Examples

```sh
$ echo '{"id":1,"items":[{"id":2,"owner":{"id":"ana"}}]}' | shard-jfind id
{"line":1,"path":"id","value":1}
{"line":1,"path":"items.0.id","value":2}
{"line":1,"path":"items.0.owner.id","value":"ana"}

$ printf '{"a":{"msg":"timed out"}}\n{"b":[{"msg":"ok"}]}\n{"msg":"timed in"}\n' > log.jsonl
$ shard-jfind msg log.jsonl --contains timed
{"line":1,"path":"a.msg","value":"timed out"}
{"line":3,"path":"msg","value":"timed in"}

$ shard-jfind -r msg log.jsonl
timed out
ok
timed in

$ echo '{"hosts":{"a.b":{"port":80}},"port":443}' | shard-jfind port
{"line":1,"path":".hosts[\"a.b\"].port","value":80}
{"line":1,"path":"port","value":443}

$ echo '[{"port":80}]' | shard-jfind --jq port
{"line":1,"path":".[0].port","value":80}
```

## Pairs with

- `shard-jpick`, to pull the path you found from every record: `shard-jpick a.msg < log.jsonl`. It reads one value per line, so put a document that's spread over many lines through `jq -c .` first, or use `--jq` and give the path to `jq`.
- `shard-jpick -r path` after it, for just the paths.
- `sort | uniq -c` after `-r`, to count the values.

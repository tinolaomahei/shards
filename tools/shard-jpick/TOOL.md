# shard-jpick

Keep only the named fields from each JSON Lines record.

## Use it when

- You have JSON Lines (logs, API pages, exports) and only need a few fields from each record.
- You want one field per line as plain text to pipe into a line-based tool (`-r`).
- You'd otherwise write a quick script or a `jq` one-liner to do the same.

## Not for

- Filtering records by value. That's a different job and belongs in its own tool.
- A single big JSON document (one array or object spread over many lines). shard-jpick reads one value per line.

## Input

JSON Lines on stdin. Each non-blank line is one JSON value, usually an object. Blank lines are skipped. `\r\n` line endings are fine. Input has to be UTF-8.

## Output

JSON Lines on stdout, one line per input record, in input order.

- Default: an object holding only the requested paths, keys in the order you gave them. The key is the path exactly as written (`user.name`).
- With `-r`: the bare value for the single path. Strings print unquoted, every other value prints as JSON. A string that contains a line break stays quoted, so it's always one line per record.

A path that doesn't exist in a record becomes `null`. It never drops the record.

## Arguments

| Argument | Meaning |
| --- | --- |
| `<path>[,<path>...]` | Required. Comma-separated paths. `.` walks into objects, a number indexes into arrays (`items.0.id`). |
| `-r`, `--raw` | Print the bare value instead of an object. Takes exactly one path. |
| `-h`, `--help` | Print the contract to stdout and exit 0. |

Keys that contain a `.` or `,` can't be addressed yet.

## Exit codes

| Code | Meaning | stderr |
| --- | --- | --- |
| 0 | Done. Also when the reader downstream closes early (`\| head`). | empty |
| 1 | Bad input. Records before the bad line have already been written. | `{"tool":"shard-jpick","error":"invalid_json","message":"...","line":2}` |
| 2 | Bad usage. Nothing read. | `{"tool":"shard-jpick","error":"usage","message":"..."}` |

## Examples

```sh
$ echo '{"id":1,"user":{"name":"ana"},"x":true}' | shard-jpick id,user.name
{"id":1,"user.name":"ana"}

$ printf '{"tags":["a","b"]}\n{"tags":[]}\n' | shard-jpick tags.0
{"tags.0":"a"}
{"tags.0":null}

$ printf '{"level":"warn"}\n{"level":"info"}\n' | shard-jpick -r level
warn
info
```

## Pairs with

- Any line-based tool after `-r` (`sort`, `uniq -c`, `wc -l`).

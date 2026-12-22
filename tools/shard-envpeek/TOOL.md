# shard-envpeek

Read .env settings with secret values hidden.

## Use it when

- You need to know which settings a `.env` file has, or whether one is filled in, without printing its secrets.
- A program can't find a setting and you want to check for a duplicate, an empty value or broken quoting.
- You'd otherwise `cat .env` or `grep KEY .env`, which puts the secrets in your context and your logs.

## Not for

- Getting a secret. There's no option to show a hidden value, on purpose.
- Loading settings into a program. Use a dotenv library or your shell.
- The settings a running program really has. This only reads files.

## Input

One or more `.env` files as arguments, or the text of one on stdin when there are none. stdin isn't read when there are files.

These are understood: `KEY=value`, `export KEY=value`, spaces around the `=`, `# comments`, and values in `"`, `'` or `` ` `` quotes, which can run over up to 1000 lines. In `"` quotes a backslash escapes the next character. `\r\n` and a BOM are fine. Variables like `${OTHER}` aren't expanded.

Each file is held in memory while it's read, because a duplicate or a missing quote can only be seen by looking ahead.

## Output

JSON Lines on stdout, one record per setting, in file order.

- `file`: the path as given. Left out when reading stdin.
- `line`: the line the setting starts on.
- `key`: its name, or `null` when the line has no name that's safe to print.
- `state`: `set` (has a value, shown), `empty` or `hidden` (has a value, not shown).
- `value`: only when `state` is `set`.
- `problems`: only when there are any, a list of the names below.

If one file can't be read, the others still print, and a single error at the end covers every file that failed.

### What's shown

A value is hidden unless it's one of these:

- `true`, `false`, `yes`, `no`, `on` or `off`.
- A plain number with up to 6 digits and no sign, like `3000` or `0.25`. A longer one, or one with an extra 0 in front, could be a code or an account number.
- This computer, with or without a port: `localhost:5432`, `127.0.0.1`, `[::1]:80`, `0.0.0.0`.
- A URL on this computer with a common scheme (`http`, `ws`, `postgres`, `redis` and so on) and a plain path of short lowercase words. A user, password, query or fragment, or a path that could hold a token, hides the whole value.
- A common environment or log level name (`production`, `test`, `debug`), only when the last word of the key is `ENV`, `ENVIRONMENT`, `MODE`, `STAGE`, `LEVEL` or `LOG`.

Even those are hidden when the key looks secret: it contains `KEY`, `TOKEN`, `SECRET`, `PASS`, `AUTH`, `CRED` or similar, or has a word like `PIN` or `OTP`. That hides some harmless settings too, such as `MAX_TOKENS=4096`.

A hidden value gives nothing else away, not even its length.

### Problems

| Problem | Meaning |
| --- | --- |
| `duplicate_key` | The same key is in this file more than once. On every record for that key. |
| `unclosed_quote` | The value starts with a quote that's never closed. Reading carries on from the next line. |
| `text_after_quote` | There's something other than a comment after the closing quote. |
| `stray_quote` | The value ends with a quote it doesn't start with. |
| `unquoted_hash` | An unquoted value has a `#` with no space before it. Some parsers cut the value there. |
| `unquoted_multiline` | A PEM key or certificate runs over several lines without quotes. Its lines are skipped. |
| `not_a_setting` | The line isn't `KEY=value`. It could be left over from a broken value, so nothing from it is printed. |
| `key_looks_secret` | The part before the `=` looks like a token, so it isn't printed. |

A line like `abc=` or `abc==` can be the end of a base64 secret. `abc==` is always `not_a_setting`, and so is `abc=` straight after a line with `not_a_setting` or `unclosed_quote`.

Problems don't change the exit code.

## Arguments

| Argument | Meaning |
| --- | --- |
| `<file>...` | The files to read. Left out, stdin is read. |
| `-k`, `--key <pattern>` | Only keys that match the whole pattern, ignoring case. `*` stands for anything, so `*url*` finds keys with "url" in them. Repeat it to match any of several. Records with no key are left out. |
| `-h`, `--help` | Print the contract to stdout and exit 0. |

Quote a pattern with a `*` so the shell leaves it alone. A file whose name starts with `-` has to be written as `./-name`.

## Exit codes

| Code | Meaning | stderr |
| --- | --- | --- |
| 0 | Done, whether or not anything matched or has problems. Also when the reader downstream closes early (`\| head`). | empty |
| 1 | A file couldn't be read. The other files have been printed. | `{"tool":"shard-envpeek","error":"read_file","message":"b.env: no such file"}` |
| 2 | Bad usage. Nothing read. | `{"tool":"shard-envpeek","error":"usage","message":"..."}` |

With exit 1, `error` is `read_file` (missing, a folder or can't be read), `not_text` (has NUL bytes, so it's binary or UTF-16), `read` (stdin) or `write`. `message` lists every failure, separated by `; `, and `error` is for the first one.

No error ever includes anything from a file. An unknown flag isn't repeated, and a file argument with a `=` in it is only named by its position, in case a setting was pasted there by mistake.

## Examples

```sh
$ cat > app.env <<'END'
# local settings
PORT=3000
NODE_ENV=development
APP_URL=http://localhost:3000/api
DATABASE_URL=postgres://ana:hunter2@localhost:5432/app
API_KEY="not-a-real-key"
SENTRY_DSN=
PORT=4000
GREETING="hello
END

$ shard-envpeek app.env
{"file":"app.env","line":2,"key":"PORT","state":"set","value":"3000","problems":["duplicate_key"]}
{"file":"app.env","line":3,"key":"NODE_ENV","state":"set","value":"development"}
{"file":"app.env","line":4,"key":"APP_URL","state":"set","value":"http://localhost:3000/api"}
{"file":"app.env","line":5,"key":"DATABASE_URL","state":"hidden"}
{"file":"app.env","line":6,"key":"API_KEY","state":"hidden"}
{"file":"app.env","line":7,"key":"SENTRY_DSN","state":"empty"}
{"file":"app.env","line":8,"key":"PORT","state":"set","value":"4000","problems":["duplicate_key"]}
{"file":"app.env","line":9,"key":"GREETING","state":"hidden","problems":["unclosed_quote"]}

$ shard-envpeek app.env --key '*_url' --key api_key
{"file":"app.env","line":4,"key":"APP_URL","state":"set","value":"http://localhost:3000/api"}
{"file":"app.env","line":5,"key":"DATABASE_URL","state":"hidden"}
{"file":"app.env","line":6,"key":"API_KEY","state":"hidden"}

$ printf 'DEBUG=true\nTOKEN=12345\n' | shard-envpeek
{"line":1,"key":"DEBUG","state":"set","value":"true"}
{"line":2,"key":"TOKEN","state":"hidden"}

$ shard-envpeek nope.env
{"tool":"shard-envpeek","error":"read_file","message":"nope.env: no such file"}
```

## Pairs with

- `shard-jpick -r key`, for just the names: `shard-envpeek .env.example | shard-jpick -r key | sort`. Do the same for `.env` and `diff` them to see what's missing.
- `grep '"problems"'`, for only the lines that need fixing.

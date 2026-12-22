# shard-lockls

List the resolved packages in a package-lock.json or pnpm-lock.yaml.

## Use it when

- You want to know which versions of a package a project really has, including the nested ones.
- You want to see which packages run an install script before you install them.
- You'd otherwise grep a lockfile and get the dependency ranges, URLs and hashes along with the answer.

## Not for

- Why a package is there. Use `npm explain` or `pnpm why`.
- What's in `node_modules` right now. The lockfile says what an install would give you.
- `yarn.lock`, `bun.lock` or lockfiles from npm 6 and older or pnpm 7 and older.

## Input

A lockfile, from the file if you give one, otherwise from stdin. The format is worked out from the content, so the file name doesn't matter.

- npm: `package-lock.json` with `lockfileVersion` 2 or 3. `npm-shrinkwrap.json` and `node_modules/.package-lock.json` have the same format.
- pnpm: `pnpm-lock.yaml` with `lockfileVersion` 9.x (pnpm 9 and later) or 6.x (pnpm 8), laid out the way pnpm writes it. If it holds more than one YAML document, all of them are read. pnpm 11 can use the first for pnpm itself, so its packages are listed too.

`\r\n` and a BOM at the start are fine. Input has to be UTF-8. The whole lockfile is held in memory, because the same package can turn up again anywhere in it.

## Output

JSON Lines on stdout, one record per name and version, in the order they first appear in the lockfile. A version that's installed in several places is listed once.

- `name`: the package's real name. For an alias like `"ms2": "npm:ms@2.0.0"` that's `ms`.
- `version`: the resolved version. For a pnpm package from a URL or folder with no version recorded, it's that URL or folder. `null` if the lockfile has nothing at all.
- `install_script`: `true` or `false`, or `null` when the lockfile doesn't record it. npm and pnpm 6.x lockfiles do, pnpm 9.x ones don't. It's `true` if any copy of that version has one. pnpm 8 also marks optional packages it never downloaded, like other systems' builds, as `true` to be safe.

The project itself, its workspace packages and npm's links to local folders aren't listed. Packages for other systems are, if the lockfile has them.

If nothing matches there's no output and it exits 0.

## Arguments

| Argument | Meaning |
| --- | --- |
| `[<file>]` | The lockfile. Always the first argument, so give `-` for stdin when you want names as well. |
| `[<name>...]` | Only packages with one of these names. The whole name has to match, upper and lower case included. `*` stands for any text, `/` included: `'@babel/*'`. Quote it so the shell leaves it alone. |
| `-s`, `--scripts` | Only packages that have an install script. An error if the lockfile doesn't record them. |
| `-h`, `--help` | Print the contract to stdout and exit 0. |

## Exit codes

| Code | Meaning | stderr |
| --- | --- | --- |
| 0 | Done, whether or not anything matched. Also when the reader downstream closes early (`\| head`). | empty |
| 1 | Bad input. Nothing written to stdout. | `{"tool":"shard-lockls","error":"unsupported_version","message":"..."}` |
| 2 | Bad usage. Nothing read. | `{"tool":"shard-lockls","error":"usage","message":"..."}` |

With exit 1, `error` is one of:

- `unsupported_version`: a lockfile, but a version this doesn't read.
- `unsupported_format`: not an npm or pnpm lockfile.
- `not_recorded`: `--scripts` on a lockfile that doesn't say which packages have install scripts.
- `invalid_json` or `invalid_lockfile`: broken, for example by a merge conflict. Has a `line` when there's one to point at.
- `read_file` (the file is missing, is a folder or can't be opened), `read` (reading failed or it isn't UTF-8) or `write`.

## Examples

```sh
$ cat > package-lock.json <<'END'
{
  "name": "demo",
  "lockfileVersion": 3,
  "packages": {
    "": { "name": "demo", "dependencies": { "debug": "4.3.4", "esbuild": "0.21.5", "ms": "2.1.3" } },
    "node_modules/@esbuild/linux-x64": { "version": "0.21.5", "optional": true },
    "node_modules/debug": { "version": "4.3.4" },
    "node_modules/debug/node_modules/ms": { "version": "2.1.2" },
    "node_modules/esbuild": { "version": "0.21.5", "hasInstallScript": true },
    "node_modules/ms": { "version": "2.1.3" }
  }
}
END
$ shard-lockls package-lock.json ms
{"name":"ms","version":"2.1.2","install_script":false}
{"name":"ms","version":"2.1.3","install_script":false}

$ shard-lockls package-lock.json --scripts
{"name":"esbuild","version":"0.21.5","install_script":true}

$ shard-lockls - '@esbuild/*' debug < package-lock.json
{"name":"@esbuild/linux-x64","version":"0.21.5","install_script":false}
{"name":"debug","version":"4.3.4","install_script":false}

$ printf "lockfileVersion: '9.0'\n\npackages:\n\n  '@babel/core@7.24.0':\n    engines: {node: '>=6.9.0'}\n\n  ms@2.1.3: {}\n" > pnpm-lock.yaml
$ shard-lockls pnpm-lock.yaml
{"name":"@babel/core","version":"7.24.0","install_script":null}
{"name":"ms","version":"2.1.3","install_script":null}

$ echo '{"lockfileVersion":1,"dependencies":{}}' | shard-lockls
{"tool":"shard-lockls","error":"unsupported_version","message":"package-lock version 1 isn't supported, only 2 and 3"}
```

## Pairs with

- `shard-jpick -r name,version` after it, for plain columns.
- `git show main:package-lock.json | shard-lockls`, once per branch, then `diff` to see which versions a change really moves.
- `shard-jpick -r name | sort | uniq -d` after it, for packages with more than one version.

<p align="center">
  <img src=".github/banner.png" alt="shards: small, fast Rust tools for agents" width="100%" />
</p>

# shards

shards is a growing catalogue of small command line tools written in Rust. They're made for AI agents to use, not people.

I kept watching my agents write the same throwaway code over and over. Pull a few fields out of some JSON, dedupe some lines, count things, reshape a file. Every time it's new code, more tokens and another chance to get it slightly wrong. So I wanted a set of tools already sitting in the environment that do those jobs, do them fast, and that an agent can understand from a quick look at a folder.

When I need a new tool, I describe it to my agent and the [`new-shard`](skills/new-shard/SKILL.md) skill builds it here and opens a PR. The catalogue grows as the needs come up.

## Why Rust

Each tool is one small binary with nothing to install alongside it. They start straight away, use very little memory and handle big inputs without slowing an agent down. I also just like how Rust feels, and I wanted the whole thing to be tidy.

## Core principles

Every tool follows these. If a tool breaks one, it gets fixed before it merges.

1. **One job.** If you need "and" to describe it, it's probably two tools.
2. **stdin in, stdout out.** Tools read from stdin and write to stdout so they chain with pipes. File arguments are optional extras.
3. **JSON Lines for structured data.** One record per line, in both directions. Plain text tools use one item per line.
4. **stdout is only data.** No banners, no progress, no "done!". Anything else goes to stderr.
5. **Errors are JSON too.** One object on stderr: `{"tool":"shard-jpick","error":"invalid_json","message":"...","line":2}`.
6. **Exit codes mean the same thing everywhere.** `0` done, `1` bad input or a runtime failure, `2` bad usage.
7. **Never interactive.** No prompts, no colour, no pager, and the output doesn't change depending on whether it's a terminal.
8. **Deterministic.** Same input and arguments, same output, byte for byte.
9. **Streams.** Work a line at a time where possible, so a huge file costs about the same memory as a small one.
10. **Quiet when the pipe closes.** `tool | head -1` exits 0, not with an error.
11. **The folder is the manual.** `tools/<name>/` holds the code, the tests and `TOOL.md`, which is the contract: what it's for, input, output, arguments, exit codes and examples. `<name> --help` prints the short version.
12. **Small and boring.** std first, a crate only when it saves getting something hard wrong (like JSON parsing), no async runtime, and no network unless that's the whole job.

## Catalogue

Every command starts with `shard-`, so it won't clash with something already on your system. Every tool is listed in [`CATALOGUE.md`](CATALOGUE.md), one line each. It's a separate file so an agent can see what's there without spending tokens on the rest of this README.

## Using a tool

Install one tool:

```sh
cargo install --locked --git https://github.com/tinolaomahei/shards shard-jpick
```

Or install them all, along with the `new-shard` skill for Claude Code:

```sh
git clone https://github.com/tinolaomahei/shards && cd shards
bash scripts/install.sh
```

Running `scripts/install.sh` again pulls `main` and updates everything. It also saves where the clone is in your global git config as `shards.path`, so agents in other projects can find it.

If you're an agent, find the tool in `CATALOGUE.md`, then run `<name> --help` or read `tools/<name>/TOOL.md` before using it. Everything you need is there.

## Adding a tool

The quickest way is the skill. `scripts/install.sh` installs it for Claude Code, or you can copy it yourself:

```sh
cp -r skills/new-shard ~/.claude/skills/
```

Then describe what you need ("a tool that counts JSON Lines records by the value of a field") and the agent checks the catalogue, writes the contract, the tests and the code, and opens a PR.

If you'd rather do it by hand, [`AGENTS.md`](AGENTS.md) has the same steps.

## Layout

```
shards/
├── CATALOGUE.md           every tool, one line each
├── tools/
│   └── shard-jpick/
│       ├── TOOL.md        the contract, read this first
│       ├── Cargo.toml
│       ├── src/main.rs
│       └── tests/shard-jpick-tests.rs
├── skills/new-shard/      the skill that adds a tool
├── scripts/check-tools.sh checks each tool folder is complete
├── scripts/install.sh     installs or updates every tool and the skill
└── Cargo.toml             workspace, release profile tuned for small fast binaries
```

## Licence

MIT

---
name: new-shard
description: Build a new tool for the shards catalogue (small, fast, single-purpose Rust CLIs made for AI agents) from a plain description, and open it as a PR to github.com/tinolaomahei/shards. Use when the person describes a tool they want their agents to have ("make a shard that...", "add a tool that...", "I keep writing scripts to X, turn it into a tool"), or when you notice you're about to write the same throwaway script again and a shard would cover it.
---

# new-shard

You're adding one or more tools to shards. A shard does one job, reads stdin, writes stdout, talks JSON Lines when the data is structured, and is understood from its folder alone. The core principles in the repo's `README.md` are the rules. Read them before you start and check your tool against them before you open the PR.

## 1. Get the repo

Work in your own worktree, so the main clone stays on `main` and two tools can be built at once.

1. Find the clone: `git config --global shards.path`.
2. If that prints nothing, clone it somewhere outside the project you're in with `gh repo clone tinolaomahei/shards`. If you can't push to it, `gh repo fork tinolaomahei/shards --clone` instead. Then run `git config --global shards.path <absolute path to the clone>`.
3. Bring it up to date: `git -C <clone> pull --ff-only`.

Never clone or build a shard inside the project you were working in.

**Several tools at once** go in one branch and one PR, not a PR each. Name the branch `tools/<short-name>` and the worktree `.worktrees/<short-name>`, use those wherever this skill says `tool/<name>` and `.worktrees/<name>`, and do steps 2 to 5 for each tool with one commit per tool. Then open a single PR with a section per tool.

## 2. Check it doesn't exist already

Read `CATALOGUE.md`. Only open `tools/<name>/TOOL.md` for tools that look close.

- If a tool already does the job, or a pipe of existing tools does, tell the person and stop. Show them the command.
- If an existing tool nearly does it, a new flag is fine only when the tool still has one job. Otherwise it's a new tool.

## 3. Shape it before writing code

Write down, in a few lines:

- **Name.** `shard-` plus a short lowercase word, like `shard-swap`. The prefix keeps it clear of other programs on the `PATH`. The folder, the package and the command all use the full name, and so does every `<name>` below. If the person gives a name without the prefix, add it.
- **The one job**, in one sentence with no "and".
- **Input**, **output**, **arguments**, and what counts as **bad input**.

If the description leaves any of those genuinely open, ask the person once, with your suggested answers, then go. If what they described is really two jobs, say so and suggest two tools.

## 4. Build it

1. `git -C <clone> worktree add -b tool/<name> .worktrees/<name> origin/main`, then do everything below from `<clone>/.worktrees/<name>`.
2. Use `tools/shard-jpick` as the template. Copy its layout: `Cargo.toml`, `src/main.rs`, `tests/<name>-tests.rs`, `TOOL.md`. Replace every bit of content, keep the structure.
3. **Write `TOOL.md` first.** It's the contract. Keep shard-jpick's headings in the same order: `## Use it when`, `## Not for`, `## Input`, `## Output`, `## Arguments`, `## Exit codes`, `## Examples`, `## Pairs with`. The examples must be real commands with their real output.
4. **Write `tests/<name>-tests.rs` next**, from the contract. The file name becomes the test program's name, so it has to say which tool it belongs to. Tests must never make the system ask the person for permission: listen only on `127.0.0.1` or `::1`, never on every address, and need no admin rights. If something can only be tested another way, run that test only when `GITHUB_ACTIONS` is set. Cover every example in `TOOL.md`, every flag, the bad-input path (exit 1, JSON error on stderr, with the line number where it makes sense) and usage errors (exit 2).
5. **Then `src/main.rs`.** Keep shard-jpick's conventions:
   - `NAME` and `HELP` consts. `--help` prints `HELP` to stdout and exits 0. `HELP` is the short form of `TOOL.md` and must agree with it.
   - Errors go through a `fail(code, kind, message, line)` helper that writes one JSON object to stderr.
   - Read with a locked, buffered stdin a line at a time. Write through a `BufWriter` on a locked stdout.
   - A `BrokenPipe` on write exits 0.
   - No `unwrap`/`expect` on anything input or IO can cause. Bad input never panics.
   - No colour, no prompts, no TTY checks, no network unless it's the job, no async runtime.
   - std first. Add a crate only when it saves getting something hard wrong, and say why in the PR.
6. In `Cargo.toml`, use `edition.workspace = true`, `license.workspace = true` and `repository.workspace = true`, and set `description` to the one-sentence job.
7. Add one line to `CATALOGUE.md`, keeping it alphabetical: ``- `<name>`: <the one job>. <in> → <out>``. Agents read this file from every project, so keep the line short and put nothing else in there.

## 5. Check it

All of these have to pass before you open the PR:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p <name>
bash scripts/check-tools.sh
```

Then build it (`cargo build --release -p <name>`) and run every example in `TOOL.md` for real. If any output differs from what the contract says, fix the code or the contract until they match.

Last, go through the twelve core principles one by one against your tool.

## 6. Open the PR

Commit with `Add <name>: <the one job>`, push, and open the PR with `gh pr create`. For several tools, title it `Add <name>, <name> and <name>`, repeat everything above the checklist for each tool, and put one checklist at the end. Body:

````markdown
## <name>

<The one job, one sentence.>

**Why:** <The repeated thing agents were writing code for.>

**In → out:** <input> → <output>

```sh
<one example from TOOL.md with its output>
```

**Dependencies:** <none, or each crate and why>

- [x] TOOL.md written first, examples run for real
- [x] Tests cover every example, flag, bad input and usage error
- [x] fmt, clippy, tests and check-tools.sh pass
- [x] Checked against the core principles
- [x] Added to `CATALOGUE.md`
````

Wait for CI. If it fails, read the logs, fix it and push again.

## 7. Merge and install

Check who you're working for:

```sh
gh repo view tinolaomahei/shards --json viewerPermission --jq .viewerPermission
```

**`ADMIN` (the owner).** Asking for the shard is the approval, so don't stop to ask again. Once every CI check passes, merge and install it:

```sh
gh pr merge <number> --repo tinolaomahei/shards --squash
bash <clone>/scripts/install.sh
git -C <clone> worktree remove .worktrees/<name>
git -C <clone> branch -D tool/<name>
git -C <clone> push origin --delete tool/<name>
```

Check the PR really is merged before you delete the branch. Never merge with a check failing or still running. Run `<name> --help` to confirm it's installed, then give the person the PR link and the one-line example.

**Anything else (a contributor).** Don't merge. Give the person the PR link and the one-line example, and tell them the owner reviews it from there.

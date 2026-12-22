# Working in shards

shards is a catalogue of small Rust command line tools made for AI agents. Each one lives in `tools/<name>/` and its `TOOL.md` is the contract.

- **Finding a tool:** `CATALOGUE.md` lists every tool, one line each.
- **Using a tool:** read `tools/<name>/TOOL.md` or run `<name> --help`.
- **Adding a tool:** follow `skills/new-shard/SKILL.md` step by step. `tools/shard-jpick` is the template.
- **The rules:** the core principles in `README.md`. Every tool has to meet all of them.

Before you push anything:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
bash scripts/check-tools.sh
```

A PR can add as many tools as you like. Give each one its own commit and its own section in the description, so it's easy to review. Don't change tools that are already here unless the change is needed to keep the whole catalogue consistent, and say so in the description if it is.

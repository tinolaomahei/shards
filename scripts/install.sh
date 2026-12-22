#!/usr/bin/env bash
# Installs or updates every shard, plus the new-shard skill for Claude Code.
# Safe to run from anywhere, including a worktree. It always installs what's on main.
set -euo pipefail

# Wrapped in a function so bash has read the whole file before git pull can change it.
main() {
  cd "$(dirname "$0")"
  # The main clone, even when this is run from one of its worktrees.
  cd "$(git rev-parse --path-format=absolute --git-common-dir)/.."
  local root branch dir
  root=$(git rev-parse --show-toplevel)

  branch=$(git branch --show-current)
  if [[ "$branch" != "main" ]]; then
    echo "$root is on '$branch', switch it to main first" >&2
    exit 1
  fi
  git pull --ff-only --quiet

  for dir in tools/*/; do
    cargo install --locked --quiet --force --path "$dir"
    echo "installed $(basename "$dir")"
  done

  mkdir -p "$HOME/.claude/skills/new-shard"
  cp skills/new-shard/SKILL.md "$HOME/.claude/skills/new-shard/SKILL.md"
  echo "installed the new-shard skill"

  # Lets agents working in other projects find this clone.
  git config --global shards.path "$root"
  echo "shards.path is $root"
}

main "$@"
exit

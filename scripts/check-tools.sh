#!/usr/bin/env bash
# Checks that every tool folder has everything an agent needs to use it.
set -euo pipefail
cd "$(dirname "$0")/.."

status=0
required_headings=("## Use it when" "## Input" "## Output" "## Arguments" "## Exit codes" "## Examples")

for dir in tools/*/; do
  name=$(basename "$dir")
  problem() {
    echo "tools/$name: $1" >&2
    status=1
  }

  [[ "$name" =~ ^shard-[a-z0-9]+(-[a-z0-9]+)*$ ]] || problem "name must be shard- and then lowercase letters, digits and dashes"
  [[ -f "$dir/Cargo.toml" ]] || problem "missing Cargo.toml"
  [[ -f "$dir/src/main.rs" ]] || problem "missing src/main.rs"
  [[ -f "$dir/tests/$name-tests.rs" ]] || problem "missing tests/$name-tests.rs"
  for test in "$dir"/tests/*.rs; do
    [[ "$(basename "$test")" == "$name"-* ]] || problem "$(basename "$test") must start with $name-, so people can tell what the test program is"
  done
  grep -qxF "name = \"$name\"" "$dir/Cargo.toml" || problem "Cargo.toml package name must be \"$name\""

  if [[ -f "$dir/TOOL.md" ]]; then
    for heading in "${required_headings[@]}"; do
      grep -qxF "$heading" "$dir/TOOL.md" || problem "TOOL.md is missing '$heading'"
    done
  else
    problem "missing TOOL.md"
  fi

  grep -q "^- \`$name\`: " CATALOGUE.md || problem "not listed in CATALOGUE.md"
done

if [[ $status -eq 0 ]]; then
  echo "all tools look complete"
fi
exit $status

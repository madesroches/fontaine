#!/usr/bin/env bash
# Fails when the nextest `build-examples` setup script still compiles anything after the
# workspace test build, i.e. when its feature resolution drifts from `cargo test --no-run`.
# Run from rust/ after `cargo test --no-run`. Uses grep, not jq, so it runs under Git Bash.
set -euo pipefail

config=.config/nextest.toml
lines=$(awk '/^\[scripts\.setup\.build-examples\]/ {in_section = 1; next}
             /^\[/ {in_section = 0}
             in_section && /^command[[:space:]]*=/ {print}' "$config")
if [ -z "$lines" ] || [ "$(printf '%s\n' "$lines" | wc -l)" -ne 1 ]; then
  echo "expected exactly one command line in [scripts.setup.build-examples] of $config" >&2
  exit 1
fi
command=$(printf '%s\n' "$lines" | sed -E 's/^command[[:space:]]*=[[:space:]]*"(.*)"[[:space:]]*$/\1/')
case "$command" in
  cargo\ *) ;;
  *) echo "unexpected build-examples command: $command" >&2; exit 1 ;;
esac

echo "running: $command --message-format=json"
out=$(mktemp)
trap 'rm -f "$out"' EXIT
# The command is a plain word list from our own config, so word splitting is intended.
# shellcheck disable=SC2086
$command --message-format=json >"$out"

stale=$(grep '"reason":"compiler-artifact"' "$out" | grep '"fresh":false' || true)
if [ -n "$stale" ]; then
  echo "the build-examples setup script recompiled these crates after the workspace test build:" >&2
  printf '%s\n' "$stale" | sed -E 's/.*"package_id":"([^"]*)".*/  \1/' | sort -u >&2
  exit 1
fi
echo "all example build artifacts are fresh"

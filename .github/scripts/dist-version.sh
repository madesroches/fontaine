#!/usr/bin/env bash
# Prints the cargo-dist version pinned in rust/Cargo.toml (or in the manifest given as $1), the one
# place the dist version is written. Fails unless exactly one line sets it to X.Y.Z.
# Reads the manifest with sed, not `cargo metadata`, so no caller needs the pinned toolchain first.
set -euo pipefail

manifest="${1:-$(dirname "$0")/../../rust/Cargo.toml}"
# The trailing [[:space:]]* tolerates the CR of a CRLF checkout.
found="$(sed -n 's/^cargo-dist-version = "\([^"]*\)"[[:space:]]*$/\1/p' "$manifest")"
if [ -z "$found" ] || [ "$(printf '%s\n' "$found" | wc -l)" -ne 1 ]; then
  echo "dist-version.sh: expected exactly one cargo-dist-version line in $manifest" >&2
  exit 1
fi
if ! [[ "$found" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "dist-version.sh: cargo-dist-version '$found' in $manifest is not X.Y.Z" >&2
  exit 1
fi
printf '%s\n' "$found"

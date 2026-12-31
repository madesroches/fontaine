#!/usr/bin/env bash
# Bumps the workspace to the next minor version once a release has shipped, so `main` carries the
# version it is going to become. It only edits files; the commit, the push and the pull request
# stay in .github/workflows/release-bump.yml.
#
#   release-bump.sh X.Y.Z     (run from the repo root; X.Y.Z is the released version)
#
# Prints the new version and exits 0 when the bump was made, exits 1 printing nothing when the
# workspace version is not the released X.Y.Z (a re-run, or a maintainer who already moved `main`
# ahead), and 2 on a usage or manifest error.
set -euo pipefail

die() { echo "release-bump.sh: $*" >&2; exit 2; }

released="${1:-}"
[[ "$released" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "usage: release-bump.sh X.Y.Z"

manifest=rust/Cargo.toml
terminal=docs/terminal.md
scripts="$(cd "$(dirname "$0")" && pwd)"

current="$(sed -n '/^\[workspace\.package\][[:space:]]*$/,/^\[/{s/^version = "\([^"]*\)"[[:space:]]*$/\1/p}' "$manifest")"
if [ -z "$current" ] || [ "$(printf '%s\n' "$current" | wc -l)" -ne 1 ]; then
  die "expected exactly one [workspace.package] version line in $manifest"
fi
if ! [[ "$current" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  die "workspace version '$current' in $manifest is not X.Y.Z"
fi

if [ "$current" != "$released" ]; then
  echo "release-bump.sh: workspace version is $current, not the released $released" >&2
  exit 1
fi

# The welcome-screen row is checked before any edit so a failure leaves the tree untouched.
[ -f "$terminal" ] || die "$terminal is missing"
rows="$(grep -cE '^\| `Fontaine [0-9]+\.[0-9]+\.[0-9]+\.' "$terminal" || true)"
[ "$rows" -eq 1 ] || die "expected exactly one 'Fontaine X.Y.Z.' welcome-screen row in $terminal, found $rows"

IFS=. read -r major minor _ <<<"$released"
next="$major.$((10#$minor + 1)).0"

sed -i '/^\[workspace\.package\][[:space:]]*$/,/^\[/s/^version = "[^"]*"/version = "'"$next"'"/' "$manifest"
(cd rust && cargo update --workspace)
sed -i -E 's/^(\| `Fontaine )[0-9]+\.[0-9]+\.[0-9]+\./\1'"$next"'./' "$terminal"

# A bumped tree must not read as a release, or the push that lands it would tag it.
rc=0
"$scripts/release-version.sh" --repo-root . >/dev/null || rc=$?
[ "$rc" -eq 1 ] || die "release-version.sh exited $rc on the bumped tree, expected 1 (not a release)"

printf '%s\n' "$next"

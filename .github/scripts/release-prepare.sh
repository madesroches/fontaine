#!/usr/bin/env bash
# Prepares the release PR's edits: the workspace version, Cargo.lock, the changelog heading and the
# `fontaine-sdk` requirement in docs/embedding.md. It only edits files; committing, pushing and
# opening the PR stay in the normal PR flow.
#
#   release-prepare.sh X.Y.Z [YYYY-MM-DD]     (run from the repo root; date defaults to today, UTC)
set -euo pipefail

die() { echo "release-prepare.sh: $*" >&2; exit 1; }

version="${1:-}"
date="${2:-$(date -u +%F)}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "usage: release-prepare.sh X.Y.Z [YYYY-MM-DD]"
[[ "$date" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] || die "date '$date' is not YYYY-MM-DD"

manifest=rust/Cargo.toml
changelog=CHANGELOG.md
embedding=docs/embedding.md
scripts="$(cd "$(dirname "$0")" && pwd)"

latest="$(git tag --list 'v*' --sort=-v:refname | head -n 1)"
if [ -n "$latest" ]; then
  latest="${latest#v}"
  latest="${latest%%[-+]*}"
  top="$(printf '%s\n%s\n' "$latest" "$version" | sort -V | tail -n 1)"
  if [ "$top" != "$version" ] || [ "$latest" = "$version" ]; then
    die "$version is not above the latest tag v$latest"
  fi
fi

escaped="${version//./\\.}"
if grep -Eq "^## \[$escaped\]" "$changelog"; then
  die "$changelog already has a section for $version"
fi
if [ "$(grep -c '^## \[Unreleased\][[:space:]]*$' "$changelog")" -ne 1 ]; then
  die "$changelog needs exactly one '## [Unreleased]' heading"
fi
unreleased_body="$(sed -n '/^## \[Unreleased\][[:space:]]*$/,/^## \[/{/^## \[/d;p}' "$changelog")"
if ! printf '%s\n' "$unreleased_body" | grep -q '[^[:space:]]'; then
  die "the '## [Unreleased]' section of $changelog is empty"
fi

# The sdk requirement is checked before any edit so a failure leaves the tree untouched.
sdk_lines="$(grep -c '^fontaine-sdk = "[0-9]*\.[0-9]*"[[:space:]]*$' "$embedding" || true)"
[ "$sdk_lines" -eq 1 ] || die "expected exactly one 'fontaine-sdk = \"X.Y\"' line in $embedding, found $sdk_lines"

current="$(sed -n '/^\[workspace\.package\][[:space:]]*$/,/^\[/{s/^version = "\([^"]*\)"[[:space:]]*$/\1/p}' "$manifest")"
[ -n "$current" ] && [ "$(printf '%s\n' "$current" | wc -l)" -eq 1 ] \
  || die "expected exactly one [workspace.package] version line in $manifest"
if [ "$current" != "$version" ]; then
  sed -i '/^\[workspace\.package\][[:space:]]*$/,/^\[/s/^version = "[^"]*"/version = "'"$version"'"/' "$manifest"
  (cd rust && cargo update --workspace)
fi

sed -i "s/^## \[Unreleased\][[:space:]]*\$/## [Unreleased]\n\n## [$version] - $date/" "$changelog"

minor="${version%.*}"
sed -i 's/^fontaine-sdk = "[0-9]*\.[0-9]*"/fontaine-sdk = "'"$minor"'"/' "$embedding"

printed="$("$scripts/release-version.sh" --repo-root .)" || die "the edited tree is not a release"
[ "$printed" = "$version" ] || die "release-version.sh printed '$printed', expected $version"
echo "prepared $version ($date)"

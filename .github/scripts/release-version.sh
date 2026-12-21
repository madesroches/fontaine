#!/usr/bin/env bash
# The release-PR rule, shared by the Release workflow's PR check and the tagger: a checkout is a
# release when CHANGELOG.md has "## [X.Y.Z] - YYYY-MM-DD" for the workspace version X.Y.Z.
#
#   release-version.sh [--repo-root DIR] [--base-root DIR]
#
# Prints X.Y.Z and exits 0 for a release. With --base-root DIR it also requires that DIR (the
# base, evaluated by this script, which the base may predate) is not already a release of the same
# version; any failure on the base counts as "not a release".
# Exits 1, printing nothing, when the checkout is not a release (or the base prints the same
# version), and 2 when its manifest has no or several workspace versions, or one that is not X.Y.Z.
# Read with sed, like dist-version.sh, so no caller needs the toolchain.
set -euo pipefail

repo_root="$(dirname "$0")/../.."
base_root=""
while [ $# -gt 0 ]; do
  case "$1" in
    --repo-root) repo_root="${2:?--repo-root needs a directory}"; shift 2 ;;
    --base-root) base_root="${2:?--base-root needs a directory}"; shift 2 ;;
    *) echo "release-version.sh: unknown argument '$1'" >&2; exit 2 ;;
  esac
done

manifest="$repo_root/rust/Cargo.toml"
# Only the [workspace.package] table: a crate's or a dependency's `version` is not the release's.
# The trailing [[:space:]]* tolerates the CR of a CRLF checkout.
found="$(sed -n '/^\[workspace\.package\][[:space:]]*$/,/^\[/{s/^version = "\([^"]*\)"[[:space:]]*$/\1/p}' "$manifest")"
if [ -z "$found" ] || [ "$(printf '%s\n' "$found" | wc -l)" -ne 1 ]; then
  echo "release-version.sh: expected exactly one [workspace.package] version line in $manifest" >&2
  exit 2
fi
if ! [[ "$found" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "release-version.sh: workspace version '$found' in $manifest is not X.Y.Z" >&2
  exit 2
fi

escaped="${found//./\\.}"
if ! grep -Eq "^## \[$escaped\] - [0-9]{4}-[0-9]{2}-[0-9]{2}[[:space:]]*\$" "$repo_root/CHANGELOG.md"; then
  exit 1
fi

if [ -n "$base_root" ]; then
  base_version=""
  base_version="$("$0" --repo-root "$base_root" 2>/dev/null)" || base_version=""
  if [ "$base_version" = "$found" ]; then
    exit 1
  fi
fi

printf '%s\n' "$found"

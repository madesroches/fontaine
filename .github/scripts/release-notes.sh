#!/usr/bin/env bash
# Usage: release-notes.sh <dist-manifest.json> <out file> <tag> <repo>
# Writes the GitHub release body from dist's manifest. The body is read from the file, never
# passed through an environment variable: one variable is capped at 128 KiB by Linux, and a
# release's changelog section can be larger. GitHub caps a release body at 125000 characters, so
# a longer one is replaced by a link to the changelog at the tag, followed by dist's install
# section, which users need on the release page.
set -euo pipefail

if [ "$#" -ne 4 ]; then
  echo "usage: $0 <dist-manifest.json> <out file> <tag> <repo>" >&2
  exit 2
fi
manifest="$1"
out="$2"
tag="$3"
repo="$4"
limit=125000

fail() {
  echo "release-notes: $*" >&2
  exit 1
}

[ -f "$manifest" ] || fail "'$manifest' is not a file"
jq -e '.announcement_github_body | type == "string"' "$manifest" >/dev/null \
  || fail "$manifest has no announcement_github_body"

# jq's length counts code points, as GitHub's limit does.
if [ "$(jq '.announcement_github_body | length' "$manifest")" -le "$limit" ]; then
  jq -j '.announcement_github_body' "$manifest" > "$out"
  exit 0
fi

link="https://github.com/$repo/blob/$tag/CHANGELOG.md"
# A regex, not index/slice: jq 1.6 (the runner's) returns byte offsets from index but slices
# strings by code point. The greedy prefix picks dist's section, the last such heading.
jq -j --arg link "$link" '
  .announcement_github_body
  | (capture("(?s)^.*\n(?<install>## Install [^\n]*\n.*)$") // error("no install section in announcement_github_body")).install
  | "## Release Notes\n\nThe notes for this release are too long for a GitHub release; see [CHANGELOG.md](\($link)).\n\n" + .
' "$manifest" > "$out"

[ "$(jq -Rs 'length' "$out")" -le "$limit" ] || fail "the shortened notes are still over $limit characters"

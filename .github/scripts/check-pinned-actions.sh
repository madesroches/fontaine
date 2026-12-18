#!/usr/bin/env bash
# Fails when a `uses:` is not a local or docker reference and lacks a 40-hex SHA. With no argument it
# scans the workflows and the local composite actions (which can themselves use third-party
# actions); with one, it scans the workflow-style files in that directory.
set -euo pipefail

shopt -s nullglob
if [ $# -ge 1 ]; then
  files=("$1"/*.yml "$1"/*.yaml)
else
  root="$(dirname "$0")/.."
  files=("$root"/workflows/*.yml "$root"/workflows/*.yaml "$root"/actions/*/action.yml "$root"/actions/*/action.yaml)
fi
status=0
for file in "${files[@]}"; do
  n=0
  while IFS= read -r line || [[ -n $line ]]; do
    n=$((n + 1))
    trimmed="${line#"${line%%[![:space:]]*}"}"
    trimmed="${trimmed#-}"
    trimmed="${trimmed#"${trimmed%%[![:space:]]*}"}"
    case "$trimmed" in
      uses:*) ;;
      *) continue ;;
    esac
    ref="${trimmed#uses:}"
    ref="${ref#"${ref%%[![:space:]]*}"}"
    ref="${ref%%[[:space:]]*}"
    ref="${ref#[\"\']}"
    ref="${ref%[\"\']}"
    case "$ref" in
      ./* | docker://*) continue ;;
    esac
    sha="${ref##*@}"
    if [[ "$ref" != *@* || ! "$sha" =~ ^[0-9a-f]{40}$ ]]; then
      echo "$file:$n: action not pinned to a full commit SHA: $ref" >&2
      status=1
    fi
  done < "$file"
done
exit "$status"

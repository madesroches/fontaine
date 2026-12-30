#!/usr/bin/env bash
# Runs a command up to three times, 5 seconds apart. The dev stable-installer uploads use it: one
# transient GitHub API error would otherwise leave a stable installer URL 404ing until the next
# dev build.
set -euo pipefail

delay="${RETRY_DELAY_SECONDS:-5}"
for attempt in 1 2 3; do
  if "$@"; then
    exit 0
  fi
  if [ "$attempt" -lt 3 ]; then
    sleep "$delay"
  fi
done
exit 1

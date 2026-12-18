#!/usr/bin/env bash
# Installs the dist version pinned in rust/Cargo.toml. Retried as a whole: one transient error from
# GitHub Releases (the installer script or the archive it fetches) would otherwise turn a PR red.
# pipefail makes a failed `curl` a failed attempt rather than an empty script that `sh` accepts.
set -euo pipefail

version="$("$(dirname "$0")/dist-version.sh")"
for attempt in 1 2 3; do
  if curl --proto '=https' --tlsv1.2 --retry 3 --retry-all-errors -LsSf "https://github.com/axodotdev/cargo-dist/releases/download/v$version/cargo-dist-installer.sh" | sh; then
    exit 0
  fi
  if [ "$attempt" -lt 3 ]; then
    sleep 5
  fi
done
exit 1

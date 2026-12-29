#!/usr/bin/env bash
# Dependency watch: asks crates.io for each exact-pinned workspace crate's newest stable release and
# files or updates one tracking issue listing the pins with something newer. It is an alert that
# starts a deliberate upgrade, never a PR.
#
#   dep-updates.sh [--manifest PATH]
#
# PATH defaults to rust/Cargo.toml under the repository root. Exits 0 on success (whether or not
# anything is newer or an issue changed), 1 on a hard failure, and 2 on a bad invocation. Uses only
# awk, sed, jq, curl and gh, so no Rust toolchain is needed. DEP_WATCH_DELAY_SECONDS spaces the
# crates.io requests (default 1); GITHUB_REPOSITORY, when set, is passed to gh as --repo.
set -euo pipefail

manifest="$(dirname "$0")/../../rust/Cargo.toml"
while [ $# -gt 0 ]; do
  case "$1" in
    --manifest)
      [ $# -ge 2 ] || { echo "dep-updates.sh: --manifest needs a path" >&2; exit 2; }
      manifest="$2"
      shift 2
      ;;
    *)
      echo "usage: dep-updates.sh [--manifest PATH]" >&2
      exit 2
      ;;
  esac
done

fail() {
  echo "dep-updates.sh: $*" >&2
  exit 1
}

[ -f "$manifest" ] || fail "'$manifest' is not a file"

# Read the exact pins from [workspace.dependencies]. Entries are column-0 `name = ...` lines; a
# bare "=X.Y.Z" or an inline table's version = "=X.Y.Z" is an exact pin, anything else is skipped.
parsed="$(
  awk '
    BEGIN { in_deps = 0; count = 0; failed = 0 }
    function fail(msg) {
      print "dep-updates.sh: " msg > "/dev/stderr"
      failed = 1
      exit 1
    }
    {
      line = $0
      sub(/\r$/, "", line)
      if (line ~ /^\[workspace\.dependencies\.[^]]+\][[:space:]]*$/) {
        fail("sub-table " line " is not supported; pin dependencies in [workspace.dependencies]")
      }
      if (line ~ /^\[workspace\.dependencies\][[:space:]]*$/) { in_deps = 1; next }
      if (in_deps && line ~ /^\[/) { exit 0 }
      if (!in_deps) next
      if (line !~ /^[A-Za-z0-9_-]+[[:space:]]*=/) next
      match(line, /^[A-Za-z0-9_-]+/)
      name = substr(line, RSTART, RLENGTH)
      rest = line
      sub(/^[A-Za-z0-9_-]+[[:space:]]*=[[:space:]]*/, "", rest)
      version = ""
      if (substr(rest, 1, 1) == "\"") {
        if (!match(rest, /^"[^"]*"/)) fail("malformed entry for " name)
        version = substr(rest, RSTART + 1, RLENGTH - 2)
      } else if (substr(rest, 1, 1) == "{") {
        if (match(rest, /(^|[[:space:],{])version[[:space:]]*=[[:space:]]*"[^"]*"/)) {
          attr = substr(rest, RSTART, RLENGTH)
          match(attr, /"[^"]*"/)
          version = substr(attr, RSTART + 1, RLENGTH - 2)
        }
      }
      if (version == "") next
      if (substr(version, 1, 1) != "=") next
      if (version !~ /^=[0-9]+\.[0-9]+\.[0-9]+$/) {
        fail("exact pin for " name " is not =X.Y.Z: " version)
      }
      if (name in seen) fail("duplicate crate name " name)
      seen[name] = 1
      count++
      print name " " substr(version, 2)
    }
    END {
      if (!failed && count == 0) {
        print "dep-updates.sh: no exact pins found in [workspace.dependencies]" > "/dev/stderr"
        exit 1
      }
    }
  ' "$manifest"
)" || exit 1

pin_crates=()
pin_versions=()
while read -r crate version; do
  [ -n "$crate" ] || continue
  pin_crates+=("$crate")
  pin_versions+=("$version")
done <<< "$parsed"

[ "${#pin_crates[@]}" -gt 0 ] || fail "no exact pins found in $manifest"

# The watch list: core crates and their group, one `crate group` per line. Every other exact pin is
# reported under "Other exact pins"; widening or narrowing this list is a one-line edit per crate.
watch_list=(
  "rig-core agent"
  "rig-agent agent"
  "rig-tools agent"
  "rig-memory agent"
  "rig-rmcp agent"
  "rig-reqwest agent"
  "rig-cassette agent"
  "rmcp agent"
  "agent-client-protocol-schema agent"
  "agent-client-protocol agent"
  "rune shell"
  "gix shell"
  "brush-parser shell"
  "candle-core scanner"
  "candle-nn scanner"
  "candle-transformers scanner"
  "tokenizers scanner"
  "iroh tls"
  "reqwest tls"
  "rustls tls"
  "tokio-rustls tls"
  "webpki-root-certs tls"
  "rcgen tls"
  "sha2 integrity"
  "serde_jcs integrity"
  "minisign-verify integrity"
  "tar integrity"
  "zip integrity"
  "lzma-rs integrity"
  "ratatui tui"
  "crossterm tui"
)

watch_group() {
  local crate="$1" entry
  for entry in "${watch_list[@]}"; do
    if [ "${entry% *}" = "$crate" ]; then
      printf '%s\n' "${entry##* }"
      return 0
    fi
  done
  return 1
}

for entry in "${watch_list[@]}"; do
  wcrate="${entry% *}"
  found=0
  for crate in "${pin_crates[@]}"; do
    if [ "$crate" = "$wcrate" ]; then
      found=1
      break
    fi
  done
  [ "$found" -eq 1 ] || fail "watch-list crate '$wcrate' is no longer an exact pin in $manifest"
done

group_rank() {
  case "$1" in
    agent) printf '1\n' ;;
    shell) printf '2\n' ;;
    scanner) printf '3\n' ;;
    tls) printf '4\n' ;;
    integrity) printf '5\n' ;;
    tui) printf '6\n' ;;
    *) printf '99\n' ;;
  esac
}

tmpdir="$(mktemp -d)" || fail "cannot create a temporary directory"
trap 'rm -rf "$tmpdir"' EXIT

raw_core="$tmpdir/raw_core"
raw_other="$tmpdir/raw_other"
core_rows="$tmpdir/core_rows"
other_rows="$tmpdir/other_rows"
: > "$raw_core"
: > "$raw_other"

new_core=()
new_other=()
delay="${DEP_WATCH_DELAY_SECONDS:-1}"

for i in "${!pin_crates[@]}"; do
  crate="${pin_crates[$i]}"
  pinned="${pin_versions[$i]}"
  if [ "$i" -gt 0 ]; then
    sleep "$delay"
  fi

  url="https://crates.io/api/v1/crates/$crate"
  if ! response="$(curl --proto '=https' --tlsv1.2 --retry 3 --retry-all-errors -fsSL \
    -H "User-Agent: fontaine-dependency-watch (https://github.com/madesroches/fontaine)" \
    "$url")"; then
    fail "crates.io request failed for $crate"
  fi

  if ! result="$(jq -r '
    [ .versions[]
      | select(.yanked != true)
      | . as $v
      | ($v.num | split("+")[0]) as $norm
      | select($norm | contains("-") | not)
      | {
          norm: $norm,
          num: $v.num,
          date: (($v.created_at // "")[0:10]),
          key: ($norm | split(".") | map(tonumber))
        }
    ] as $stable
    | if ($stable | length) == 0 then "ERR:no-stable"
      else
        ($stable | max_by(.key)) as $latest
        | ((.crate.max_stable_version // "") | split("+")[0]) as $maxnorm
        | if $latest.norm != $maxnorm then "ERR:max-mismatch"
          else "OK\t\($latest.norm)\t\($latest.num)\t\($latest.date)"
          end
      end
  ' <<<"$response")"; then
    fail "crates.io response for $crate is not valid JSON or has an unusable version"
  fi

  IFS=$'\t' read -r status norm latest_num released <<< "$result"
  case "$status" in
    OK) ;;
    ERR:no-stable) fail "$crate: crates.io response has no non-yanked stable version" ;;
    ERR:max-mismatch) fail "$crate: newest stable version disagrees with crate.max_stable_version" ;;
    *) fail "$crate: unexpected crates.io response" ;;
  esac

  IFS=. read -r p_major p_minor p_patch <<< "$pinned"
  IFS=. read -r l_major l_minor l_patch <<< "$norm"
  if (( 10#$l_major > 10#$p_major )) \
    || (( 10#$l_major == 10#$p_major && 10#$l_minor > 10#$p_minor )) \
    || (( 10#$l_major == 10#$p_major && 10#$l_minor == 10#$p_minor && 10#$l_patch > 10#$p_patch )); then
    if (( 10#$l_major != 10#$p_major )); then
      bump=major
    elif (( 10#$l_minor != 10#$p_minor )); then
      bump=minor
    else
      bump=patch
    fi
    if group="$(watch_group "$crate")"; then
      new_core+=("$crate|$group|$pinned|$latest_num|$bump|$released")
      printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
        "$(group_rank "$group")" "$crate" "$group" "$pinned" "$latest_num" "$bump" "$released" >> "$raw_core"
    else
      new_other+=("$crate|$pinned|$latest_num|$bump|$released")
      printf '%s\t%s\t%s\t%s\t%s\t%s\n' \
        "$crate" "$pinned" "$latest_num" "$bump" "$released" >> "$raw_other"
    fi
  fi
done

LC_ALL=C sort -t $'\t' -k1,1n -k2,2 "$raw_core" > "$core_rows"
LC_ALL=C sort -t $'\t' -k1,1 "$raw_other" > "$other_rows"

core_marker=""
if [ -s "$core_rows" ]; then
  while IFS=$'\t' read -r _ crate _; do
    [ -n "$core_marker" ] && core_marker+=","
    core_marker+="$crate"
  done < "$core_rows"
fi

today="$(date -u +%F)"
body="$tmpdir/body.md"
comment="$tmpdir/comment.md"

render_core() {
  if [ -s "$core_rows" ]; then
    printf '| crate | group | pinned | latest | bump | latest released |\n'
    printf '|---|---|---|---|---|---|\n'
    while IFS=$'\t' read -r _ crate group pinned latest bump released; do
      printf '| %s | %s | %s | %s | %s | %s |\n' \
        "$crate" "$group" "$pinned" "$latest" "$bump" "$released"
    done < "$core_rows"
  else
    printf 'No core crate has a newer release.\n'
  fi
}

render_other() {
  if [ -s "$other_rows" ]; then
    printf '| crate | pinned | latest | bump | latest released |\n'
    printf '|---|---|---|---|---|\n'
    while IFS=$'\t' read -r crate pinned latest bump released; do
      printf '| %s | %s | %s | %s | %s |\n' \
        "$crate" "$pinned" "$latest" "$bump" "$released"
    done < "$other_rows"
  else
    printf 'No other exact pin has a newer release.\n'
  fi
}

{
  printf '<!-- dep-watch core=%s -->\n' "$core_marker"
  printf '_Checked %s by the Dependency watch workflow (`.github/workflows/deps.yml`, `.github/scripts/dep-updates.sh`)._\n' "$today"
  printf '\n## Core crates\n\n'
  render_core
  printf '\n## Coupling notes\n\n'
  printf -- '- The seven `rig-*` crates move as one version; a rig bump touching the agent loop needs the cassettes re-recorded with live provider keys (`RIG_PROVIDER_TEST_MODE=record cargo test -p fontaine --test cassettes`, a human step).\n'
  printf -- '- `agent-client-protocol` and `agent-client-protocol-schema` move together.\n'
  printf -- '- `candle-*` and `tokenizers` move together for the pg2 scanner.\n'
  printf -- '- `rustls`, `tokio-rustls`, `rcgen` and `webpki-root-certs` are one TLS set.\n'
  printf '\n## Other exact pins\n\n'
  render_other
} > "$body"

cat "$body"

title="Dependency upgrades available"
run_gh() {
  if [ -n "${GITHUB_REPOSITORY:-}" ]; then
    gh "$@" --repo "$GITHUB_REPOSITORY"
  else
    gh "$@"
  fi
}

if ! issues="$(run_gh issue list --state open \
  --search 'in:title "Dependency upgrades available"' \
  --json number,title,body --limit 50)"; then
  fail "gh issue list failed"
fi

if ! issue_json="$(jq -c --arg title "$title" \
  '[.[] | select(.title == $title)][0] // empty' <<<"$issues")"; then
  fail "gh issue list returned invalid JSON"
fi

issue_num=""
if [ -n "$issue_json" ]; then
  issue_num="$(jq -r '.number // empty' <<< "$issue_json")"
fi
if [ -z "$issue_num" ]; then
  if [ "${#new_core[@]}" -eq 0 ] && [ "${#new_other[@]}" -eq 0 ]; then
    exit 0
  fi
  run_gh issue create --title "$title" --label dependencies --body-file "$body" \
    || fail "gh issue create failed"
  exit 0
fi

if ! issue_body="$(jq -r '.body // ""' <<< "$issue_json")"; then
  fail "gh issue list returned an issue without readable body"
fi
prev_core="$(printf '%s\n' "$issue_body" \
  | sed -n 's/^<!-- dep-watch core=\(.*\) -->$/\1/p' | head -n 1)"
printf '%s\n' "$prev_core" | tr ',' '\n' | sed '/^$/d' | LC_ALL=C sort > "$tmpdir/prev_core"
printf '%s\n' "$core_marker" | tr ',' '\n' | sed '/^$/d' | LC_ALL=C sort > "$tmpdir/new_core"
added="$(comm -13 "$tmpdir/prev_core" "$tmpdir/new_core")"
dropped="$(comm -23 "$tmpdir/prev_core" "$tmpdir/new_core")"

run_gh issue edit "$issue_num" --body-file "$body" || fail "gh issue edit failed"

if [ -n "$added" ] || [ -n "$dropped" ]; then
  list_or_none() {
    local list="$1" line first=1 out=""
    if [ -z "$list" ]; then
      printf 'none'
      return
    fi
    while IFS= read -r line; do
      [ -n "$line" ] || continue
      if [ "$first" -eq 1 ]; then
        out="\`$line\`"
        first=0
      else
        out+=", \`$line\`"
      fi
    done <<< "$list"
    printf '%s' "$out"
  }

  {
    printf 'Core crate watch set changed.\n\n'
    printf 'Added: %s\n' "$(list_or_none "$added")"
    printf 'Dropped: %s\n' "$(list_or_none "$dropped")"
    printf '\n## Core crates\n\n'
    render_core
  } > "$comment"
  run_gh issue comment "$issue_num" --body-file "$comment" || fail "gh issue comment failed"
fi

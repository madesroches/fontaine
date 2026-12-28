# WSL Docker Web Search Docs Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1056

## Overview

Document how to run the `websearch` tool's SearXNG instance through a container runtime
installed inside WSL on Windows. `docs/tools.md` says a configured `[websearch] command` is
started on search and stopped with the session, but it does not say what that means on Windows,
where docker usually lives inside a WSL distro, and where the stop is a kill that leaves the
container holding its published port. Three gaps to close, all documentation: the WSL launch
recipe, the settings file and its WSL-visible path, and the Windows stop's consequence for a
container.

No code, behavior or message changes: every claim the docs will make is already true of the
code (`procgroup.rs`, `child_env.rs`, `websearch.rs`, `managed_search.rs`).

## Current State

`docs/tools.md`:

- **Default search** (lines 519-556) says the default backend needs `docker` (or else `podman`)
  found on Fontaine's own `PATH`, and that without a container runtime Fontaine warns once at
  startup that web search is unavailable (`core/agent.rs:401`, the message the user sees on a
  Windows machine whose docker is only inside WSL). It does not say that a runtime installed
  only inside WSL is never found.
- **Your own SearXNG** (lines 558-580) gives a `docker run` `command` example and says the
  instance "is stopped when the session ends: ... SIGTERM to the group, and a background task
  sends SIGKILL if it has not exited after 10 seconds (on Windows it is killed)", that a
  `docker run` forwards SIGTERM so `--rm` removes the container, that a session killed by a
  signal can leave the process and the container running, and ends with "give the instance a
  `settings.yml` with `json` under `search.formats`". It does not mention settings paths under
  WSL, and "(on Windows it is killed)" understates the consequence: `procgroup::terminate` is a
  no-op on Windows, so a stop that awaits `settle` (the TUI exit) reaches `force_kill` →
  `taskkill /T /F` on the tree (`rust/fontaine-sdk/src/procgroup.rs:13-20, 30-60, 229-242`),
  while a headless `-p` run drops the child at exit and only `kill_on_drop` terminates it; the
  `docker run` client never forwards a SIGTERM, and the container outlives it with `--rm` not
  removing it.

`docs/configuration.md`:

- The `[websearch]` `command` row (line 627) repeats the stop semantics in one long line and
  links nothing about Windows or WSL.

The minimal child environment a `command` gets is `tools::child_env::base_env`
(`rust/fontaine-sdk/src/tools/child_env.rs:3-30`): `PATH`, `SYSTEMROOT`, `SYSTEMDRIVE`,
`COMSPEC`, `PATHEXT`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `PROGRAMFILES`, `PROGRAMDATA`,
`WINDIR`, `HOME`, `USER`, `TMP`/`TEMP`, and locale variables, with no `[env]` and no other
parent variables (`docs/configuration.md:1452`). That set includes what `wsl.exe` needs.

## Design

Documentation only, in two pages, with the detail in one place:

- `docs/tools.md` **"Your own SearXNG"** owns the detail: a short WSL subsection after the
  existing `docker run` example, plus a corrected statement of the Windows stop in the existing
  paragraph.
- `docs/tools.md` **"Default search"** gains one sentence: `docker`/`podman` must be on
  Fontaine's own `PATH`, so on Windows a runtime installed only inside WSL is not found and the
  startup warning fires even though docker runs inside the distro; point at the WSL recipe under
  "Your own SearXNG".
- `docs/configuration.md` `[websearch]` `command` row: keep it short, state the Windows stop as
  a kill and link to the tools.md section that explains what a container command must then do.

The WSL subsection states, in this order:

1. The configuration, as one TOML block: `backend = "searxng"`, `base_url =
   "http://127.0.0.1:8080"`, and `command = ["wsl.exe", "-d", "<distro>", "-e", "sh", "-c",
   "docker rm -f fontaine-wsl-searxng >/dev/null 2>&1; exec docker run --rm --name
   fontaine-wsl-searxng -p 127.0.0.1:8080:8080 -v /mnt/c/<data dir>/searxng/settings.yml:/etc/searxng/settings.yml:ro
   docker.io/searxng/searxng:latest"]` — one TOML line per array element so it stays readable,
   `<distro>` and the data directory placeholders named in the surrounding text.
2. The minimal child environment is enough for `wsl.exe`: the variables listed above are what it
   needs, and `[env]` is not passed to it (already stated at `configuration.md:1452`; tools.md
   points there rather than repeating the list).
3. A port published on `127.0.0.1` inside the distro is reachable from Windows at the same
   address by WSL's localhost forwarding, so `base_url = "http://127.0.0.1:8080"` needs no port
   proxy.
4. The settings file: give the instance a `settings.yml` with `json` under `search.formats`.
   Nothing writes one for a configured `command`; only the managed default search writes
   `<data dir>/searxng/settings.yml`. Every argument of `command` is read by the program inside
   WSL, so the bind-mount source must be the WSL view of the file (`/mnt/c/...`), not the
   Windows path, which names no file inside the distro.
5. The Windows stop: on Windows Fontaine cannot signal a process group, so it kills the process
   itself and a `docker run` client never forwards a SIGTERM: the container always outlives the
   session, `--rm` does not remove it, and it keeps the published port. How much is killed
   depends on how the session ends: the interactive UI's final exit kills the process tree
   about a second in, inside the exit's two-second budget; a `/resume` or `/branch` switch to
   another session kills it ten seconds after the switch; a headless `-p` run kills only the
   process Fontaine spawned (`wsl.exe`), leaving whatever it started running. The next
   session's `docker run -p 127.0.0.1:8080:8080` fails with "port is already allocated" while
   the leftover holds the port, but the search still succeeds: Fontaine checks `base_url` right
   after starting the command, and the leftover answers that check before the failing client
   exits. Later searches restart the failing command the same way, and the leftover is never
   cleaned up; a leftover that stops answering makes the search fail with the command's
   stderr. So a `command` that starts a container on Windows must be re-runnable over the
   previous session's leftover, which is what the `docker rm -f` at the start of the launch
   script above is for. The cost of that: two sessions at once keep displacing each other —
   each one's `docker rm -f` removes the other's container, whose client then exits, so that
   session's next search restarts the whole command, and alternating searches mean a restart,
   with its wait for `base_url` to answer (up to `startup_timeout_secs`), on every search.

The existing "Your own SearXNG" paragraph is edited, not duplicated: its stop sentence becomes
the Unix behavior plus a pointer to the WSL subsection for Windows, so the SIGTERM/`--rm`
sentence no longer implies the container stops on Windows.

## Implementation Steps

1. `docs/tools.md`, **Default search**: after the sentence naming `docker`/`podman` on Fontaine's
   own `PATH`, add that a runtime installed only inside WSL on Windows is not found (so the
   startup warning fires although docker runs in the distro), with a link to the WSL subsection
   under [Your own SearXNG](#your-own-searxng).
2. `docs/tools.md`, **Your own SearXNG**:
   - Reword the stop sentence of the `command` paragraph to state the stop on each way a Unix
     session ends: the interactive UI's final exit sends SIGTERM to the group and a SIGKILL
     about a second later, inside the exit's two-second budget; a `/resume` or `/branch` switch
     to another session sends SIGTERM and then a SIGKILL ten seconds later; a headless `-p` run
     sends SIGTERM to the group only, with nothing left to send the SIGKILL, and the process
     Fontaine spawned is killed as the session is torn down. `docker run` forwards the SIGTERM
     to its container, so `--rm` removes it wherever the signal reaches it; on Windows the stop
     is a kill, so a `command` that starts a container leaves it running — see the WSL
     subsection.
   - Reword the sentence after it, which refers back to the 10-second grace, so the figure and
     its claim match: stopping never blocks the session, so a command that ignores SIGTERM is
     not waited for — on a `-p` run the session exits on the SIGTERM alone and the rest of the
     process group keeps running, on a `/resume` or `/branch` switch the group is killed ten
     seconds later, and on the interactive exit about a second in.
   - Keep the settings-file sentence and have it point into the new subsection for a
     WSL-hosted instance.
   - Add the subsection `#### WSL on Windows` with the five items from Design, written as
     user-facing prose: the identifiers in Design 5 are the plan's own notes, not text for the
     page.
3. `docs/configuration.md`, `[websearch]` `command` row: correct the stop to the session-end
   behavior on each path (SIGTERM to the group then a SIGKILL about a second later on the
   interactive UI's final exit, ten seconds later on a `/resume` or `/branch` switch, SIGTERM
   alone on a headless `-p` run; a kill of the process tree on Windows), note that a kill leaves
   a container the command started running, and link to `tools.md#your-own-searxng`; do not
   duplicate the recipe there.
4. Check the whole edited pages for contradictions with "Default search" (which says the managed
   container is left running by design) and with `docs/configuration.md:1452` (the `[env]`
   exclusion), so the two pages state the same behavior.

## Files to Modify

- `docs/tools.md`
- `docs/configuration.md`

## Trade-offs

Changing code (for example, detecting `wsl.exe` or stopping the container from Fontaine) is out
of scope: the issue asks for documentation, and the managed default search is deliberately fixed
in code.

## Documentation

No new page, so `docs/SUMMARY.md` and `docs/index.md` stay unchanged. The WSL section stays a
heading inside `docs/tools.md`, so the `#your-own-searxng` anchor that step 3 links to stays
stable.

## Testing Strategy

Documentation only; the claims come from the code read above, not from code that will change.

- `cargo test -p fontaine-sdk --test docs`: `every_toml_block_validates` checks every plain
  `toml` fence in `docs/*.md` against the settings schema (so the new TOML block's fence must
  be plain `toml` with no second word), `every_relative_link_resolves` checks the new relative
  links, and `no_placeholder_markers` scans for TODO/TBD.
- Build the docs site and run its link check:
  `.github/scripts/docs-site.sh <out dir>` from the repo root (needs `mdbook` and `lychee`); it
  fails on a broken internal anchor, which `docs.rs` does not check.
- `cargo fmt --check` / `cargo clippy` are unaffected; the PR's standard checks still run.

## Manual Verification

1. Read the WSL recipe against the issue's repro facts (the `wsl.exe -d <distro> -e sh -c` launch
   line, the `/mnt/c/...` bind-mount source, the `docker rm -f` re-run guard) and confirm each
   appears once and that the settings-path and two-session consequences are stated. Why manual:
   the correctness of prose is for a reader, and no test can check it.

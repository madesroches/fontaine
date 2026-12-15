# Fontaine Test Isolation Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/932

## Overview

Two gaps in how the `fontaine` package's integration tests are isolated. Two test files carry
their own copy of `Sandbox` that does not scrub the host environment, so their `fontaine` runs
inherit the host's telemetry endpoints and runtime directory. And the nextest setup script that
pre-builds the test helper examples only runs for `fontaine-tui`, so a `cargo nextest run -p
fontaine` (or `-p fontaine-sdk`) pays a nested `cargo build` per test process queued on cargo's
build-directory lock. This plan removes the two private `Sandbox` copies in `exit_code.rs` and
`debug_file.rs`, and makes the setup scripts cover every package whose tests call `example_bin`.

## Current State

### Sandbox copies

- `rust/fontaine/tests/common/mod.rs:649` — the shared `Sandbox`. Its `command()` sets
  `FONTAINE_CONFIG_DIR`, `FONTAINE_DATA_DIR`, points `XDG_RUNTIME_DIR`, `TMP` and `TEMP` at a
  sandbox `runtime` dir, and removes `FONTAINE_LOG`, `MICROMEGAS_TELEMETRY_URL` and
  `OTEL_EXPORTER_OTLP_ENDPOINT`. Per-test variables go through `set_env` / `remove_env`, applied
  after the removals (so `set_env("FONTAINE_LOG", ..)` wins). `run` is `async` and returns
  `common::Output { code, stdout: String, stderr: String }`. 42 test files already use
  `mod common;`.
- `rust/fontaine/tests/exit_code.rs:6` — a private synchronous `Sandbox` (work/config/data, sets
  the two `FONTAINE_*` dirs, removes only `FONTAINE_LOG`), returning `std::process::Output`.
  It also has its own `write` helper, identical to `common::write`.
- `rust/fontaine/tests/debug_file.rs:9` — the same copy, whose `run(args, log)` optionally sets
  `FONTAINE_LOG`.

Neither copy has a recorded reason to exist; they predate or ignore `common` (it compiles
fine in every other test binary, and `tokio`/`wiremock` are already dev-dependencies).

### nextest setup scripts

`rust/.config/nextest.toml`:

```toml
[scripts.setup.build-examples-tui]
command = "cargo build --profile test -p fontaine-tui --example touch_marker"

[scripts.setup.build-examples-fontaine]
command = "cargo build --profile test -p fontaine --example repo_mcp_server --example hook_marker --example fontaine_claude_cli_double"

[[profile.default.scripts]]
filter = 'package(fontaine-tui)'
setup = ["build-examples-tui", "build-examples-fontaine"]
```

`example_bin` callers, by package (from `grep 'example_bin("'`):

| test package    | examples spawned |
|-----------------|------------------|
| `fontaine-tui`  | `fontaine-tui`: `touch_marker`; `fontaine`: `repo_mcp_server`, `hook_marker`, `fontaine_claude_cli_double` |
| `fontaine`      | `fontaine`: `repo_mcp_server`, `hook_marker`, `fontaine_claude_cli_double`, `fontaine_fake_lsp`, `mcp_touch_marker`, `exiting_mcp_server` (29 call sites) |
| `fontaine-sdk`  | `fontaine-sdk`: `hook_double`, `claude_cli_double`, `mcp_header_helper`, `mcp_double`, `fake_lsp` |

So, beyond the issue's finding that no entry runs `build-examples-fontaine` for the `fontaine`
package, the script itself omits three `fontaine` examples, and the SDK (the issue's "also check")
has no script at all.

## Design

### 1. One Sandbox

Delete both private copies; `exit_code.rs` and `debug_file.rs` declare `mod common;` and use
`common::{Sandbox, write}`.

- Tests become `#[tokio::test] async fn` and call `s.run(&[..]).await`.
- `std::process::Output` uses map onto `common::Output`: `out.status.code()` → `out.code`,
  `String::from_utf8_lossy(&out.stderr)` / the local `stderr(&out)` helper → `out.stderr`,
  `String::from_utf8_lossy(&out.stdout)` (exit_code.rs
  `print_accepts_the_screen_reader_flag_and_prints_no_confirmation`) → `out.stdout`, and
  `out.stderr` is used directly, including in `debug_file.rs`'s `.lines().count()` assertion;
  `out.stdout.is_empty()` stays valid on the `String`.
- `debug_file.rs`'s `run(args, Some(log))` becomes `let mut s = Sandbox::new();
  s.set_env("FONTAINE_LOG", log);` before the run; `None` is the default (`common` already
  removes `FONTAINE_LOG`).
- `debug_file.rs`'s `fontaine_log_alone_writes_no_file_and_nothing_to_stderr` asserts the
  workspace dir stays empty. The shared sandbox puts `runtime` next to `work` (both under the
  temp root), not inside it, so the assertion is unaffected.

No change to `common` is needed.

### 2. nextest pre-build for every package that spawns examples

```toml
[scripts.setup.build-examples-tui]
command = "cargo build --profile test -p fontaine-tui --example touch_marker"

[scripts.setup.build-examples-fontaine]
command = "cargo build --profile test -p fontaine --example repo_mcp_server --example hook_marker --example fontaine_claude_cli_double --example fontaine_fake_lsp --example mcp_touch_marker --example exiting_mcp_server"

[scripts.setup.build-examples-sdk]
command = "cargo build --profile test -p fontaine-sdk --example hook_double --example claude_cli_double --example mcp_header_helper --example mcp_double --example fake_lsp"

[[profile.default.scripts]]
filter = 'package(fontaine-tui)'
setup = ["build-examples-tui", "build-examples-fontaine"]

[[profile.default.scripts]]
filter = 'package(fontaine)'
setup = ["build-examples-fontaine"]

[[profile.default.scripts]]
filter = 'package(fontaine-sdk)'
setup = ["build-examples-sdk"]
```

Each script stays single-package (see Decisions). nextest runs a setup script once per run even when several entries list it, so a
workspace run builds `build-examples-fontaine` once. `package(fontaine)` matches only the
`fontaine` package (nextest's `package()` matcher is an exact name match by default for
non-glob strings), not `fontaine-tui` or `fontaine-sdk`.

## Implementation Steps

1. `rust/fontaine/tests/exit_code.rs`: remove `Sandbox`, `write` and `stderr`; add `mod common;`
   and `use common::{Sandbox, write};`; convert each test to `#[tokio::test] async`, using
   `out.code` and `out.stderr`.
2. `rust/fontaine/tests/debug_file.rs`: remove `Sandbox`; add `mod common;` and
   `use common::Sandbox;`; convert each test to `#[tokio::test] async`; replace the `log`
   argument with `set_env("FONTAINE_LOG", ..)` on a `mut` sandbox.
3. `rust/.config/nextest.toml`: extend `build-examples-fontaine`, add `build-examples-sdk`, add
   the `package(fontaine)` and `package(fontaine-sdk)` entries.
4. Update the module doc of `rust/fontaine-testkit/src/lib.rs` (it names `-p fontaine-tui`
   and "two per-package setup scripts") and the matching paragraph of `tasks/design/testing.md`
   so both describe the scripts as covering `fontaine-tui`, `fontaine` and `fontaine-sdk`.

## Files to Modify

- `rust/fontaine/tests/exit_code.rs`
- `rust/fontaine/tests/debug_file.rs`
- `rust/.config/nextest.toml`
- `rust/fontaine-testkit/src/lib.rs` (doc comment only)
- `tasks/design/testing.md`

## Decisions

- `mod common;` rather than moving `Sandbox` into `fontaine-testkit`: the testkit would need the binary path passed in (`CARGO_BIN_EXE_fontaine` exists only in `fontaine`'s test targets) for no second consumer.
- Convert the two files to `#[tokio::test]` rather than adding a sync `run_blocking` to `common`: a second spawn path would duplicate the env setup being removed.
- Per-package setup scripts rather than one workspace build: a combined `-p a -p b` build unifies features and would miss the nested build's fingerprint (the rule in `nextest.toml`).
- Out of scope: the direct `env!("CARGO_BIN_EXE_fontaine")` spawns in `update_cmd.rs`, `update_auto.rs`, `update_windows.rs`, `claude_subscription.rs` (`--internal-claude-inventory`) and `acp.rs` (`AcpAgentConfig::new`) are not `Sandbox` copies; routing them through `Sandbox` is left to a follow-up issue.

## Documentation

No `docs/` page covers test infrastructure. `tasks/design/testing.md` and the testkit module
doc are the places that describe the setup scripts (step 4). `CHANGELOG.md` gets a line via the
PR step.

## Testing Strategy

- The converted tests in `exit_code.rs` and `debug_file.rs` must still pass, unchanged in what
  they assert: `cargo test -p fontaine --test exit_code --test debug_file`.
- No new automated test for the scrubbing itself: the fix is structural (one implementation),
  and asserting "a host variable is not inherited" would require mutating the test process's
  own environment, which is `unsafe` and racy under the threaded test harness.
- nextest configuration: `cargo nextest list -p fontaine` / `-p fontaine-sdk` must parse the
  config, and `cargo nextest run -p fontaine --test exit_code` shows the
  `build-examples-fontaine` setup script running (nextest prints `SETUP` lines). CI's
  workspace `cargo nextest run` exercises all three entries.
- Standard checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`.

## Open Questions

None.

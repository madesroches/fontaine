# Windows test thread stack for the guardian picker test plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1085

## Overview
`fontaine-tui::tui an_unavailable_pinned_guardian_offers_retry_another_or_manual` overflows the
stack on Windows: the test process aborts with `0xc00000fd`, nextest cancels the run, and the
whole `windows-latest` CI job fails. Give the test processes the same stack room the binary's own
thread has.

## Current State
- The test drives a turn on the test thread: `libtest` spawns each test on a std thread with the
  default 2 MiB stack, and `#[tokio::test(flavor = "multi_thread")]` polls the test body (and the
  `drive` future joined with it in `World::run_with`) on that thread.
- Debug builds poll session futures through nested async frames without optimization, and the
  chain `drive` → `ui::run` → turn → `run_turn` → turn `drive` → gate → guardian `adjudicate` →
  `structured::run` → provider → reqwest/TLS init reaches ~2.0 MiB there. It is intermittent
  (about 2 in 3 runs locally): when the turn lands on a tokio worker thread instead, the harness
  frames are absent and it fits.
- `rust/fontaine/src/main.rs` already answers the same problem for the program: it runs on a
  thread with `STACK_SIZE = 8 * 1024 * 1024` and says so in its comment. Nothing gives the test
  processes that stack; only an environment variable (`RUST_MIN_STACK`) does, and the workspace
  sets none.

## Design
Add `rust/.cargo/config.toml` with `[env] RUST_MIN_STACK = "8388608"`, commented with the reason
and pointing at `fontaine/src/main.rs`. Cargo applies `[env]` to the test binaries it runs, to
`cargo nextest run` (nextest inherits it and passes it to every test process), and to `cargo run`;
std uses it as the minimum stack for every thread spawned without an explicit size, libtest's
test thread included. `force` stays off, so a developer's own value wins.

## Implementation Steps
1. Add `rust/.cargo/config.toml` as above.
2. Verify the failing test passes repeatedly through `cargo test` and `cargo nextest run`, and
   that the test process sees the variable.

## Files to Modify
- `rust/.cargo/config.toml` (new)

## Trade-offs
- The setting is workspace-wide rather than per test, so every cargo-launched process reserves
  8 MiB of address space per freshly spawned thread. The reservation is address space, not commit,
  and `main.rs` already does the same for the program.
- Not a `CHANGELOG.md` entry: no user-visible behavior changes.

## Testing Strategy
- `cargo test -p fontaine-tui --test tui an_unavailable_pinned_guardian` and
  `cargo nextest run -p fontaine-tui --test tui an_unavailable_pinned_guardian`, repeated, on
  Windows, where the overflow reproduced.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo nextest run`.

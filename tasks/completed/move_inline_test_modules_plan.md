# Move Remaining Inline Test Modules Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1011

## Overview

Eight large source files in `fontaine-tui` and `fontaine-sdk` still keep their unit tests inline in
a `#[cfg(test)] mod tests { … }` block, often more than half the file. Their siblings already use
`#[cfg(test)] mod tests;` with the body in `<module>/tests.rs`. This plan moves each inline test
module into its own file. It is purely mechanical: no test is added, removed, renamed or changed,
and no production code changes.

## Current State

Files and where their test modules start (from `rust/`):

| File | Lines | Test module(s) | Existing `<module>/` dir |
|---|---|---|---|
| `fontaine-tui/src/app.rs` | 6,496 | `mod tests` at :2715 (nested `mod ghost` at :5676) | no |
| `fontaine-tui/src/transcript.rs` | 4,022 | `mod tests` at :1887 (nested `mod replay` at :3605) | no |
| `fontaine-tui/src/screen.rs` | 2,877 | `#[cfg(test)] fn rows` at :642, `mod tests` at :652 (nested `mod emulated` at :1231) | no |
| `fontaine-tui/src/commands.rs` | 2,125 | `mod tests` at :1214, `mod device_tests` at :1950 | no |
| `fontaine-sdk/src/agents/tree.rs` | 2,495 | `mod tests` at :812 | yes (`inbox`, `lifecycle`, `names`, `spend`, `waits`) |
| `fontaine-sdk/src/core/agent/mcp_supervisor.rs` | 2,238 | `mod tests` at :1087 | no |
| `fontaine-sdk/src/core/schedule.rs` | 1,881 | `mod tests` at :1085 | no |
| `fontaine-sdk/src/core/gate.rs` | 1,847 | `mod tests` at :1689 | yes (`usage.rs`) |

In every file the test module(s) run to end of file. None of the test bodies
use `include_str!`, `file!()`, `#[path]` or snapshot macros, so their location on disk does not
matter to them. Every module contains `use super::*;`, which resolves the same whether the module
body is inline or in `tests.rs`.

Precedent: `fontaine-sdk/src/core/checkpoint.rs` + `checkpoint/tests.rs`,
`core/project_env.rs` + `project_env/tests.rs`, `core/plugin_ops.rs` + `plugin_ops/tests.rs` — the
non-`mod.rs` layout (`foo.rs` next to `foo/`).

`screen.rs:642` `rows` is a `#[cfg(test)]` free function used only by the `tests` module (and its
nested `emulated` module through `use super::*`); no other file calls `screen::rows`.

Out of scope (the issue moves their tests in their own responsibility-split PRs): `user_hooks.rs`,
`plugins.rs`, `ledger.rs`, `builtins.rs`, `claude_subscription/cli.rs`, `accounts_screen.rs`,
`fontaine-android/src/app.rs`. Other `#[cfg(test)]` items that are not the test module (for
example `transcript.rs:987`/`:1005` test-only methods, `tree.rs:37`/`:40` test-only imports) stay
where they are: they are used from the tests through `super::*` and belong to the production
module's API.

## Design

For each file `<path>/<name>.rs`:

1. Cut the body of `mod tests { … }` (everything between the braces) into a new file
   `<path>/<name>/tests.rs`, de-indented by one level (4 spaces), and with the file ending in one
   newline.
2. Replace the inline block with
   ```rust
   #[cfg(test)]
   mod tests;
   ```
   keeping any doc comment or attributes the inline module carried.

Nested modules inside the test module (`ghost`, `replay`, `emulated`) stay nested inline inside the
new `tests.rs`. Splitting them further is not asked for and would change nothing for test paths.

Special cases:

- **`screen.rs`** — the test-only helper `rows` moves to the top of `screen/tests.rs` (dropping its
  `#[cfg(test)]`, now implied). It is only used by the tests, so leaving it would strand a
  test-only item in production code. Its doc comment moves with it.
- **`commands.rs`** — two test modules. `mod tests` moves to `commands/tests.rs`;
  `mod device_tests` moves to `commands/device_tests.rs`, declared `#[cfg(test)] mod device_tests;`.
  Keeping them as two sibling modules preserves every test's path
  (`commands::device_tests::…`), so filters and CI output stay the same.
- **`tree.rs`, `gate.rs`** — the `<module>/` directory already exists; `tests.rs` is added next to
  the existing submodules and `mod tests;` goes where the inline block was (the end of the file).

Test paths are unchanged everywhere (`app::tests::…`, `screen::tests::emulated::…`, …), so the
before/after test lists must be identical.

## Implementation Steps

Per the issue, each crate is its own unit; do them as one commit per crate.

1. Record the baseline test list: from `rust/`,
   `cargo nextest list -p fontaine-tui -p fontaine-sdk --lib --message-format oneline > <scratch>/before.txt`.
2. **fontaine-tui** (one commit): move the test modules of `app.rs`, `transcript.rs`,
   `screen.rs` (plus `rows`), and `commands.rs` (`tests` and `device_tests`) as described above.
   Run the content-preservation check (step 6), then `cargo fmt`, before committing the crate.
3. **fontaine-sdk** (one commit): move the test modules of `agents/tree.rs`,
   `core/agent/mcp_supervisor.rs`, `core/schedule.rs`, `core/gate.rs`. Run the content-preservation
   check (step 6), then `cargo fmt`, before committing the crate.
4. Re-run the list into `after.txt` and `diff` it against `before.txt`: it must be empty.
5. `cargo fmt --check` (rustfmt may reflow a few lines that now fit in 100 columns; that is
   expected, not a sign of a non-mechanical move), `cargo clippy
   --all-targets -- -D warnings`, `cargo nextest run -p fontaine-tui -p fontaine-sdk`, and the
   Windows clippy check (`IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target
   x86_64-pc-windows-gnu -- -D warnings`) since some tests are `cfg`-gated per platform.
6. Check the move is content-preserving, before running `cargo fmt`: run
   `git add -N <new tests.rs files>` (intent-to-add, so the untracked files show in the diff), then
   `git diff --color-moved=dimmed-zebra --color-moved-ws=allow-indentation-change`; only moved
   lines, the `mod tests;`/`mod device_tests;` stubs, the removed `mod tests {`/`mod device_tests {`/`}`
   wrapper lines, and the dropped `#[cfg(test)]` on `screen.rs`'s `rows` may show as non-moved.

A mechanical way to do each move that guarantees byte-preservation (implementer's choice):
take lines from the line after `mod tests {` to the line before the final `}`, strip one leading
4-space indent from non-empty lines, write to `tests.rs`; then truncate the source after the
`#[cfg(test)]` line and append `mod tests;`. Move a file's test modules bottom-up (last one first) so each truncation removes only the module
being moved: in `commands.rs`, `device_tests` (:1950–EOF) first, then `tests` (:1214–1948). In
`screen.rs`, `rows` is copied to the top of `screen/tests.rs`, the file is truncated before the
`rows` doc comment (:641), and both `#[cfg(test)]` and `mod tests;` are appended.

## Files to Modify

- `rust/fontaine-tui/src/app.rs`, new `rust/fontaine-tui/src/app/tests.rs`
- `rust/fontaine-tui/src/transcript.rs`, new `rust/fontaine-tui/src/transcript/tests.rs`
- `rust/fontaine-tui/src/screen.rs`, new `rust/fontaine-tui/src/screen/tests.rs`
- `rust/fontaine-tui/src/commands.rs`, new `rust/fontaine-tui/src/commands/tests.rs` and
  `rust/fontaine-tui/src/commands/device_tests.rs`
- `rust/fontaine-sdk/src/agents/tree.rs`, new `rust/fontaine-sdk/src/agents/tree/tests.rs`
- `rust/fontaine-sdk/src/core/agent/mcp_supervisor.rs`, new
  `rust/fontaine-sdk/src/core/agent/mcp_supervisor/tests.rs`
- `rust/fontaine-sdk/src/core/schedule.rs`, new `rust/fontaine-sdk/src/core/schedule/tests.rs`
- `rust/fontaine-sdk/src/core/gate.rs`, new `rust/fontaine-sdk/src/core/gate/tests.rs`
- `CHANGELOG.md`
- `tasks/design/testing.md:186` — "the vt100 harness in `fontaine-tui/src/screen.rs`" becomes
  `fontaine-tui/src/screen/tests.rs`.

## Decisions

- 2026-12-19 AFK: The issue says "One PR per crate"; the ship chain opens one PR, so both crates ship
  in one PR as one commit per crate, keeping each crate's move reviewable on its own.

## Documentation

No product docs change. `tasks/design/testing.md:186` gets the path update listed above. A
`CHANGELOG.md` line under `### Changed` in `## [Unreleased]`, matching the earlier split entries.

## Testing Strategy

No new tests: the change must not alter any test. Verification is that the set of tests is
identical before and after (`cargo nextest list` diff empty), all of them pass, and fmt/clippy
(Linux and the Windows target) are clean.

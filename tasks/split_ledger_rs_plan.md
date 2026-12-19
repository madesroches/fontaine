# Move Git-Remote and FileIndex Code Out of ledger.rs Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1005

## Overview

`rust/fontaine-sdk/src/core/ledger.rs` (2,797 lines) is the session ledger, but it also hosts the
pre-session file index (`FileIndex`) and the git-remote readers (`git_remotes`, `git_origin`,
`git_remotes_of`, `git_remote_names_of` and their private helpers), which have nothing to do with
the ledger. Move them to `core/file_index.rs` and `core/git_remotes.rs`, update the callers, and
move the remaining ~1,480-line inline test module to `ledger/tests.rs`. Split out of #939. No
behaviour change.

## Current State

Line numbers are of `ledger.rs` today.

- Imports (:5-24). `gix::bstr::ByteSlice` (:12) and `ignore::WalkBuilder` (:13) are used only by
  the code that moves.
- `FILE_INDEX_CAP` (:32-33), the walk cap passed to `FileIndex::build`; nothing in the ledger
  itself reads it.
- `FileIndex` struct (:1148-1155) and `impl FileIndex { build, completion_paths }` (:1157-1201).
- Git remotes (:1203-1318): `git_remotes` (pub), `git_origin` (pub), `open_repo`,
  `named_remotes`, `named_remotes_of`, `complete_named_remotes` (private), `git_remotes_of` (pub),
  `git_remote_names_of` (pub), `without_credentials` (private). They use
  `crate::core::git::discover_isolated`.
- Inline tests `mod tests { use super::*; ... }` (:1321-2797). Five of them exercise the
  git-remote code: `credentials_are_stripped_from_remote_urls`,
  `a_root_outside_any_repository_records_no_remote_names`,
  `a_remote_without_a_fetch_url_loses_only_the_complete_name_list`,
  `an_include_section_leaves_the_remote_names_unrecorded`,
  `a_non_repository_root_does_not_drop_a_repository_roots_names`. None exercises `FileIndex`
  (its tests are integration tests in `tests/ledger.rs`). The `Record::FileIndex` variant used by
  the rest is the ledger record, not the struct, and stays.

Callers:

- `core/agent.rs:44` — `use crate::core::ledger::{FILE_INDEX_CAP, FileIndex, Record, git_remote_names_of, git_remotes_of};`
- `core/project_env/discover.rs:161` — `crate::core::ledger::git_origin`
- `core/project_env.rs:68` — doc comment ``ledger::git_remotes``
- `fontaine/src/auto_mode.rs:714` — `ledger::git_remotes_of` (`ledger` imported at :19 and used elsewhere)
- `fontaine-tui/src/hyperlink.rs:403` — `fontaine_sdk::core::ledger::git_origin`
- `fontaine-sdk/tests/ledger.rs:5` imports `FILE_INDEX_CAP, FileIndex`; :481/:483 call
  `fontaine_sdk::core::ledger::git_remotes`.

`core.rs` declares modules alphabetically (`pub(crate) mod git;` :35, `pub mod ledger;` :41).

## Design

### New modules

| File | Contents |
|---|---|
| `core/file_index.rs` | `FILE_INDEX_CAP`, `FileIndex` and its impl, verbatim; imports `std::path::PathBuf`, `ignore::WalkBuilder` |
| `core/git_remotes.rs` | `git_remotes`, `git_origin`, `open_repo`, `named_remotes`, `named_remotes_of`, `complete_named_remotes`, `git_remotes_of`, `git_remote_names_of`, `without_credentials`, verbatim, plus an inline `#[cfg(test)] mod tests` holding the five git-remote tests verbatim; imports `std::path::{Path, PathBuf}`, `gix::bstr::ByteSlice` |
| `core/ledger/tests.rs` | the rest of the current inline test module, bodies unchanged |

Each new file gets a one-line `//!` module doc. Both modules are `pub mod` in `core.rs`, in
alphabetical position (`file_index` after `extensions`/before `file_lock`; `git_remotes` after
`git_head`), because the `fontaine` bin, `fontaine-tui` and the SDK integration tests use them.
Visibility of every moved item is unchanged.

`FILE_INDEX_CAP` moves with `FileIndex`: it is the cap of the walk, and its only users are
`FileIndex::build` callers (`agent.rs`, `tests/ledger.rs`).

`ledger.rs` stays the module root file (no `mod.rs`, as in the `plugins`, `permissions` and
`user_hooks` splits) and declares `#[cfg(test)] mod tests;`. It drops the `ByteSlice` and
`WalkBuilder` imports and any other import left unused.

### No re-exports from `ledger`

The issue asks to update the callers, so `core::ledger` does not re-export the moved items; every
caller switches to `core::file_index::…` / `core::git_remotes::…`. These are `core::` paths, not
the documented crate-root surface; the CHANGELOG line names the new paths for embedders.

### Caller updates

- `agent.rs:44` → `use crate::core::file_index::{FILE_INDEX_CAP, FileIndex};`,
  `use crate::core::git_remotes::{git_remote_names_of, git_remotes_of};`,
  `use crate::core::ledger::Record;`.
- `project_env/discover.rs:161` → `crate::core::git_remotes::git_origin`.
- `project_env.rs:68` doc → ``git_remotes::git_remotes``.
- `auto_mode.rs:714` → `git_remotes::git_remotes_of` (add `git_remotes` to the `fontaine_sdk::core`
  import; keep `ledger` if still used).
- `hyperlink.rs:403` → `fontaine_sdk::core::git_remotes::git_origin`.
- `tests/ledger.rs` → import `FILE_INDEX_CAP, FileIndex` from `fontaine_sdk::core::file_index`
  and call `fontaine_sdk::core::git_remotes::git_remotes`.

### Tests

`ledger/tests.rs` starts with `use super::*;` as today. The remaining ledger tests reach helper
items through `super::*` only; if any of them used `Path`/`PathBuf` or another import that the
root no longer carries, add an explicit `use` line — only `use` lines change, no test body.

The five git-remote tests move into `git_remotes.rs`'s inline `mod tests { use super::*; … }`
(they call the private `without_credentials`, so they stay unit tests). The `FileIndex` and
`git_remotes` integration tests stay in `tests/ledger.rs` with only their paths updated.

## Implementation Steps

1. Baseline from `rust/`: `cargo test -p fontaine-sdk --lib ledger` and
   `cargo nextest run -p fontaine-sdk --test ledger` are green.
2. Create `core/git_remotes.rs` with the git-remote code and its five tests; add `pub mod git_remotes;`
   to `core.rs`; remove them from `ledger.rs`.
3. Create `core/file_index.rs` with `FILE_INDEX_CAP` and `FileIndex`; add `pub mod file_index;`;
   remove them from `ledger.rs`.
4. Move the remaining inline test module to `core/ledger/tests.rs`, replacing it with
   `#[cfg(test)] mod tests;`.
5. Update the callers listed above; drop unused imports from `ledger.rs`.
6. `cargo check --all-targets` from `rust/`, then the checks in Testing Strategy; add the
   `CHANGELOG.md` line.

## Files to Modify

- `rust/fontaine-sdk/src/core/ledger.rs` (shrinks)
- `rust/fontaine-sdk/src/core/{file_index,git_remotes}.rs` (new)
- `rust/fontaine-sdk/src/core/ledger/tests.rs` (new)
- `rust/fontaine-sdk/src/core.rs`
- `rust/fontaine-sdk/src/core/agent.rs`
- `rust/fontaine-sdk/src/core/project_env.rs`, `rust/fontaine-sdk/src/core/project_env/discover.rs`
- `rust/fontaine/src/auto_mode.rs`
- `rust/fontaine-tui/src/hyperlink.rs`
- `rust/fontaine-sdk/tests/ledger.rs`
- `CHANGELOG.md`

## Trade-offs

- Keeping `pub use` re-exports in `ledger` would make the move invisible to embedders but leave
  the ledger as the apparent home of unrelated code, which is what the issue removes; rejected.
- Moving the `FileIndex`/`git_remotes` integration tests into new `tests/file_index.rs` /
  `tests/git_remotes.rs` binaries would add two test binaries (link time) and duplicate the
  `World` setup for three short tests; they stay in `tests/ledger.rs`.

## Decisions

## Documentation

No product documentation names `ledger.rs` or these functions, so no `docs/` page changes. Add a
`### Changed` line under `[Unreleased]` in `CHANGELOG.md`, beside the earlier split entries:
`FileIndex`/`FILE_INDEX_CAP` move to `core::file_index` and the git-remote readers to
`core::git_remotes`; **breaking for SDK embedders** who imported them from `core::ledger` (#1005).

## Testing Strategy

Pure move, covered by the existing suite with no assertion edited: the moved unit tests (now in
`git_remotes.rs` and `ledger/tests.rs`), `tests/ledger.rs` (file index, git remotes),
`tests/project_environment.rs`, the `auto_mode` and `hyperlink` tests. Run the AGENTS.md core set
from `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`,
`cargo nextest run`, `cargo test --doc`, and
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace` (the `git_origin` doc names
`git_remotes`, and `project_env.rs`'s doc link must resolve). `git diff --color-moved=dimmed-zebra`
confirms the moved code is verbatim apart from `use` lines and module docs.

# Scratch GC Read-Only Tree Removal Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1122

## Overview

Scratch cleanup fails on a tree holding read-only directories: unlinking an entry needs write
permission on its parent directory, so `std::fs::remove_dir_all` returns `EACCES` and the stale
scratch directory survives every sweep, warning on every start. The shared tree-removal helper
gains a permission repair pass on a `PermissionDenied` failure, so a scratch directory is removed
whatever modes the model left inside it.

## Current State

- `Scratch::drop` (`rust/fontaine-sdk/src/core/scratch.rs:88-100`) removes the directory through
  `owner_only::remove_dir_all_retrying`; on failure it leaves the tree and its lock file behind.
  `sweep_stale` (`:111-160`) retries every free-locked leftover at the next start and reports a
  failure as `could not remove the stale scratch directory <path>: <error>` (`:153-156`).
- `owner_only::remove_dir_all_retrying` (`rust/fontaine-sdk/src/core/owner_only.rs:37-50`) is
  `std::fs::remove_dir_all` with a Windows-only retry loop over transient errors (5 attempts) and
  a single attempt on Unix. Nothing repairs permissions. The wild case: a Go module cache under
  the scratch dir, whose directories are `0555` (files `0444`), so the first unlink of a file
  inside one fails with `EACCES`; roughly 300 such directories survived.
- The same helper removes other Fontaine-owned trees: the exported session folder
  (`core/export.rs:208`), a prepared plugin directory (`core/plugin_ops.rs:231`, `:872`) and the
  `claude-subscription` child temp directory
  (`core/providers/claude_subscription/child.rs:66`).
- Two existing tests build on a removal failing on a read-only directory, so once the repair
  exists the `child.rs` one goes red on every non-root Unix run and the scratch one silently stops
  testing its failure path (`Scratch::drop` succeeds, so the whole assertion body sits behind a
  false guard): `a_failed_removal_keeps_the_lock_so_a_sweep_retries` (`scratch.rs:354-376`) uses a
  `0500` subdirectory, and `a_scratch_that_cannot_be_removed_warns_with_the_error_chain`
  (`core/providers/claude_subscription/child.rs:276-303`) uses a `0555` one and asserts exactly
  one warning out of its `Scratch::drop`.

## Design

The repair lives in `owner_only::remove_dir_all_retrying` — the helper the scratch directory,
the exported session folder, a prepared plugin directory and the claude-subscription temp
directory are removed through — rather than in `scratch.rs`: "removes the directory tree at
`path`" is the same contract for all callers, and a read-only tree is not unique to scratch.

```rust
pub fn remove_dir_all_retrying(path: &Path) -> io::Result<()> {
    match remove_with_retries(path) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            make_tree_writable(path)?;
            remove_with_retries(path)
        }
        other => other,
    }
}
```

- `remove_with_retries` is today's body unchanged: on Windows up to 5 attempts, sleeping 20 ms
  while the error is `PermissionDenied` or a sharing violation (raw OS error 32); on Unix one
  attempt; `NotFound` is success.
- The repair runs only after a removal failed with `PermissionDenied`, and the retry is bounded:
  one repair, one more removal, then the error goes back to the caller.
- `make_tree_writable` is a recursive walk over real directories, never following links, and it
  treats an entry that has already vanished (`NotFound`) as done, so racing the tree's own
  disappearance is harmless.

### Unix (`make_tree_writable`)

- Each directory gains owner read, write and execute: `mode | 0o700`, set with
  `std::fs::set_permissions` only when the mode actually changes. The walk is top-down, so a
  `0000` directory is chmod'ed before `read_dir` needs to read it.
- Only real directories are touched. The root is tested with `symlink_metadata`; entries come from
  `read_dir` and are tested with `entry.file_type()`, which reports a symlink as a symlink. A link
  in the tree — including one pointing at a directory outside it — is skipped, neither chmod'ed
  nor descended into.
- Read-only files need no repair: unlinking them depends on the parent directory, which the walk
  has made writable. FIFOs, sockets and links are removed by `remove_dir_all` once their parent
  is writable.

### Windows (`make_tree_writable`)

- The analogue of a `0555` directory is the read-only file attribute, which Go's module cache sets
  on Windows too and which makes a delete fail with access denied. The walk clears
  `FILE_ATTRIBUTE_READONLY` on every file and directory in the tree
  (`GetFileAttributesW` → `SetFileAttributesW` with the bit cleared, the other bits kept),
  descending into real directories only; `file_type()` reports a junction or symlink as a reparse
  point and it is skipped. `windows_sys` is already a Windows dependency of the crate, so no new
  dependency is needed.

## Implementation Steps

1. `rust/fontaine-sdk/src/core/owner_only.rs`:
   - Rename the current loop body to `remove_with_retries` and add the `PermissionDenied` repair
     path to `remove_dir_all_retrying`; update its doc comment to say what a read-only tree
     needs on each platform.
   - Add `make_tree_writable` (a `cfg(unix)` and a `cfg(windows)` version; on Windows the
     attribute calls sit in `imp`, beside `clear_temporary`).
2. Tests in `rust/fontaine-sdk/src/core/owner_only.rs`:
   - `a_read_only_tree_is_removed` (`cfg(unix)`) — nested `0555` directories, a `0000` directory,
     `0444` files inside them; `remove_dir_all_retrying` returns `Ok` and the tree is gone.
   - `a_symlink_in_the_tree_is_not_followed` (`cfg(unix)`) — a symlink to a directory outside the
     tree beside a `0555` directory, so the first removal fails and the repair walk actually runs;
     the tree is removed and the outside directory keeps its original mode and its content.
   - `a_read_only_file_is_removed` (`cfg(windows)`) — a file with the read-only attribute set.
3. Tests in `rust/fontaine-sdk/src/core/scratch.rs`:
   - `a_dead_sessions_read_only_tree_is_swept` (regression for #1122, `cfg(unix)`): a dead
     session's directory holding a module-cache-shaped tree (`0555` directories, `0444` files)
     and a free `.lock`; `sweep_stale` returns no warning and both directory and lock are gone.
   - `drop_removes_a_read_only_tree` (`cfg(unix)`): the same tree inside a live `Scratch`; dropping
     it removes the directory and the lock.
   - Rewrite `a_failed_removal_keeps_the_lock_so_a_sweep_retries` (`cfg(unix)`) to fail the removal
     through the scratch parent instead of a read-only subdirectory: chmod the parent to `0500`,
     drop the `Scratch`, assert the directory and the lock file are still there, restore `0700`,
     then assert `sweep_stale` is empty and both are gone. Keep today's guard for a root user,
     whose removal succeeds anyway.
4. Tests in `rust/fontaine-sdk/src/core/providers/claude_subscription/child.rs`: rewrite
   `a_scratch_that_cannot_be_removed_warns_with_the_error_chain` to fail the removal through the
   scratch parent instead of a `0555` subdirectory: build `Scratch { path, warn }` directly for a
   path the test creates beneath a `tempfile::tempdir()` it owns — the `Scratch::new` parent is
   the system temp dir, which cannot be made read-only, and constructing `Scratch` directly
   creates nothing while a removal of a path that was never created returns `Ok` — with a file
   inside `path`, then chmod that temp directory to `0500`, drop the `Scratch`, restore `0700`,
   clean up, and assert one warning carrying the error chain and its permission error. For a root
   user, whose removal succeeds anyway, probe a write into the `0500` temp directory (today's
   probe writes into a subdirectory the rewrite no longer creates) or check `path.exists()` after
   the drop.
5. `docs/tools.md`: in the scratch directory section's cleanup bullet, say that a tree holding
   read-only files or directories (such as a Go module cache) is made writable and removed.
6. `CHANGELOG.md`: a new `#### Permissions` subject section under `### Fixed` in `## [Unreleased]`,
   after `#### Headless`, with an entry saying a stale scratch directory holding read-only files or
   directories (such as a Go module cache) is now made writable and removed instead of surviving
   every sweep and warning on each start (#1122).

## Files to Modify

- `rust/fontaine-sdk/src/core/owner_only.rs`
- `rust/fontaine-sdk/src/core/scratch.rs` (tests)
- `rust/fontaine-sdk/src/core/providers/claude_subscription/child.rs` (tests)
- `docs/tools.md`
- `CHANGELOG.md`

## Decisions

- 2026-12-30 (#1122): Repair on a `PermissionDenied` failure and retry `std::fs::remove_dir_all`,
  rather than a hand-written recursive remover or an always-on `chmod -R u+w` pre-pass; the std
  remover's fd-based traversal and an unchanged happy path are kept.
- 2026-12-30 (#1122): The walk works by path, so the path-swap window between `file_type()` and
  `set_permissions` is accepted rather than adding an `openat`/`fchmod` layer: only the user's own
  processes can write the 0700 parent, and any directory such a swap could reach is one the user
  already owns and could chmod directly.
- 2026-12-30 (#1122): Windows gets the same repair, through the `windows_sys` dependency the crate
  already carries, although the report is Unix.
- 2026-12-30 (#1122): Immutable entries and entries owned by another user stay unremovable; chmod
  and attribute clearing cannot fix them and the existing warning is their report.

## Testing Strategy

- Unit tests in `owner_only.rs` and `scratch.rs` as listed above; they construct the exact modes
  the wild Go module cache had, which is what makes a unit test sufficient to reproduce the bug.
- The tests assert the outcome (tree and lock gone, no warning, the outside directory untouched),
  not that the repair pass ran, so they hold when a root user makes the first attempt succeed on
  its own.
- No live service, network or container is involved.

## Manual Verification

None. The bug and its fix are mode bits inside a temporary directory, which the unit tests
construct directly (a `0555` directory holding a `0444` file); there is no interactive surface or
live service to confirm by hand.

## Open Questions

None.

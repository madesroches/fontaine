# Git Fast Path Positional Limit Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/928

## Overview

The shell pre-classifier's git fast path enforces `GitSpec::max_positionals` against the list of
*path* operands instead of the list of positionals. A bare revision is a positional but not a path,
so `git show HEAD HEAD~1` and `git rev-parse HEAD main` pass the limit, and the built-in gix runner
then executes only the first positional — returning the output of a different command than the one
the model ran. That breaks the pre-classifier's soundness rule (anything not fully modelled falls
through to the guardian). Fix the count and tidy three small nits in the same code.

## Current State

`rust/fontaine-sdk/src/tools/preclassify.rs`:

- `parse_git_args` (~line 1233) fills `positionals` (every non-flag argument) and `paths` (only
  values `git_value_ok` recognised as paths, including path-valued flags). The limit check
  (~line 1318) compares `paths.len()` against `spec.max_positionals`.
- `GitVal::Rev` and a `GitVal::RevPath` with no `:` pass `git_value_ok` without pushing to
  `paths`, so for `show` and `rev-parse` (`max_positionals: Some(1)`) a second revision is
  accepted.
- `build_git_command` reads only `positionals.first()` for `show` and `rev-parse`.
- Nits: a non-test `.unwrap()` in the `show` arm (`split_once(':').unwrap()` after a
  `contains(':')` guard); a dead `consumed_value` flag and `continue` at the end of the short-flag
  loop (it is the last statement of the outer loop body); `.clamp(0, 2)` on a `usize` whose lower
  bound is a no-op.

## Design

- Compare `positionals.len()` against `max_positionals`. Every spec with `positional_kind:
  GitVal::None` already rejects any positional, and `diff` has no limit, so only `show` and
  `rev-parse` change behaviour: a second positional now makes `parse_git_args` return `None` and
  the command falls through to the guardian.
- `show` arm: match on `positionals.first().map(|p| p.split_once(':'))`-style logic, i.e. use
  `split_once` directly as the pattern instead of `contains` + `unwrap`, so no panic path exists.
- Remove `consumed_value`; the `break` already ends the letter loop and the outer loop continues
  naturally.
- Replace `.clamp(0, 2)` with `.min(2)`.

## Implementation Steps

1. In `parse_git_args`, change the limit check to `positionals.len() > max`.
2. Remove `consumed_value` and its trailing `if … { continue; }`.
3. Rewrite the `show` arm of `build_git_command` without `unwrap`.
4. `.clamp(0, 2)` → `.min(2)` in the `branch` arm.
5. Add `"git show HEAD HEAD~1"`, `"git show A B"` and `"git rev-parse HEAD main"` (and
   `"git rev-parse HEAD x"`) to `git_fast_path_rejects_unsupported_invocations`.

## Files to Modify

- `rust/fontaine-sdk/src/tools/preclassify.rs`
- `CHANGELOG.md` (via the PR step)

## Trade-offs

- Dropping `max_positionals` in favour of per-subcommand checks in `build_git_command` was
  considered; keeping the declarative spec field and fixing its count is the smaller change and
  keeps the limit in one place.

## Decisions

## Documentation

None: the fast path's accepted git subset is not documented at the argument-count level, and the
behaviour change (two-revision forms now go to the guardian) matches what the docs already promise.

## Testing Strategy

Unit tests in `preclassify.rs`: the new rejection cases pin the bug (each passed before the fix and
returned a `Show`/`RevParseHead` built from the first positional). The existing acceptance test
(`git show HEAD`, `git show HEAD:src/main.rs --stat`, `git rev-parse HEAD`, `git diff` with paths)
guards against over-tightening. Run `cargo test -p fontaine-sdk preclassify`, plus the standard
fmt/clippy checks.

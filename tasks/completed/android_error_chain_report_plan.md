# Android: one error-chain helper and a warn-then-notice helper Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/858

## Overview

`fontaine-android` renders an error's `source()` chain in two places (`app.rs::describe`,
`android/error.rs::chain`), and `fontaine_sdk::tools::error_chain::chain` is a third copy the
crate cannot use because it depends only on `fontaine-remote`. The same "log a warning, then show
the same text as a notice" code is repeated at four sites in `android/mod.rs`. This plan adds one
portable `chain` to the crate and an `Activity::report` helper.

## Current State

- `rust/fontaine-sdk/src/tools/error_chain.rs`: `chain` joins the message and each `source()` with
  `: `, skipping a cause whose text the message already contains. Unit-tested.
- `rust/fontaine-android/src/android/error.rs:67`: `chain` without the repeat-skipping; android-only
  (the module is `cfg(target_os = "android")`), so untestable on the host.
- `rust/fontaine-android/src/app.rs:1306`: `describe(&AttachError)` hand-rolls the loop for the
  non-`Rejected` arm (no repeat-skipping).
- `rust/fontaine-android/src/android/mod.rs`: warn-then-notice at `refresh_bindings` (~:624),
  `start_controller` (~:650), `perform`'s `Forget` arm (~:722) and `save_text_scale` (~:929). Other
  `chain` uses (camera :898, screen start :1137, text-size read :1174) only log: no notice exists
  there, so they are not part of the pattern. The clipboard notice has no error to chain.

## Design

1. New portable module `rust/fontaine-android/src/error_chain.rs` (`pub(crate) mod error_chain;`
   in `lib.rs`, not cfg-gated) holding `pub fn chain(&(dyn Error + 'static)) -> String` with the
   SDK's semantics (skip a cause already contained in the text) and the SDK's three unit tests.
   The SDK function cannot be imported (the crate's deps stay `fontaine-remote` only, per the
   layout rule), so this is a deliberate copy of one small function; exporting from
   `fontaine-remote` was rejected, see Trade-offs.
2. `android/error.rs`: delete its `chain`; in `android/mod.rs` change the `use error::{...}` line to
   drop `chain` and add `use crate::error_chain::chain;`. Update the module doc comment that
   mentions `chain` to name `crate::error_chain::chain`.
3. `app.rs::describe`: add `use crate::error_chain::chain;` and make the `other` arm `chain(other)`.
4. `Activity::report(&mut self, what: &str, error: &(dyn Error + 'static))` in `android/mod.rs`:
   computes `format!("{what}: {}", chain(error))` once, `log::warn!`s it and
   `self.app.set_notice(...)`s it. Replace the four sites; `what` carries the existing phrases
   ("cannot read the bindings", etc.), so messages are unchanged.

Behavior change to note: android messages now skip a cause already repeated in its parent's text,
matching the SDK and desktop.

## Implementation Steps

1. Add `error_chain.rs` with `chain` and tests; register in `lib.rs`.
2. Remove `chain` from `android/error.rs`, fix its doc comment, repoint imports in `android/mod.rs`.
3. Use `chain` in `app.rs::describe`.
4. Add `Activity::report` and replace the four warn-then-notice sites.

## Files to Modify

- `rust/fontaine-android/src/error_chain.rs` (new), `src/lib.rs`, `src/app.rs`,
  `src/android/error.rs`, `src/android/mod.rs`
- `CHANGELOG.md` (done by `pr`)

## Trade-offs

- Export from `fontaine-remote`: rejected; it is a transport crate and an error formatter is
  unrelated to its API surface (and the SDK's own stays separate because the layout keeps
  `fontaine-android` depending on `fontaine-remote` only).
- Keep the non-deduping variant: rejected; the SDK semantics are the project's convention.

## Documentation

None; internal refactor.

## Testing Strategy

- Unit tests for `chain` in the portable module (no source, multi-level, repeated source skipped).
- The existing `a_failure_with_causes_lists_them` test in `app.rs` stays. Add one direct `describe`
  test for repeat-skipping, built with `AttachError::protocol_from` and a source whose text the
  message repeats.
- `report` is android-only glue and cannot be built on the host; the Android target compile check
  is the verification, plus `cargo clippy` / `cargo test -p fontaine-android` on the host.

## Open Questions

None.

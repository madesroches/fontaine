# Hide Attach/Detach Notices Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/870

## Overview
The host transcript prints `· <device> attached` / `· <device> detached` every time a remote device
connects or drops. On flaky mobile links these flip repeatedly and drown out the conversation. Stop
rendering them; the audit log already records both events, so debugging data is kept.

## Current State
`RemoteSurface::attached` and `::detached` (`rust/fontaine-tui/src/remote/surface.rs`) each call
`self.audit("device_attached" | "device_detached", ...)` and then `self.note(Level::Info, ...)`,
which queues a notice that the TUI drains via `take_notices` into the transcript. The AFK notice
sent *to the device* in `attached` is unrelated and stays.

## Design
Delete the two `self.note(...)` calls. The audit records stay as the record. Other notices
(`paired`, refusals, warnings, revoke) are untouched. Status-line attach state already exists
(` · N device(s)`, `docs/remote.md`), so no follow-up UI is needed.

## Implementation Steps
1. `surface.rs`: remove the `note` call in `attached` and in `detached`.
2. Update unit test `attach_and_detach_notices_name_the_device_by_its_paired_label`: rename to
   reflect audit-only behavior, assert `take_notices()` is empty and the audit log still contains
   both `device_attached` / `device_detached` lines.
3. `rust/fontaine-tui/tests/remote.rs` (`revoking_a_terminal_device_closes_its_connection`):
   it waits for `"detached"` on screen; replace with waiting for the revoke notice already awaited
   (`revoked test-laptop`) and keep the negative assertion that no `test-laptop detached` appears;
   grep that file for other waits on attach/detach text.
4. `docs/remote.md` (~line 209): drop "a device attaching or detaching" from the host-notices
   sentence and say attach/detach go to the audit log only.
5. `CHANGELOG.md`: add an entry (done by the `pr` step).

## Files to Modify
- `rust/fontaine-tui/src/remote/surface.rs`
- `rust/fontaine-tui/tests/remote.rs`
- `docs/remote.md`
- `CHANGELOG.md`

## Trade-offs
Alternative: collapse/debounce flapping notices. Rejected: the issue asks for no transcript
rendering, and the audit log plus the status-line device count cover visibility.

## Documentation
`docs/remote.md` as above.

## Testing Strategy
Unit test in `surface.rs` (no notices, audit lines present); the existing integration test in
`tests/remote.rs` adjusted so it no longer expects the detached line. Run
`cargo test -p fontaine-tui`, clippy and fmt from `rust/`.

## Open Questions
None.

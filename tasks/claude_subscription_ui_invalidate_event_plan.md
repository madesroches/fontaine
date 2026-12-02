# claude-subscription: accept `system/ui_invalidate` Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/817

## Overview
Claude Code CLI 2.1.334 sends a `system` event with subtype `ui_invalidate`, apparently to make
its own UI refresh after plugins or skills change on disk mid-session. `Reader::system` rejects
every subtype it does not list, so the turn fails with `RequestError: the Claude CLI sent a system
event this adapter does not accept (event: system/ui_invalidate)`. The event is a UI-refresh hint,
not a tool call, history frame or model output; the adapter ignores it, like `status` and
`informational`.

## Current State
`Reader::system` (`rust/fontaine-sdk/src/core/providers/claude_subscription/protocol.rs`, ~line 968)
accepts `init`, `status`, `informational`, `thinking_tokens` and `permission_denied`; `api_retry`
and every other subtype are protocol errors. The same failure for `system/informational` was fixed
in #714 (`tasks/completed/claude_subscription_informational_event_plan.md`), which is the precedent
this plan follows. The `ui_invalidate` payload has not been captured.

## Design
Add `Some("ui_invalidate") => Ok(Event::Nothing)` next to `informational`, with a one-line
why-comment (a UI-refresh hint; payload never read). Like `informational`, it is not tied to
`Phase`/`init_seen`: a plugin change on disk can land at any point in the CLI's life, and ignoring
the hint is harmless either way. The payload is never read, so nothing flows from it into tools,
text or usage, and the response's validation is unaffected.

## Implementation Steps
1. `protocol.rs`: add the `ui_invalidate` arm after `informational`.
2. `protocol/tests.rs`: add `ui_invalidate_system_events_are_ignored_before_and_after_init`,
   mirroring `informational_system_events_are_ignored_before_and_after_init` (a bare event and
   one with a free-form extra field, fed before and after `init`, each yielding `Event::Nothing`).
   Keep `other_system_events_are_refused_by_name` on `model_fallback`/`notification`.
3. `docs/claude-subscription.md`, "Supported CLI versions": extend the `system/informational`
   sentence to also say the `system/ui_invalidate` hint 2.1.334 sends after a plugin or skill
   change is accepted and ignored.
4. `CHANGELOG.md`: a `### Fixed` entry under `[Unreleased]`, at the end of its subject's section,
   citing #817.

## Files to Modify
- `rust/fontaine-sdk/src/core/providers/claude_subscription/protocol.rs`
- `rust/fontaine-sdk/src/core/providers/claude_subscription/protocol/tests.rs`
- `docs/claude-subscription.md`
- `CHANGELOG.md`

## Trade-offs
- Failing closed on `ui_invalidate` until a capture: rejected for the reason recorded in #714 —
  the unaccepted-event rule guards events that could change what runs, this one carries no
  capability, and refusing it breaks every turn after a plugin change.
- Accepting every unknown `system` subtype: rejected; it would let a future subtype that does
  carry a tool or permission signal through unexamined. The allowlist stays.

## Decisions
- 2026-12-02: like `informational` (#714), `ui_invalidate` is accepted without a capture as a
  deliberate exception to the master plan's 2026-11-04 fail-closed rule for unqualified protocol
  shapes; the payload is never read, so the exception grants nothing. If a capture shows a tool or
  permission signal, revisit.

## Documentation
`docs/claude-subscription.md` as in step 3; `CHANGELOG.md` as in step 4.

## Testing Strategy
Unit test in `protocol/tests.rs` (constructed JSON through `feed`), pinning the reported #817
failure: before the fix it returns the "does not accept" error, after it `Event::Nothing`.

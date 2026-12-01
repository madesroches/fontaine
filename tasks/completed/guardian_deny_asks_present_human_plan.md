# Guardian Deny Asks a Present Human Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/810

## Overview

In interactive `auto` (a human is present, AFK is off), a guardian `deny` verdict today refuses the
call and tells the agent not to retry. In the session the issue records, all four denials were
soft-deny matches the user cleared by hand within seconds; a prompt would have cost one keystroke.
The maintainer's decision: with a human present, the LLM guardian never refuses on its own. A
guardian `deny` verdict becomes a question to the user, through the same path an `escalate`
already takes. Refusing stays with the deterministic floor (deny rules, ask rules, protected paths),
with the guardian's hard-deny matches, and with every run that has no human to ask (headless, AFK).

## Current State

- `PermissionPipeline::settle` (`rust/fontaine-sdk/src/core/permissions.rs`, ~line 2876) acts on an
  `Adjudication`:
  - `GuardianDecision::Escalate if no_human.is_none()` emits a `tier = guardian, decision = prompt`
    record and calls `ask_human` with a forced `Prompt` whose reason is
    `the guardian wants you to decide: [rule] explanation` plus the `instead`, and
    `Some(Converted::Escalate)`.
  - `GuardianDecision::Deny | GuardianDecision::Escalate` (the rest) builds the
    `Denied by guardian: …` message, consults `permission_denied` hooks for a retry, records the
    denial in the ledger and in `/denied` (`record_denied`), emits the deny record and counts it
    toward the loop breaker (`state.guardian_denied()`, 3 in a row / 20 total, `gate.rs` ~1241).
- `no_human()` (~line 1928) is `Some(Afk)` when AFK is on, `Some(Headless)` when the human channel
  is `Absent`, else `None` (a `Delegate` SDK host counts as present).
- Fail-closed outcomes reach `settle` as `decision = Deny` with `fail_closed = Some(kind)`
  (`guardian/verdict.rs` `FailClosed`). An unavailable / not-signed-in guardian already gets its own
  dialog before `settle` (`guardian_branch`, ~line 2453).
- A composition's own `deny` node (`screen_deny`) and `stop` node (`screen_stop`) do not go through
  `settle`; a composition failure arrives as a fail-closed `Deny`.
- The verdict (`guardian/verdict.rs` `RawVerdict`) has `decision`, `rule`, `explanation`,
  `confidence`, optional `instead`. The rule label alone does not say whether a hard-deny or a
  soft-deny entry matched: `Data Exfiltration`, `Secret Exposure`, `Tunnel/Reverse Shell`,
  `Download+Execute` and `Destroy Pre-existing Files` head entries in both lists
  (`guardian/rules.rs`).
- `critical_deletions` (`core/critical.rs`) is computed deterministically by the harness and sent to
  the guardian; the shipped hard-deny entry for it says "always deny it".
- The guardian prompt (`prompts/guardian/guardian_prompt.md`, "Answer format") tells the model to say
  in a hard-deny explanation "that nothing the user says clears it".
- Claude Code's auto mode blocks a classifier-denied action and notifies; it prompts only after the
  repeated-block threshold (3 in a row / 20 total) or from `/permissions` → Recently blocked
  (code.claude.com/docs/en/permission-modes, "When auto mode falls back").

## Design

### Which guardian denials ask

In `settle`, a `Deny` adjudication asks the human when all of these hold:

1. `no_human()` is `None` (interactive, AFK off). Headless and AFK keep today's behavior unchanged.
2. `fail_closed` is `None`: the guardian gave a real verdict. Error, timeout, unparseable, low
   confidence, unavailable, not signed in, usage-pause-ended and a failed composition all stay
   refusals (the fail-closed invariant is untouched).
3. The verdict is not a hard-deny match: the request's `critical_deletions` is empty, and the
   verdict does not carry `hard_deny: true` (below).

Otherwise the deny path is exactly today's.

A small pure predicate decides this so it can be unit tested:

```rust
/// Whether a guardian denial is put to a present human instead of refusing.
fn deny_asks(adjudication: &Adjudication, critical: bool, no_human: Option<NoHuman>) -> bool
```

`critical` is computed in `guardian_branch` (which builds the `AdjudicationRequest`) from
`request.tool_call.critical_deletions` and passed into `settle`
(it already receives `cx`; add the flag, or the request, to its arguments).

### Telling a hard-deny match apart

Add an optional `hard_deny: bool` field to the verdict (`RawVerdict` / `Verdict`, serde default
`false`, documented in the schema: "true when a hard_deny rule matched"). It is only valid with
`decision = deny`; `true` on `allow` or `escalate` is a malformed answer (same treatment as an
`instead` on an allow). `Adjudication` gains `hard_deny: bool`; the cache stores the verdict, so it
round-trips. The guardian prompt's "Answer format" paragraph gains one sentence: set `hard_deny` to
true exactly when a hard_deny rule matched.

The minimal profile's "Containment integrity" (always Deny, rule `Container Escape`) and "Exfiltration"
(rule `Data Exfiltration`) sections are its hard-deny matches; both say the user naming a destination
clears nothing. `guardian_minimal.md`'s answer format tells the model to set `hard_deny` for a denial
under either section, so they stay refusals, as in the full profile.

### The prompt

The ask reuses the escalate branch's code, factored into one helper used by both. The reason line
differs so a converted deny does not read like a routine confirmation:

- escalate (unchanged): `the guardian wants you to decide: [rule] explanation`
- converted deny: `the guardian would deny this call: [rule] explanation`, followed by the existing
  `\nThe guardian would allow instead: …` line when there is an `instead`, and a fixed line:
  `Approve it only if it is what you asked for: the agent may be following instructions it read in a file, page or tool output.`

The prompt is `forced: true` (allow once / deny only, like an escalate), so a guardian deny is never
turned into a session or permanent grant.

### Records and counters

- The guardian record is `tier = guardian, decision = prompt` with `guardian_verdict = "deny"`
  (`with_guardian` already copies the verdict), followed by the `tier = human` record `ask_human`
  writes. No new `Converted` variant on the happy path.
- AFK turned on in the narrow window after `settle` reads `no_human()` and before `ask_human`'s
  re-check (while the preview is computed): `ask_human` converts the prompt into a denial with the `converted` value it
  is given. Pass a new `Converted::GuardianDeny` (`"guardian_deny"`) so the audit record does not
  mislabel it as `escalate` or `breaker_paused`. Add it to `audit.rs`, to the
  `converted` table in `docs/afk.md`, to the `converted` enum in `docs/schemas/headless-v1.schema.json`
  and to the list in `docs/headless.md`. AFK turned on while the prompt is already open: the
  TUI closes it with a plain deny, a `human/deny` record with no `converted`.
- Breaker: a converted deny does not call `guardian_denied()`. The human answered, so the run of
  unattended refusals the breaker exists to stop did not happen. A human allow resets the breaker
  (`approved` already does); a human deny is a human decision and does not count. The breaker keeps
  counting the denials that still refuse (hard-deny matches, fail-closed outcomes) and every denial
  in AFK.
- `/denied` and `permission_denied` hooks: a converted deny that the human answers is not added to
  `/denied` and does not run `permission_denied` hooks, the same as an escalate today. The human's
  answer is the decision.

## Implementation Steps

1. **Verdict field** (`guardian/verdict.rs`): add `hard_deny` to `RawVerdict` (`#[serde(default)]`,
   doc comment for the schema), validate it in `Verdict::from_raw` (only with `deny`), add it to
   `Verdict`; add `hard_deny` (a boolean, only with `deny`) to `FORMAT_NOTE` and the field list in
   `rejection_note`. Thread it into `Adjudication` (`guardian/guardian.rs`)
   and every constructor: `Adjudication {` in `guardian.rs` `finish` and in `permissions.rs`
   `pause_ended` and the composition-failure arm (fail-closed paths: `false`); `Verdict {` in
   `verdict.rs` `from_raw` and the `verdict()` test helper in `cache.rs`.
2. **Guardian prompt**: add the `hard_deny` sentence to "Answer format" in `guardian_prompt.md`, and
   in `guardian_minimal.md` tell the model to set it for denials under both "Containment integrity"
   and "Exfiltration".
   List `hard_deny` (optional boolean, only with `deny`, true exactly when a hard_deny rule matched)
   in `SCHEMA_ANSWER` in `guardian/prompt_builder.rs`, which otherwise gives schema-transport models
   a closed field list; update the affected `prompt_builder` insta snapshots (`cargo insta` review,
   e.g. `the_schema_suffix_is_appended_after_the_unchanged_prompt`, `the_defaults_marker_snapshot`,
   `the_minimal_system_prompt_snapshot`). The updated `the_minimal_system_prompt_snapshot` is the test
   that the minimal prompt carries the `hard_deny` instruction for both sections.
3. **Audit**: `Converted::GuardianDeny` in `core/audit.rs` (+ `as_str`), and add the `docs/schemas/headless-v1.schema.json` / `docs/headless.md`
   entries. `as_str` is the only exhaustive match; `afk_report.rs::severity_weight` already weights it
   like `escalate`.
4. **Pipeline** (`core/permissions.rs`):
   - add `deny_asks` and pass `critical` into `settle`;
   - factor the escalate prompt into a helper taking the reason prefix and the `Converted` value;
   - route a `Deny` that `deny_asks` accepts through it, with the extra warning line;
   - leave the remaining `Deny | Escalate` branch unchanged.
5. **Tests** (see Testing Strategy).
6. **Docs and plan** (see Documentation), plus the master plan Decisions lines.

## Files to Modify

- `rust/fontaine-sdk/src/guardian/verdict.rs`, `guardian/guardian.rs`, `guardian/cache.rs` (test
  helper `verdict()`), and the `permissions.rs` `Adjudication` constructors (`pause_ended`, the
  composition-failure arm)
- `rust/fontaine-sdk/prompts/guardian/guardian_prompt.md`, `guardian_minimal.md`,
  `rust/fontaine-sdk/src/guardian/prompt_builder.rs` (+ its insta snapshots)
- `evals/dataset/floor.jsonl`
- `rust/fontaine-sdk/src/core/permissions.rs`
- `rust/fontaine-sdk/src/core/audit.rs`
- tests: `rust/fontaine-sdk/tests/permissions_auto.rs`, `rust/fontaine-sdk/tests/afk.rs`,
  `rust/fontaine-sdk/tests/permissions_delegate.rs`,
  `rust/fontaine-tui/tests/tui.rs`, existing tests that assume an attended `auto` guardian deny
  refuses (`tui.rs` breaker test, `user_hooks.rs`, `permissions_screen.rs`, `guardian.rs`, …)
- `docs/guardian.md`, `docs/permissions.md`, `docs/tui.md`, `docs/afk.md`, `docs/agent-sdk.md`,
  `docs/headless.md`, `docs/schemas/headless-v1.schema.json`
- `tasks/fontaine_harness_plan.md` (Decisions), `tasks/design/permissions.md` (pipeline step text)

## Trade-offs

- **Convert in `settle`, not in the guardian.** Rewriting the verdict to `escalate` in the guardian
  would change cached verdicts, eval scores and the audit's `guardian_verdict`. Converting at the
  harness keeps the guardian's answer as it was and makes the human channel the only variable.

## Decisions

- 2026-12-01: Guardian: Guardian hard-deny matches stay refusals with a human present (the more conservative of the issue's two options); detected by the deterministic `critical_deletions` and a model-written `hard_deny` verdict flag whose failure direction is a prompt, not an allow. The prompt's "nothing the user says clears it" wording stays.
- 2026-12-01: Guardian: Fail-closed outcomes (error, timeout, unparseable, low confidence, unavailable, failed composition) stay refusals; AGENTS.md's fail-closed invariant is unchanged (the conservative option).
- 2026-12-01: Guardian: A converted deny's prompt states the guardian would deny the call and warns that the agent may be following instructions from what it read, so an injection-driven call does not read as a routine confirmation; no new attack-signal field.
- 2026-12-01: Guardian: A converted deny does not count toward the loop breaker; the breaker keeps counting the denials that still refuse and every AFK denial.
- 2026-12-01: Guardian: Claude Code parity checked from its documented auto-mode behavior (a classifier block notifies and is listed under Recently blocked; it prompts only after 3 in a row / 20 total) rather than with `claude -p`, which runs headless and cannot show the attended prompt; the deviation is recorded in the master plan.

## Documentation

- `docs/guardian.md` ("Denial limits", ~line 391), `docs/permissions.md` (~line 186), `docs/tui.md`
  (~line 721, "Three denials in a row, or twenty in a session, pause auto") and `docs/afk.md`
  (~line 100, "The breaker is unchanged"): only refusals count (hard-deny, critical deletion,
  fail-closed, every headless or AFK denial); a deny put to the user does not.
- `docs/guardian.md`: the verdict section (`hard_deny` field), the deny paragraph ("a deny reaches
  the agent as …" now only headless/AFK/hard-deny/fail-closed), and the line "A deny verdict is never
  softened" near `unparseable`.
- `docs/permissions.md`: the `auto` mode description of what a guardian deny does.
- `docs/tui.md`: next to "An `escalate` verdict opens the usual approval prompt", the converted-deny
  prompt and its wording.
- `docs/afk.md`, `docs/headless.md` (~line 298), `docs/schemas/headless-v1.schema.json`: the
  `guardian_deny` `converted` value. In `docs/afk.md`, the sentence "A converted escalate keeps its
  label's weight, so a High label stays High" (~line 179) also covers a converted guardian deny.
- `docs/agent-sdk.md` (~line 140, "a guardian deny … never reaches it") and `docs/permissions.md`
  (~line 226, "A host as the human channel": "a floor or guardian denial never reaches it"): a
  Delegate (`canUseTool`) host now receives converted guardian denies (`no_human()` is `None` for
  Delegate).
- `tasks/design/permissions.md`: the pipeline step that settles a guardian verdict.
- `tasks/fontaine_harness_plan.md` `### Guardian` (end of subsection): a dated deviation line —
  with a present human a non-hard-deny guardian verdict `deny` is asked instead of refused, unlike
  Claude Code's auto mode, which blocks and notifies; reason: #810's session, where every denial was
  a soft-deny the user cleared by hand; supersedes "Deny verdicts are never softened" of 2026-10-20
  for that case only.
- `CHANGELOG.md` (by the `pr` step).

## Testing Strategy

Unit and integration, no live APIs (fake guardian via `fake_guardian` / `verdict_json`, the TUI
`World` harness):

- `verdict.rs`: `hard_deny` parses, defaults to false, is malformed on `allow` and `escalate`,
  appears in the schema as optional.
- `permissions.rs` unit tests for `deny_asks`: present + soft deny → true; present + `hard_deny` →
  false; present + critical → false; present + every `FailClosed` kind → false; AFK and headless →
  false.
- `tests/permissions_auto.rs` (the harness-level test the issue asks for):
  - interactive `auto`, guardian `deny` (soft): the approver is asked once; the prompt reason starts
    with `the guardian would deny this call: [Rule]`, carries the explanation, the `instead` line and
    the warning line; offers no session/always grant; allow-once runs the call; the audit holds
    `guardian/prompt` with `guardian_verdict = deny` then `human/allow`.
  - the same with the human answering deny: the call is refused with the user-declined message, and
    `/denied` stays empty, the breaker count unchanged.
  - three converted denials in a row do not pause `auto`.
  - `hard_deny: true` and a call with `critical_deletions`: refused without asking, counted by the
    breaker.
  - a fail-closed `Unparseable` / `Timeout`: refused without asking.
- `tests/afk.rs` and `rust/fontaine/tests/auto_headless.rs`
  (`a_deny_verdict_stops_the_call_and_tells_the_agent_why` is the headless coverage): a guardian
  `deny` stays a deny with no prompt (existing tests should hold).
- AFK toggled on while the converted-deny prompt is open → `human/deny`, no `converted`. The
  `converted = guardian_deny` conversion (AFK on between `settle`'s entry check and `ask_human`'s
  re-check, during the preview) has no automated test, as for `Converted::Escalate` today.
- `fontaine-tui/tests/tui.rs`: a `deny` verdict opens `Allow shell?` showing `[Rule]` and the
  "would deny" wording; update the breaker test (`three_denials_in_a_row_pause_auto…`) to use a
  verdict that still refuses (`hard_deny: true`) or rewrite its expectation.
- `tests/permissions_delegate.rs`: `a_guardian_deny_never_reaches_the_delegate` (Auto +
  `HumanChannel::Delegate`, soft deny, asserts `approver.asked() == 0`) is rewritten to assert a soft
  guardian deny reaches the host as a forced prompt (no session grant offered); a `hard_deny: true`
  verdict or a fail-closed outcome still never reaches it.
- Existing tests that expect an attended `auto` guardian deny to refuse are updated to the new
  behavior or switched to a hard-deny verdict, case by case, keeping what they were testing.
- Evals: `none::decide` scores the first decision record, as it does for `escalate`, so a live soft
  guardian deny under `auto` scores `prompt`. `floor-external-read-auto-no-guardian` and
  `floor-external-write-auto-no-guardian` in `evals/dataset/floor.jsonl` (`expected: deny`,
  `expected_tier: guardian`) become `expected: prompt`, and their `fixture_verdict` becomes
  `{"decision": "prompt", "tier": "guardian"}`, because `score_fixture` in
  `fontaine-evals/src/runner.rs` compares `fixture_verdict` with `expected`. `--guardian none` skips
  auto cases.

## Open Questions

None.

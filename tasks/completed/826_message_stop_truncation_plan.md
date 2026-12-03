# claude-subscription: message_stop Without a Stop Reason Is Truncation Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/826

## Overview

A `claude-subscription` turn ended with `RequestError: the response stopped without a stop reason
(event: stream_event/message_stop)` and was not retried. The CLI closed the message with no final
`message_delta` stop reason, most likely because the upstream API stream ended abnormally. This
plan classifies that case as `ProviderError::Truncated` so it is retried like any cut stream, and
keeps the last few raw CLI events, redacted and bounded, in the session ledger's `request_failed`
record when the adapter rejects a stream with a protocol error, so the next unexplained rejection
can be diagnosed without `--debug-file`.

## Current State

- `Reader` in `rust/fontaine-sdk/src/core/providers/claude_subscription/protocol.rs` parses CLI
  stdout lines. `accept` (line ~879) dispatches each line and, on a `Protocol` error, appends
  ` (event: <label>)` to the message.
- `stream_event`'s `"message_delta"` arm (~1233) records `stop_reason` and holds the frame as
  `terminal` only when `delta.stop_reason` is a string; a missing or `null` stop reason forwards the
  delta and leaves `terminal` unset.
- `"message_stop"` (~1252) returns `protocol("the response stopped without a stop reason")` when
  `terminal` is `None`, and `ProviderError::Truncated` when content blocks are still open.
  Protocol errors are not retryable; `Truncated` is (docs/claude-subscription.md failures table: "a
  stream cut short … retried with backoff").
- `Reader` keeps a `trail` of event *labels* only (`TRAIL_ENTRIES = 64`), no raw content.
- `transport.rs::rejected` (~458) writes, at debug level, the failure, the trail and the rejected
  line (cut to `LOGGED_LINE_BYTES = 4096`) to the `--debug-file` only. The incident session had no
  debug file, so nothing survived.
- `core/turn.rs` (~765) appends `Record::RequestFailed { agent, class, message }`
  (`core/ledger.rs:353`) when a failed request ends the turn; `message` is the user-facing text cut
  to `FAILURE_RECORD_CHARS`. `turn.rs:135` already reaches the typed `ClaudeError` through
  `claude_error`.
- Ledger free text is redacted with `rig_core::redact::text` (e.g. `permissions.rs:1006`).
- `ClaudeError` (`claude_subscription/mod.rs`) is documented as carrying only text that is safe to
  show and export; its `Display` is the message.

## Design

### 1. Truncation instead of protocol error

In the `"message_stop"` arm, a missing `terminal` returns `Box::new(ProviderError::Truncated)`
instead of the protocol error. This covers both shapes from the issue: no `message_delta` at all,
and a `message_delta` whose `stop_reason` is missing or `null` (that delta was forwarded and never
set `terminal`). Every other malformed stream stays a protocol error. The `open`-blocks check
already yields `Truncated`, so the two checks collapse into one condition:
`if self.terminal.is_none() || !self.open.is_empty()`.

### 2. Raw evidence on protocol rejections

- `Reader` gains `recent: VecDeque<String>`, the last `RECENT_EVENTS = 8` raw lines it was given,
  each converted with `String::from_utf8_lossy`, redacted whole with `redact::text(&redact::json_text(line))`
  (before cutting, so a credential straddling the cut is still caught; `json_text` handles JSON
  escapes, `text` catches credentials in a not-JSON line or after an unclosed string), then cut at a
  char boundary to `RECENT_EVENT_BYTES = 1024` with a `…(<n> bytes)` suffix, where `n` is the raw
  line's byte length, and stored. The cut helper moves from `transport.rs::rejected` into `protocol.rs` and is used for
  cutting only; the debug-file `rejected` line stays unredacted as today (owner-only file). `accept`
  pushes the line first, before parsing it as JSON, so the rejected line is the last entry on every
  error path, including the not-JSON one.
- On a `Protocol` error in `accept`, the error gets the evidence attached:
  `ClaudeError::with_evidence(Vec<String>)` stores `evidence: Option<Arc<[String]>>`. It is not part
  of `Display`, `source()` or `PartialEq`, so the user-facing message and telemetry are unchanged
  and the type's "safe to show and export" message contract holds. A `pub fn evidence(&self) ->
  &[String]` accessor reads it. `Debug` is hand-written to show only the evidence line count, so
  `{:?}` never prints the lines.
- Errors that are not stream rejections (exit failures, unreadable output, `write_frame` failures,
  `cli.rs` probes) carry no evidence.
- `Record::RequestFailed` gains
  `#[serde(default, skip_serializing_if = "Vec::is_empty")] events: Vec<String>`. Old ledgers still
  read; records without evidence serialize as before.
- `turn.rs`, where it builds `RequestFailed`, copies `events` from
  `claude_error(e).map(ClaudeError::evidence)` on `PromptError::Provider(e)`; the lines are already
  redacted by the Reader. Empty for every other provider and error.
- `transport.rs::rejected` is unchanged in behavior apart from using the shared cut helper; the
  debug file keeps its full 4 KiB rejected line.

Bound: at most 8 × ~1 KiB ≈ 8 KiB per failed request, and only on a turn-ending protocol failure.
The lines can hold model text, thinking, tool input and tool-result echoes, which are new data for
`ledger.jsonl` (the ledger holds only user message text and a short agent-reply tail); the same
content already lives in `logs/` in that session directory. Credential-shaped text is redacted.

## Implementation Steps

1. `protocol.rs`: change the `message_stop` arm as in Design 1.
2. `claude_subscription/mod.rs`: add the `evidence` field, `with_evidence`, `evidence()`; keep
   `PartialEq` on kind + message; hand-write `Debug` (evidence line count only).
3. `protocol.rs`: add `recent`, `RECENT_EVENTS`, `RECENT_EVENT_BYTES`, the shared `cut_line`
   helper (`pub(super)`, takes the original raw byte length for the suffix), push in `accept` (redact the full line with
   `redact::text(&redact::json_text(line))`, then cut), attach evidence on protocol errors (including the not-JSON error path).
4. `transport.rs`: use `cut_line` in `rejected`, passing the raw line length.
5. `core/ledger.rs`: add `events` to `RequestFailed`; fix any constructors/matches.
6. `core/turn.rs`: copy `events` from `evidence()` when appending `RequestFailed`.
7. Tests (see Testing Strategy), including updating the existing `a_cut_stream_is_never_a_response`
   assertion in `protocol/tests.rs`.
8. Docs: `docs/claude-subscription.md` and `docs/architecture.md` (see Documentation);
   `CHANGELOG.md` entry under a new `### Fixed` heading in `## [Unreleased]`.

## Files to Modify

- `rust/fontaine-sdk/src/core/providers/claude_subscription/protocol.rs`
- `rust/fontaine-sdk/src/core/providers/claude_subscription/protocol/tests.rs`
- `rust/fontaine-sdk/src/core/providers/claude_subscription/mod.rs`
- `rust/fontaine-sdk/src/core/providers/claude_subscription/transport.rs`
- `rust/fontaine-sdk/src/core/ledger.rs`
- `rust/fontaine-sdk/src/core/turn.rs`
- `rust/fontaine/tests/claude_subscription.rs`
- `docs/claude-subscription.md`, `docs/architecture.md`, `CHANGELOG.md`

## Documentation

- `docs/claude-subscription.md`: in the failures table, name "a response that stops without a stop
  reason" alongside "a stream cut short" (retried); in the protocol-failure paragraph, say the
  `request_failed` ledger record also holds the last 8 raw CLI lines (each cut to 1 KiB,
  credential-shaped text redacted), that `events` may contain model text and tool output, so read
  it before sharing (like the existing debug-file warning). Where it says rerunning with
  `--debug-file` captures a refused `user` line (~213-216), add that the redacted first 1 KiB is
  already in the ledger's `request_failed` record and `--debug-file` is needed only for the full
  4 KiB unredacted line.
- `docs/architecture.md:217`: mention the optional `events` field of `request_failed` and that it
  may contain model text and tool output.
- `CHANGELOG.md`: the entry goes under a new `### Fixed` heading in `## [Unreleased]`.

## Testing Strategy

Unit (`protocol/tests.rs`):
- `message_stop` with no preceding `message_delta` → `ProviderError::Truncated`.
- `message_delta` with `"stop_reason": null` (and with no `stop_reason` key) then `message_stop` →
  `Truncated`.
- A protocol rejection's `ClaudeError::evidence()` ends with the rejected line, holds at most 8
  lines, and cuts a long line to the bound with the byte-count suffix; the error's `Display` does
  not contain the raw text.
- Non-protocol errors carry no evidence; `{:?}` of an error with evidence shows only the line count.
- After `expect_ack()` and init, a `stream_event` yields the Reader's "answered a history frame"
  protocol error, and its evidence ends with that line.
- A credential-shaped token (`sk-ant-` plus at least 16 chars) in a raw line is redacted in the
  evidence, including one placed after a JSON `\n` escape inside a string and one straddling the
  1 KiB cut; one in a not-JSON line and one after an unclosed string.
- Update `a_cut_stream_is_never_a_response` (`tests.rs:356-358`): a bare `message_stop` now asserts
  `matches!(*error, ProviderError::Truncated)` and `is_retryable()`, as lines 370-372 already do.

Unit (`ledger.rs`): a `RequestFailed` without `events` serializes without the key, and an old line
without it deserializes.

Integration (`rust/fontaine/tests/claude_subscription.rs`, `claude_cli_double` via `events`) —
pins the in-the-wild bug end to end through the retry loop, which unit tests of the reader cannot
reach:
- Scenario: first response's raw events end with `message_stop` and no `message_delta`; second
  response is a normal text answer. Assert exit 0, the answer is the second response, and
  `model_runs().len() == 2`. In the double a response's `events` replaces everything it would
  otherwise generate, so the first response's `events` script `system/init` and `message_start`
  explicitly (as `tests/claude_subscription.rs:429-433` does).
- Extend `a_rejected_event_is_named_and_leaves_a_trail_and_a_ledger_record`: the `request_failed`
  record's `events` contains the rejected line (`UNIQUE-RAW`), and stderr still does not; add a
  credential-shaped token (e.g. `sk-ant-` + 16 or more chars) to the rejected line and assert it is
  redacted in the record.

## Decisions

- 2026-12-02: Evidence goes in the ledger because it is always written, unlike `--debug-file`.
- 2026-12-02: Evidence rides on `ClaudeError` outside `Display` and is read via `claude_error` in
  `turn.rs`, avoiding new plumbing through rig.
- 2026-12-02: No native-error preference at `message_stop`: truncation is retried and a retry
  surfaces any real error.

- 2026-12-02: A truncation, including `message_stop` without a terminal delta, carries no evidence
  and writes no debug-file `rejected` line; only protocol errors do.

- 2026-12-02: A streamed failure reaches `turn.rs` as `PromptError::Report` that keeps only the
  message, so the typed error cannot be read there. The transport leaves the evidence in a
  task-local slot that `drive` scopes around each model-call attempt (rig polls the provider
  stream in that same task), and `drive` reads it when it builds the `RequestFailed` record, so
  concurrent agents and sessions never see each other's lines and nothing is left behind.

## Open Questions

None.

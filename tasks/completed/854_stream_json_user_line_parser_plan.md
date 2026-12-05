# One Parser for stream-json User Lines Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/854

## Overview

`fontaine -p --input-format stream-json` and the Claude-compatible entry point read the same
`{"type":"user","message":{"content":…}}` line with two parsers that disagree. One shared parser
with the Claude Code behaviour (join text blocks with `"\n"`, reject any other block) removes the
divergence and the silent block drop.

## Current State

- `rust/fontaine/src/headless.rs` `user_line_text` (~143-167): joins text blocks with `""` and
  silently drops non-text blocks. `parse_user_line` (~135) rejects an all-blank prompt. Errors are
  `String`s that become a usage error (exit 2).
- `rust/fontaine/src/claude_compat/wire.rs` `user_text` (56-84): joins with `"\n"` and rejects a
  non-text block with `Malformed`. `parse_line` (97-100) rejects an all-blank prompt.
- `docs/headless.md` "Multi-turn input" and `docs/agent-sdk.md` (~253) describe the input.

## Design

New module `rust/fontaine/src/user_line.rs` (private `mod user_line;` in `lib.rs`), holding
the one content parser, moved verbatim from `wire.rs`:

```text
pub struct Malformed(pub String)      // moved from wire.rs with its derives (Debug, PartialEq, Eq) and Display; `pub` because wire re-exports it and parse_line returns it
pub(crate) fn user_text(value: &Value) -> Result<String, Malformed>   // message.content -> prompt
```

`user_text` also owns the blank check (`text.trim().is_empty()` -> "holds an empty prompt"), so the
rule exists once. It reads `message.content` only; each caller keeps its own envelope checks
(headless: `type == "user"`, claude_compat: the `type` dispatch in `parse_line`).

- `claude_compat/wire.rs`: delete its `user_text`; `parse_line`'s `"user"` arm calls the shared
  one. `Malformed` is re-exported from `wire` (`pub use crate::user_line::Malformed;`) so existing
  `wire::Malformed` users are untouched.
- `headless.rs`: `user_line_text`/`parse_user_line` shrink to JSON parse + `type` check +
  `user_line::user_text(..).map_err(|e| e.to_string())`.

Behaviour change in headless: multiple text blocks are joined with `\n` instead of `""`, and a
non-text block is a usage error instead of being dropped. Error wording for the content errors is
now the claude_compat wording.

## Implementation Steps

1. Create `user_line.rs`; move `Malformed` and `user_text` into it; add the blank check.
2. Update `wire.rs` (use the shared fn, re-export `Malformed`, drop the duplicate blank check).
3. Update `headless.rs` to call it; keep `Input::next` unchanged.
4. Tests (below); docs; CHANGELOG.

## Files to Modify

- `rust/fontaine/src/user_line.rs` (new), `rust/fontaine/src/lib.rs`
- `rust/fontaine/src/claude_compat/wire.rs`, `rust/fontaine/src/headless.rs`
- `docs/headless.md`, `docs/agent-sdk.md` (only if wording needs aligning), `CHANGELOG.md`

## Trade-offs

- Placing the parser in `fontaine-sdk` was rejected: both callers are in the `fontaine` bin crate
  and the SDK's documented surface should not grow for this.
- Sharing the whole line parse (envelope too) was rejected: claude_compat dispatches on many
  types, headless accepts only `user`.

## Decisions

- Headless adopts the claude_compat behaviour, as the issue proposes; this is a breaking change
  for headless callers that sent image blocks or relied on `""` joining.

## Documentation

`docs/headless.md` "Multi-turn input": state that text blocks are joined with a newline and that
any non-text block is a usage error. `CHANGELOG.md` under Unreleased `### Changed`: note the
headless change (join with newline; non-text blocks rejected) and the issue number #854.

## Testing Strategy

- Unit tests in `user_line.rs`: string content; one text block; several text blocks joined with
  `\n`; an `image` block rejected; an untyped block rejected; non-string/array content; missing
  `message.content`; blank prompt rejected.
- Parity regression test (pins #854): feed the same multi-block line, and the same line with an
  image block, to `headless`'s line parser and `claude_compat::wire::parse_line`, asserting equal
  prompt text and that both reject. Lives in a new `#[cfg(test)] mod tests` in `headless.rs` (both are in the same
  crate).
- Existing `headless_*` and `claude_sdk_compat` integration tests must stay green.

## Open Questions

None.

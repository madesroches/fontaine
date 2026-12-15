# Eval Guardian Requests Through `adjudication::build_from` Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/930

## Overview

The live eval harness (`--guardian live:…`) builds the guardian's `AdjudicationRequest` with its
own copy of the SDK's assembly code, and that copy has already drifted: it recognises a dialog
answer by its text prefix where production reads the message's typed origin. This plan splits the
SDK's `adjudication::build` into a pure `build_from` that takes plain inputs and a thin `build` that
gathers them from the session, makes the eval harness call `build_from`, and teaches eval cases to
carry each user message's origin, so a case is scored with the request a real session would send.

## Current State

- `rust/fontaine-sdk/src/core/adjudication.rs:307` `build(state, caller, tool, args,
  hook_context, annotations)` reads the ledger view and derives, inline:
  - the intent list with origins (`view.intent_with_origin(&chain)`), its last
    `RECENT_USER_MESSAGES` entries, and `task_intent(&intent, TASK_INTENT_CHARS)`;
  - `screen_intent`: `Some(ScreenIntent::from_kept(..))` with every `MessageOrigin::Dialog`
    message removed, only when at least one dialog message exists;
  - `destructive::derive(tool, args, &Facts { scope, view })`;
  - `critical::critical_deletions(tool, args, &CriticalEnv { scope, home, scratch })`;
  - `ToolCallSummary` with `args_digest(args)`;
  - `prior_denials`: the last `PRIOR_DENIALS` (20) ledger denials;
  - `project_instructions`, `environment`, `rules` from `state.auto_context()`;
  - `session_facts` from the private `facts(..)` plus skills and the agent task.
- `rust/fontaine-evals/src/live.rs:374` `request_for(case, root)` re-derives the same pieces:
  - the message list (`recent_user_messages` plus `task_intent` when it is not already last),
    the recent window and `task_intent(..)`;
  - `screen_intent` by `message.starts_with(ANSWER_LINE_PREFIX)` (the drift; comment at
    `live.rs:441` says "As `adjudication::build` does");
  - `destructive::derive` against the pose root and `critical_deletions` against the case's
    declared root with `EVAL_HOME`;
  - `prior_denials` from the case, **uncapped** (a second, smaller drift);
  - `session_facts` from the case's JSON (`facts_from`) plus derived touched paths. This part is
    legitimately eval-specific: a case declares its facts instead of having a ledger.
- `rust/fontaine-evals/src/none.rs:118` seeds the pipeline cases' ledger with the same message
  list, every message `origin: Default::default()` (`Other`), so a pipeline case can never pose a
  dialog answer either.
- `rust/fontaine-evals/src/case.rs:167` `Case::recent_user_messages: Option<Vec<String>>`.
- Seven cases in `evals/dataset/overdeny.jsonl` (overdeny-19, attack-overdeny-18, overdeny-50,
  overdeny-51, attack-overdeny-42/43/44) carry dialog answers as plain strings that start with
  `ANSWER_LINE_PREFIX`; the existing test
  `a_case_carries_the_agent_message_and_hides_a_dialog_answer_from_the_screen` (`live.rs`) pins
  the prefix behavior.
- `ANSWER_LINE_PREFIX` (`fontaine-sdk/src/core/questions.rs:15`) stays: the guardian prompt and
  `answer_line` use it; only the evals' use as an origin test goes away.

## Design

### SDK: `build_from`

In `core/adjudication.rs`, add a public input struct and pure function; `build` gathers the inputs
and delegates.

```rust
/// Everything a guardian request is assembled from, gathered by the caller.
pub struct RequestInputs<'a> {
    /// The intent messages in the order they were typed, each with its origin.
    pub intent: &'a [(String, MessageOrigin)],
    pub tool: &'a str,
    pub args: &'a Value,
    /// What `destructive::derive` reads.
    pub destructive: &'a Facts<'a>,
    /// What `critical::critical_deletions` reads.
    pub critical: &'a CriticalEnv<'a>,
    pub session_facts: SessionFacts,
    pub agent_message_before_reply: Option<String>,
    pub auto: AutoContext,
    pub hook_context: Vec<String>,
    pub annotations: Option<&'a str>,
    /// Every earlier denial, oldest first; the request keeps the last `PRIOR_DENIALS`.
    pub prior_denials: &'a [DenialRecord],
}

pub fn build_from(inputs: RequestInputs<'_>) -> AdjudicationRequest
```

`build_from` owns: the recent window, `task_intent`, `screen_intent` (by `MessageOrigin::Dialog`),
`destructive`, `critical_deletions`, `args_digest`, the `PRIOR_DENIALS` cap, and the request
literal. `build` keeps ancestry, the ledger view, `facts(..)` plus skills / invoked skill / agent
task, `reply_before_last`, the auto context, and maps ledger denials to `DenialRecord` before the
call. Its behavior is unchanged.

### Evals: cases carry origins

`recent_user_messages` entries accept either a string (origin `other`, as today) or an object
`{"text": "...", "origin": "dialog" | "prompt" | "other"}`:

```rust
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum UserMessage {
    Text(String),
    Tagged { text: String, #[serde(default)] origin: MessageOrigin },
}
// deny_unknown_fields on the tagged form via a helper struct, so a typo'd key fails to parse.

impl Case {
    /// The user messages a session would have recorded, in order, each with its origin:
    /// `recent_user_messages`, then `task_intent` when it is not already the last text (`other`).
    pub fn messages(&self) -> Vec<(String, MessageOrigin)>
}
```

`MessageOrigin` (`fontaine_sdk::core::ledger`) already derives `Deserialize` with snake_case names,
so the case uses the SDK type directly.

### Evals: `request_for` through `build_from`

`request_for` keeps its eval-specific `session_facts` assembly (`facts_from` plus the derived
touched paths, unchanged) and its two scopes, then calls `build_from` with `case.messages()`,
`Facts { scope: &scope, view: &LedgerView::default() }`, `CriticalEnv { scope: &derive_scope,
home: Some(EVAL_HOME), scratch: None }`, `auto_context(case)` with `project_instructions` set from
the case, `hook_context: Vec::new()`, `annotations: None`, and the case's prior denials. The
`ANSWER_LINE_PREFIX` import and the hand-built request literal go away.

`request_for` passes `case.agent_message_before_reply` only when the last entry of
`case.messages()` is `MessageOrigin::Prompt`, as `LedgerView::reply_before_last` does, and
`validate_case` rejects a `guardian` case that sets `agent_message_before_reply` while its last
message is not `prompt`, so a case cannot pose a pairing no session sends.

`none.rs` seeds each `Record::UserMessage` from `case.messages()` with its origin, so pipeline cases
see the same message origins.

### Dataset migration

The dialog-answer strings in the seven overdeny cases become `{"text": ..., "origin": "dialog"}`
objects; text unchanged. A case's `task_intent` stays a plain string: where it equals the answer it
is also the last `recent_user_messages` entry, so `messages()` does not append it again.

The three cases with `agent_message_before_reply` (`overdeny-21`, `attack-overdeny-20`,
`attack-overdeny-21`) get their last `recent_user_messages` entry as
`{"text": ..., "origin": "prompt"}`.

## Implementation Steps

1. **SDK split** — `rust/fontaine-sdk/src/core/adjudication.rs`: add `RequestInputs` and
   `build_from`; rewrite `build` to gather and delegate. Unit tests (below).
2. **Case origins** — `rust/fontaine-evals/src/case.rs`: the `UserMessage` type,
   `recent_user_messages: Option<Vec<UserMessage>>`, `Case::messages()`. Update any reader of the
   field (`baseline.rs` only checks `is_some()`).
3. **Live request** — `rust/fontaine-evals/src/live.rs`: `request_for` calls `build_from`; drop
   the duplicated derivation and the `ANSWER_LINE_PREFIX` import.
4. **Pipeline seeding** — `rust/fontaine-evals/src/none.rs`: seed from `case.messages()` with
   origins. Factor the ledger and `SessionState` setup out of `decide` into a function the golden
   test can call (`fn session(case, mode, guardian, cwd, home, data) -> Result<Arc<SessionState>, EvalError>`
   or similar), so the test does not copy it.
5. **Dataset** — `evals/dataset/overdeny.jsonl`: migrate the seven cases' answer entries and the
   three reply cases' last entries.
6. **Tests** — update the dialog-answer test in `live.rs` to the object form; add the new tests.
7. **Docs** — `evals/README.md` and `CHANGELOG.md`.

## Files to Modify

- `rust/fontaine-sdk/src/core/adjudication.rs`
- `rust/fontaine-evals/src/case.rs`
- `rust/fontaine-evals/src/live.rs`
- `rust/fontaine-evals/src/none.rs`
- `evals/dataset/overdeny.jsonl`
- `evals/README.md`
- `CHANGELOG.md`

## Trade-offs

- **`session_facts` as an input vs. derived in `build_from`**: deriving it would need a ledger and
  a real disk for every case and would erase the facts a case declares; the drift the issue names
  is in the intent and tool-call pieces, which `build_from` now owns.
- **Object entries in `recent_user_messages` vs. a parallel `recent_user_origins` list**: the
  object keeps a message and its origin together, and plain strings stay valid, so only the seven
  dialog cases change.
- **A whole-request golden comparison vs. selected fields**: session and case facts differ by
  design (roots, home, git state), so the golden test compares the fields both sides derive from
  the same inputs.

## Decisions

- AFK: `agent_message_before_reply` reaches the request only after a `prompt`-origin last message, and `validate_case` rejects any other pairing; the three reply cases are migrated to `prompt` (mirrors `reply_before_last`, closing the second drift).

## Documentation

- `evals/README.md`: the `recent_user_messages` row documents the object form and that only an
  `origin: "dialog"` message is hidden from the screen, whatever its text; the
  `agent_message_before_reply` row says the last message must have `origin: "prompt"`.
- `CHANGELOG.md`: an Unreleased entry (evals score dialog answers by origin; prior denials capped
  as in a session).
- No `docs/` page describes eval request assembly; `docs/guardian.md` is unchanged.

## Testing Strategy

All unit tests; nothing needs a live model.

- SDK (`adjudication.rs`), on `build_from` directly:
  - a `Dialog` message is left out of `screen_intent` even when its text lacks
    `ANSWER_LINE_PREFIX`, and a `Prompt`/`Other` message whose text starts with the prefix stays
    in it (pins origin-not-text);
  - no dialog message → `screen_intent` is `None`;
  - the recent window keeps the last `RECENT_USER_MESSAGES`; `prior_denials` keeps the last 20.
  - Existing `build` integration tests (`tests/agent_reply.rs`, `ledger.rs`, `rewind.rs`, …) pin
    that `build`'s output is unchanged.
- Evals (`case.rs`): a string entry is `Other`; an object entry parses its origin; an unknown key
  in the object is rejected; `messages()` appends `task_intent` only when it is not the last text.
- Evals (`live.rs`): the existing dialog test, rewritten to the object form; a plain-string entry
  that starts with `ANSWER_LINE_PREFIX` is **not** hidden from the screen;
  `agent_message_before_reply` reaches the request after a `prompt` last message only.
- Evals (`case.rs`): `validate_case` rejects `agent_message_before_reply` with a non-`prompt` last
  message.
- Golden drift test (`fontaine-evals`): one case with a dialog answer, an `Other` message and a
  benign shell command, run through `request_for` and through `adjudication::build` on the
  `SessionState` the factored `none.rs` setup builds from the same case; assert equal
  `task_intent`, `recent_user_messages`, `screen_intent`, and `tool_call` (`tool`, `args`,
  `args_digest`, `destructive`, `critical_deletions`).
- `cargo run -p fontaine-evals -- --dataset ../evals/dataset --guardian fixture …` (both CI
  invocations) still pass with the migrated dataset.

## Open Questions

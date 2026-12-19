# Upgrade the rig crate family to 0.47 Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1022

## Overview

Move the seven pinned rig crates (`rig-core`, `rig-agent`, `rig-reqwest`, `rig-memory`, `rig-tools`,
`rig-rmcp`, `rig-cassette`) from `=0.46.0` to `=0.47.2` together, and adapt the three areas whose
APIs were reshaped: the HTTP transport (`HttpClientExt`), compaction (rig-memory's policy object
replaced by a pi-ported pipeline), and the rig-tools file tools (`base`/`confine`/`workspace` folded
into `Root`, `clip` and `fs::{place, resolve}` removed). The #920 attempt was reverted on these
~120 errors; this plan maps each one to its 0.47.2 replacement while keeping Fontaine's behavior
(retry classes, compaction triggers and evidence rules, workspace containment) unchanged except
where noted under Behavior changes.

## Current State

A trial bump (`sed` the seven pins, `cargo check --workspace --all-targets`) fails only in
`fontaine-sdk` (88 lib / 110 lib-test errors), so `fontaine` and `fontaine-tui` errors are hidden
behind it; at least `fontaine/src/telemetry/content.rs:92` (`redact::json_text`) and the TUI's
`CompactReason` import also break. Errors by file:

| File | Count | Cause |
|---|---|---|
| `core/transport.rs` | 44 | `HttpClientExt` methods lost type params; `LazyBody<T>` → `LazyBody`; `http_client::Error::Instance` gone |
| `core/providers/claude_subscription/{mod,protocol}.rs` | 2 | `Error::Instance`; `rig_core::redact::json_text` removed |
| `core/session.rs`, `core/export.rs`, `core/context.rs` | 8 | `CompactionPolicy`, `Summarizer`, `CompactReason`, `COMPACTED`, `TokenCounter` removed; `apply_summary` signature; `ToolServerError` removed |
| `tools/builtins.rs`, `tools/search.rs`, `tools/notebook.rs`, `tools/scope.rs` | 56 | `Read`/`Write`/`Edit`/`List`/`Search` fields `workspace`/`base`/`confine` → `root: Root`; `fs::{place,resolve}`, `ReadArgs::shown`, `Listing::for_glob` removed; `Workspace::files` returns `Listed`; `read_files` returns `Observation`; `write_if` takes `Option<&ContentHash>` |
| `tools/jobs{,/cut,/tools,/tests}.rs`, `tools/mcp/output.rs`, `tools/shell_tool.rs`, `tools/search.rs` (clip) | 9 | `rig_tools::clip` removed; `OutputLine` holds `Vec<u8>`, `text()` → `Cow<str>`; `process::Spawn` gains `grace` |

Registry sources of both versions are under `~/.cargo/registry/src/index.crates.io-*/rig-*-0.4{6.0,7.2}`;
line references below are into those trees.

### Transport today (`fontaine-sdk/src/core/transport.rs`)

- `CausedClient` (L58–104) wraps reqwest so rig's `ProviderError::Http` (no `source()`) carries the
  cause chain: `name_cause` (L43–55) rewrites `Error::Instance`, stripping the URL
  (`reqwest::Error::without_url`, an API key can be in it) and wrapping in `WithCauses`. Applied to
  send errors, lazy bodies (`named_body`, L115–120) and streaming chunks (`name_chunk`, L110–113).
- `Decorated` (L159–302) sets user agent, extra headers, strips `?key=`, injects OAuth/static
  tokens; `token_header` (L182–190) and the token fetch failure (L231) build `Error::Instance`.
- Test doubles `Fake` (L339) and `Capture` (L473) implement the trait; tests match
  `Error::Instance` at L328, L393, L445, L721.
- `claude_subscription/mod.rs:290–293` `read_idle_error` builds `Error::Instance(Box::new(ReadIdle))`.

### Compaction today (`fontaine-sdk/src/core/session.rs`)

- `compaction_policy()` (≈L1159) appends `EVIDENCE_RULES` / `UPDATE_RULE` (≈L1143–1156) to rig's
  `format` / `update` prompts; `set_autocompact_window` (≈L496) caps `keep_recent` and
  `summary_tokens` at a quarter of the configured window; `fitted_policy` (≈L1191) shrinks
  `reserve`/`summary_tokens` on small windows; `window_trigger` (≈L1172) is Fontaine's own
  50%/75% trigger.
- `compact_via` (≈L616): `estimate_tokens` → `summary_state` → `policy.plan_summary` → PreCompact
  gate `pre()` (veto, or focus appended with `append_to_instruction`, L139) → optional summarizer
  model with cache hints stripped → `Summarizer::summary_text` → `apply_summary(plan.keep_from)` →
  `save_async` → `context_was_reset`.
- `replace_conversation` (≈L752) carries the restored past's `rig_memory::COMPACTED` asides through
  a rewind, and removes all asides.
- `export.rs:296` `compaction_summaries` finds summary entries through `COMPACTED` asides (used by
  `speaker`, export rendering, and `fontaine-tui/src/transcript.rs:266`).
- `CompactReason` is a re-export of `rig_memory::CompactReason` (`session.rs:16`), used by
  `core/agent/goal.rs`, the TUI `/compact` command (`ui/commands/context.rs:113`) and tests
  (`tests/{ledger,rewind,lifecycle_hooks,permissions_auto}.rs`,
  `fontaine-tui/src/transcript/tests.rs`).

### rig-memory 0.47.2 compaction

`compaction.rs` + `compaction/pi.rs` (MIT, ported from badlogic/pi-mono). No policy object, no
editable prompts (private consts; the template headings become `## Constraints & Preferences`, etc.),
no side record: the summary entry by `summary_author()` *is* the record.

- `prepare_compaction(conv, keep_recent_tokens, overflowed)` (pi.rs:323) /
  `prepare_compaction_at(conv, first_kept)` (pi.rs:341) → `CompactionPreparation { replaces,
  to_summarize, turn_prefix, previous, files }` (pi.rs:292).
- `summary_request(msgs, (previous, instructions), spec, reasoning)` (pi.rs:751),
  `turn_prefix_request` (pi.rs:782), `merge_split_turn` (pi.rs:806), `no_history` (pi.rs:798),
  `summary_text(&resp, label) -> Result<String, SummaryFailure>` (pi.rs:835). `instructions` is
  appended as `\n\nAdditional focus: …` (`with_focus`).
- `apply_summary(conv, replaces: &[Arc<Message>], &state)` (compaction.rs:197), `Arc::ptr_eq`
  checked; `summary_state` (:219), `summarized_prefix` (:169), `already_compacted` (:179),
  `summarized_in_log` (:237). `undo_summary`, `COMPACTED`, `Compacted`, `CompactReason` are gone.
- `estimate_tokens` is now pi's chars/4 (UTF-16 units) with 1200-token images (pi.rs:149).
- `TokenCounter` trait removed; `HeuristicTokenCounter::count`/`count_tool` are inherent.
- **On-disk compatibility:** `FORMAT = "rig-session/4"` in both versions; 0.46 `rig.compaction`
  asides load as opaque asides. An old summary entry is still found by author; its text does not
  match 0.47's `OPENS` frame, so `SummaryState::read` takes the whole text as the summary with empty
  file lists. Resume and further compaction work, slightly degraded; nothing fails.

### rig-tools 0.47.2

- Every file tool holds `pub root: Root { workspace: Arc<dyn Workspace>, base: Option<PathBuf>,
  confine: bool }` (workspace.rs:550–595); each calls `self.root.place(&args.path)?` before I/O.
- `place` logic is unchanged (same refusal text); `Local::canonical` now uses `fs::real_path`
  (fs.rs:227–262), which follows dangling links, and writes land at that resolved path — a dangling
  link inside the root pointing outside is now judged by where it points: Fontaine's `Scope::find`
  resolves it to out-of-scope and `GuardedTool` routes it as an external write (asked /
  guardian-judged), never as an in-root edit.
- `clip(line, n)` → `excerpt(line, None, n).kept()` (lib.rs:179, byte-identical cut).
- `fs::{resolve, place}` → `<dyn Workspace>::resolve` (workspace.rs:378) / `::place` (:399–415).
- `ReadArgs::shown` removed; `ReadArgs::show` (read.rs:165) returns only the `String`;
  `rig_core::tool::facts::LinesShown` (facts.rs:121) must be computed by the caller.
- `Write` now refuses to replace an existing file not read (or changed) since it was seen
  (write.rs:104–175, message "has not been read by you since rig started" / "changed since you last
  read or wrote it").
- `read` description rewritten in 0.47.1 (read.rs:195–203): the PowerShell-fallback substitutions in
  `notebook.rs:742–745` no longer match and would silently do nothing.
- `read` output gains a CRLF/mixed line-ending note when the file is not LF (read.rs:407–413).

### Other

- `ToolServerError` removed; `ToolServerHandle::tool_defs` returns
  `Result<_, rig_core::error::ProviderError>` (rig-agent server.rs:474–477) — `context.rs:88`.
- `redact::json_text` (0.46 redact.rs:194, byte-preserving) removed; 0.47 has `redact::json(&mut
  Value)` and `redact::text`.
- Cassettes (`fontaine/tests/cassettes.rs`) use `ProviderCassette::start` as a proxy with
  `shape_matched()`; shape-matching code and recorded headers are identical across versions. A
  top-level body-field change in rig's OpenRouter wire would still break replay.
- `rig-rmcp 0.47.2` requires `rmcp ^3.9`; the workspace pin `=3.14.0` satisfies it.
- Master plan Decisions citing rig 0.46 limits (MCP subsection): (#34) `RequestPatch::active_tools` still only
  filters in 0.47.2 (rig-agent `run/patch.rs:23`, `agent/builder.rs:234`); (#613) rig-rmcp's
  `begin_refresh`/`fetch_tools`/`commit_initial` are still `pub(crate)` (handler.rs:134–179). Neither
  limit is lifted.

## Design

### 1. Dependencies

`rust/Cargo.toml`: the seven `=0.46.0` pins → `=0.47.2`. `rmcp` stays `=3.14.0`. Run
`cargo deny check` for any new transitive license/advisory.

### 2. Transport

- `http_client::Error::Instance` was split into `Transient(BoxError)` (retried) and
  `Permanent(BoxError)` (not). `name_cause` preserves the variant it got:
  `Transient(e) => Transient(Box::new(WithCauses(scrub(e))))`, same for `Permanent`; other variants
  pass through. rig-reqwest 0.47.2 itself now classifies builder/redirect errors and non-retryable
  statuses as `Permanent` (lib.rs ~243–248), so rig no longer retries those. Update the L26–27 comment ("the variant stays `Instance`") to say the retry class is
  kept.
- `CausedClient` / `Decorated` implement the 0.47 signatures (`send(Request<Bytes>) -> …
  Response<LazyBody>`, `send_multipart(Request<MultipartForm>)`, `send_streaming(Request<Bytes>)`);
  drop the `req.map(Into::into)` conversions; `named_body` takes/returns `Response<LazyBody>`.
- Retry classes keep 0.46 behavior: every former `Instance` becomes `Transient` (token fetch failure,
  `read_idle_error`), except `token_header` — an invalid header value is deterministic, so it is
  `Permanent` (it was retried pointlessly before).
- `Fake` / `Capture` test doubles move to the new trait; matches on `Instance` become
  `Transient`/`Permanent`; drop `::<Bytes, Bytes>` turbofishes.

### 3. Redaction

Vendor 0.46's `redact::json_text` (and its private helpers `closing_quote`,
`escaped_may_hold_secret`, `is_token_byte`, `may_be_secret`) into the existing `fontaine-sdk/src/core/redact.rs` (the bug-report scrubber), `pub fn json_text(&str) ->
Cow<str>`, calling 0.47's public `rig_core::redact::text` for each string literal. Its JSON framing is
byte-preserving, but per-string redaction now follows 0.47's `redact::text` (whose rules changed), so some redacted strings may differ; exact-match tests hit by those rules are updated (re-serializing is not byte-preserving). Keep its doctests as unit tests. Header comment credits rig-core (MIT)
for the origin. Callers: `claude_subscription/protocol.rs:903`, `fontaine/src/telemetry/content.rs:92`.
Update the `core/redact.rs` module doc (lines 1–3, "scrubs text for bug reports") to cover the telemetry and
provider-evidence callers too.

### 4. Compaction

Fontaine keeps its own triggers and gate; rig-memory 0.47.2 supplies cut, request and apply.

- **`CompactReason`** becomes Fontaine's own enum in `core/session.rs` with the same three variants
  (`Asked { focus }`, `Threshold`, `Overflow`) and derives; the TUI and tests import it from
  `fontaine_sdk::core::session`. (SDK-visible type change → CHANGELOG.)
- **Policy state** (`Session.policy: CompactionPolicy`) is replaced by `summary_cap: u64`, always
  set: `SUMMARY_TOKENS (32_000).min(autocompact_window / 4 when set)` (recomputed by
  `set_autocompact_window`), plus constants `KEEP_RECENT_TOKENS = 20_000`.
  `compaction_policy()` and `fitted_policy` go.
- **`compact_via`** keeps its shape and guards (unknown spec, threshold check, load, veto):
  1. Preparation: `Asked` → `first_kept = rig_memory::find_cut_point(messages, (summarized_prefix(&conv),
     len), 1, false)` (the nearest allowed cut at or after the newest non-empty message, so the newest
     message stays as in 0.46) then `prepare_compaction_at(&conv, first_kept)`; `Threshold` →
     `prepare_compaction(&conv, keep, false)`; `Overflow` → `prepare_compaction(&conv, keep, true)`,
     where `keep = spec.input_limit().map_or(KEEP_RECENT_TOKENS, |l| KEEP_RECENT_TOKENS.min(u64::from(l) / 4)).min(summary_cap)`
     (0.46's `CompactionPolicy::keep`). `None` → `Skipped`.
  2. PreCompact gate runs as today; its focus and the `Asked` focus join the instructions (step 3).
  3. rig's `with_focus` emits ONE `\n\nAdditional focus: {instructions.trim()}`, so `instructions` is
     built in this order: the `Asked` focus (if any), then the hook focus (prefixed with
     `\n\nAdditional focus: ` only when `instructions` already holds a non-empty `Asked` focus; otherwise
     `instructions` starts with the bare hook text), then the evidence rules (`EVIDENCE_RULES`, + `UPDATE_RULE` when
     `prep.previous` holds a summary) as a trailing block. The rules are
     reworded heading-neutrally (labelled sub-lists "at the end of the summary", no heading names, e.g.
     no "Critical context" or "the six headings"). `append_to_instruction` goes.
  4. Requests: `Asked` makes ONE `summary_request` over `to_summarize` followed by `turn_prefix`
     (concatenated) whenever that concatenation is non-empty, with no `turn_prefix_request` and no
     `merge_split_turn`, so `/compact` stays one model call. `Threshold`/`Overflow`: `summary_request(&prep.to_summarize,
     (prep.previous.as_ref(), &instructions), spec, None)` when `to_summarize` is non-empty;
     `turn_prefix_request(&prep.turn_prefix, &instructions, spec, None)` when `turn_prefix` is
     non-empty (the split-turn two-call path). `instructions` also states the cap ("Keep the summary
     under N tokens.", N = `summary_cap`) so the model aims under it, and each request's `max_tokens`
     is clamped to it: `request.max_tokens = request.max_tokens.map(|m| m.min(cap))`; when that is None and
     `spec.context_window` is known, `Some(rig_memory::clamp_max_tokens(spec, input, cap))` where `input` is
     `rig_memory::request_tokens((None, None), &request.chat_history, None)` (in 0.47 the preamble is a
     `Message::System` inside `chat_history`; `CompletionRequest` has no preamble field); when neither the
     output limit nor the window is known, `max_tokens` stays unset, as in 0.46
     (0.47 asks for the full output limit, and a cap enforced only through `max_tokens` would make
     the model hit the limit and `summary_text` reject it as truncated). With a separate summarizer,
     clear `request.options.cache`, `options.cache_key` and `cache_points` before calling it, as today
     (session.rs ~683-689): `summarization_request` builds options from the main model's spec, and a
     different provider can refuse its explicit no-cache option. With the main model as summarizer, send
     the request as rig builds it. An `UnsupportedOption` error warns and fails like a plan error did.
  5. Calls run sequentially through `summarizer.call`; fall-through and failure handling as today.
     Usage of both calls is summed for `CompactResult`. On the split-turn path, once a call has answered,
     every later `CompactResult::Failed` (including `falls_through: true`) carries the usage summed so far;
     `usage: None` is only for the call's own error before anything answered.
  6. Text: `summary_text(&resp, "summarization")` / `"turn prefix summarization"`; combine with
     `merge_split_turn(history, prefix)` when a turn was split, where `history` is the first call's
     `summary_text` when `to_summarize` is non-empty, else `no_history(prep.previous.as_ref())`.
  7. `state = SummaryState { summary, read_files: prep.files.read_files, modified_files:
     prep.files.modified_files }`; `apply_summary(&mut conv, &prep.replaces, &state)`; save; reset.
- **`replace_conversation`** drops the `COMPACTED` aside carry-over (the summary entry carries its
  state); it still removes all asides on `/clear` and rewind.
- **`export::compaction_summaries`** returns the ids of the leading `summarized_prefix(conv)` entries
  (all by `summary_author()`); this also labels 0.46-era summaries.
- **`context.rs`**: drop the `TokenCounter` import; `ToolServerError` → `ProviderError` in the
  `Tools` variant. Its prompt, instruction and tool rows keep using rig's `HeuristicTokenCounter` (bytes/4
  + 4 tokens per message); only the messages row uses `estimate_tokens`. Update the module doc (lines 1–2)
  accordingly.
- `window_trigger`, `autocompact_at`, `over_threshold` are unchanged; `before`/`after` use 0.47's
  `estimate_tokens` (values shift; see Behavior changes).

### 5. rig-tools

- `builtins.rs` `*_for` constructors build `root: Root { workspace: Arc::new(Local), base:
  Some(base), confine: confine.confined() }` (keep the existing `seen` sharing). `search.rs` and
  `notebook.rs` call `x.root.place(..)` and `x.root.workspace` where they used the three fields; the
  ls/grep footprints (`builtins.rs` ~76-77 and ~276-277, feeding `search::footprint`) read
  `self.list.root` / `self.search.root` instead of `self.list.workspace` / `self.list.base`. Fontaine's
  own `NotebookEdit` (`notebook.rs` ~445-459) is its own struct and keeps its `workspace`/`base`/`confine`
  fields, so `tools_choke_point.rs` construction of it is unchanged.
- `scope.rs` uses `<dyn Workspace>::resolve` / `::place` on `Local` so `Scope::find` and the confined
  tools keep using one rule; update the module comment naming `fs::place`.
- `core/permissions/targets.rs` `target_state` (~277–280): 0.47's `real_path` follows a dangling link, so
  `resolved` is no longer the link itself and the `is_symlink` check on it stops firing. Before the
  `resolved` checks, walk `scope.written(given)` (the as-given path joined to the primary root, folded
  lexically, links not followed) and each of its ancestors strictly below the primary root; if any has
  `symlink_metadata(..).is_symlink()` and `std::fs::metadata(..)` fails (dangling, or a link loop), return
  `None` so the call goes to the guardian. Keep the existing `is_symlink` check on `resolved` (it still
  catches a loop `real_path` stops at) and reword its comment to say so. The tracked_edit fast path stays
  exactly as narrow as under 0.46: an in-root dangling link never takes it, wherever it points.
- `clip` → `rig_tools::excerpt(line, None, n).kept()` at all six call sites (five files).
- `search.rs`: inline `for_glob`'s "the glob names a hidden part" test; consume `Listed { files,
  failed }` (empty means both empty); match `Observation::Found` where `and_then` was used, treating
  every other variant as not read (today's behavior).
- `notebook.rs`: `write_if(.., Some(&hash))`; replace `args.shown(text)` with `args.show(text)` plus a
  small local `lines_shown(&args, text) -> LinesShown` (first = `args.offset.unwrap_or(1).max(1)`; total = `text.lines().count()`; rig's
  `show` appends a "read on with offset N" note whenever it stops early (`limit`, `MAX_LINES` or the 50 KB
  cap; read.rs ~381–399). Parse only that trailing note: the note may end with ", as this read reached its 50 KB"
  before "]" and may be followed by other trailing notes (CRLF/mixed endings, etc.), so look among the trailing
  note lines of the `show` output for the prefix `[{k} more lines; read on with offset {n}` with `k == total - (n - 1)`; if it parses, count = `n - first`, else
  count = `total.saturating_sub(first - 1)`. Cell text containing "read on with offset" therefore never
  matches, and nothing is derived by stripping trailing `[`-prefixed lines, since notebook renders have their own `[cell N …]` /
  `[output: …]` lines; matching facts.rs:121's fields); update the
  PowerShell substitutions to 0.47.1's `read` text ("`rg -n` in `shell` to locate lines" → "`grep` to
  locate lines"; "Prefer `read` over `cat`, `head`, or `sed`" → "Prefer `read` over `Get-Content` in
  `powershell`").
- `shell_tool.rs`: `Spawn { grace: None, .. }`. `jobs*`: `OutputLine` byte payloads
  (`.into_bytes()` in tests; production code too: `jobs.rs:333` `&piece.text()` and `jobs.rs:1436`
  `OutputLine::Err` bytes; `line.bytes().len()` for lengths).

### Behavior changes (user-visible)

1. `write` refuses to replace an existing file that was not read since the session started or
   changed since it was read (Claude Code parity). The refusal text says "since rig started"; leave
   it (rig's text, model-facing only). The read record is per process: after `--resume`/`--continue`
   a write to an existing file needs a fresh read in the resumed run (`Seen` is not seeded from the
   logged reads).
2. Compaction summaries use pi's section headings and prompts; Fontaine's evidence rules ride along
   as additional focus. Token estimates move from bytes/4 to UTF-16 chars/4, so `/context` numbers
   and the threshold point shift slightly; the 4-token per-message overhead is gone from the trigger count.
   `/context`'s prompt, instruction and tool rows still use rig's byte heuristic.
3. A dangling symlink inside a root is judged by where it points: one leading outside every root is
   treated as an external write (asked / guardian-judged), never as an in-root edit. One whose target is
   a missing path inside the primary root still goes to the guardian in `auto`, as today: it never takes
   the `tracked_edit` fast path.
4. `read` shows a CRLF/mixed line-ending note when the file is not LF.
5. `/compact` keeps the newest message as 0.46 did and makes one model call.
6. 0.46's input character budget and overflow halving are gone: a smaller separate summarizer that
   cannot take `to_summarize` whole fails the compaction.

## Implementation Steps

1. Bump the seven pins in `rust/Cargo.toml`; `cargo update -p` as needed; confirm `rmcp` resolves.
2. Transport (§2) and `read_idle_error`; make `transport.rs` compile (its tests run in step 8).
3. `core/redact.rs` (§3); wire both callers.
4. `context.rs` (`TokenCounter`, `ToolServerError`).
5. Compaction (§4): `CompactReason`, `compact_via`, `set_autocompact_window`, `replace_conversation`,
   `export.rs`; update `goal.rs`, the TUI command and tests' imports.
6. rig-tools (§5): builtins, scope, search, notebook, jobs, mcp/output, shell_tool.
7. `cargo check --workspace --all-targets`, then fix the `fontaine` / `fontaine-tui` errors that
   surface (telemetry content, TUI transcript/commands).
8. Tests: update and add (see Testing Strategy); run the full CI command set from AGENTS.md (its
   `cargo nextest run` includes `fontaine/tests/cassettes.rs`). If cassette replay fails on a wire-shape
   change, stop: re-recording needs live keys (human step) — report it as blocked rather than weakening
   the test.
9. Docs, CHANGELOG, master-plan Decisions lines.

## Files to Modify

- `rust/Cargo.toml`, `rust/Cargo.lock`
- `rust/fontaine-sdk/src/core/{transport.rs,session.rs,export.rs,context.rs,redact.rs}`
- `rust/fontaine-sdk/src/core/permissions/targets.rs` (`target_state`: add the as-given-path dangling-link
  walk before the `resolved` checks; reword the :277–280 comment as covering the link-loop case)
- `rust/fontaine-sdk/src/core/providers/claude_subscription/{mod.rs,protocol.rs}`
- `rust/fontaine-sdk/src/core/agent/goal.rs`
- `rust/fontaine-sdk/src/tools/{builtins.rs,scope.rs,search.rs,notebook.rs,shell_tool.rs,jobs.rs,jobs/cut.rs,jobs/tools.rs,jobs/tests.rs,mcp/output.rs}`
- `rust/fontaine/src/telemetry/content.rs`
- `rust/fontaine-tui/src/ui/commands/context.rs`, `rust/fontaine-tui/src/transcript.rs` (+ tests)
- Tests: `rust/fontaine-sdk/tests/{rewind,lifecycle_hooks,ledger,permissions_auto,tools_choke_point}.rs`,
  `rust/fontaine-sdk/tests/permissions_fast_edits.rs` (~294
  `a_dangling_symlink_out_of_the_root_goes_to_the_guardian`: re-check; add the in-root dangling case
  next to it), and the tests that overwrite an
  existing file without reading it first: `rust/fontaine-sdk/tests/scope.rs:951` (`outside/x.txt`
  precreated :916), `rust/fontaine/tests/auto_headless.rs:106`, `rust/fontaine/tests/headless_tools.rs:504`
  (`.bashrc` precreated :464), and any other the run finds. In `scope.rs` (~916–951) and
  `auto_headless.rs` (~106–130), stop precreating `outside/x.txt` and assert the write created it while
  `swapped/x.txt` is unchanged (the `ResolveThenRetarget` gate / judge mock retargets the link per
  call, so an added read would panic or swap the link). In `headless_tools.rs` (~464–504), add a read
  first, script a second judge verdict for it, and shift the `decisions[]` assertions.
- `docs/tools.md` (write rule), `tasks/design/permissions.md` (~49, `rig_tools::fs::place`),
  `tasks/design/research-findings.md` (~232), `docs/tui.md` (~905), `docs/telemetry.md` (~106),
  `docs/headless.md` (~170), `CHANGELOG.md`, `tasks/fontaine_harness_plan.md`

## Decisions

- 2026-12-19: Evidence rules are passed as rig's additional-focus instructions rather than copying pi's prompt.
- 2026-12-19: No input budget on the summary request: 0.47 sends `to_summarize` whole (Behavior change 6).
- AFK: 2026-12-19: An in-root dangling symlink stays with the guardian (never `tracked_edit`): `target_state` checks the as-given path and its in-root ancestors with `symlink_metadata` before resolving, so a dependency bump does not widen a fast path.
- AFK: 2026-12-19: `write`'s read-first `Seen` stays per runtime and is not seeded from logged reads on `--resume`/`--continue` (stricter; Claude Code parity unverified, recorded in the master plan's Tools Decisions).
- Implementation: 2026-12-19: rig 0.47 sends the Gemini key in `x-goog-api-key` instead of `?key=`, so `Decoration::strip_key_param` also removes that header (the Databricks bearer must be the only credential) and `models.rs` matches the header.
- Implementation: 2026-12-19: rig 0.47 reports an answer that misses the output schema as `PromptError::OutputSchemaMismatch`, so the guardian, evasion review, goal evaluator and the structured retry treat it as an unparseable answer (with the rejection note), not an unreachable model.
- Implementation: 2026-12-19: when the main model is the summarizer and its catalog entry refuses `none` cache retention (always-on caching), the summary request drops `options.cache`, since rig's summary request asks for it explicitly.
- Implementation: 2026-12-19: rig-tools 0.47 no longer lists the output-limit line among `split_status` statuses, so that assertion was dropped from the `cut` test; `runaway_line` is unchanged.

## Documentation

- `tasks/design/permissions.md` (~49): `rig_tools::fs::place` → `<dyn Workspace>::place` / `Root::place`.
- `tasks/design/research-findings.md` (~232): rig-tools file tools hold a `Root { workspace, base, confine }`, and
  `Root::place` / `<dyn Workspace>::place` resolve paths (`fs::place` and the per-tool `confine` field are gone).
- `docs/telemetry.md` (~106-107, "around the summarizer call") and `docs/headless.md` (~170–173, "compacted by a
  summarizing call"): make both mentions of the call plural (a split-turn compaction makes two).
- `docs/tui.md` (~905) and the `core/context.rs` module doc: the messages row counts the way the compaction
  trigger does; the prompt, instruction and tool rows use rig's byte heuristic.
- `docs/tools.md`: `write` refuses to replace a file not read first (or changed since), and the read
  record does not survive `--resume`/`--continue` (re-read before writing an existing file); a dangling
  link leaving a root is judged by where it points (external write: asked / guardian-judged); `read` shows a CRLF/mixed line-ending note.
- `CHANGELOG.md` under Unreleased:
  - `**Breaking for SDK embedders:**` the SDK now builds on rig 0.47 — `fontaine_sdk::ToolExecutionError`
    (re-exported from `rig_core::tool`, used by `HostTool::call`) comes from rig-core 0.47, so
    embedders depending on rig-core directly must move to 0.47; `core::session::CompactReason` is
    Fontaine's own type, no longer `rig_memory::CompactReason`.
  - Changed: the `write` read-first rule, compaction summary format, dangling-symlink routing (external write),
    `read` CRLF/mixed line-ending note, token estimates (bytes/4 → UTF-16 chars/4, the 4-token per-message overhead gone from the trigger count; `/context` numbers and
    the threshold point move slightly).
- Master plan `## Decisions`, Sessions subsection: a dated line recording that compaction runs on
  rig-memory 0.47's pi pipeline with the evidence rules as additional focus and `/compact` keeping the newest message; the same line
  records that the PreCompact gate now runs after `prepare_compaction` returns a preparation,
  superseding the Extensibility subsection's (#29) line's `plan_summary` reference. MCP subsection: a dated line that the (#34) and (#613) rig limits still hold in
  0.47.2. Tools subsection: a dated line that `write`'s read-first record (`Seen`) is per runtime and
  not seeded from logged reads on `--resume`/`--continue`, so a resumed run re-reads before writing an
  existing file — Claude Code's behavior for resumed sessions is unverified (the stricter choice was
  kept). Permissions subsection: a dated line that an in-root dangling symlink stays off the
  `tracked_edit` fast path under 0.47's link-following `real_path`.

## Testing Strategy

Unit and integration (no live APIs):

- `transport.rs`: existing tests ported; add one asserting `name_cause` keeps `Transient` as
  `Transient` and `Permanent` as `Permanent` (retry class is load-bearing and silent), and one that the
  URL is still scrubbed.
- `core/redact.rs`: the 0.46 doctest cases as unit tests (secret in an escaped string redacted,
  borrowed when nothing to redact, keys untouched, unterminated string left as is), plus the 0.46
  unit-test case where a `\u0041`-escaped letter is decoded before the secret search (rig-core 0.46.0
  `redact/tests.rs` ~157–183).
- `session.rs`: replace the prompt test with one asserting the built summary request contains the
  evidence rules and, with a previous summary, the update rule; `Asked` keeps only the newest message
  (conversation after compaction = one summary entry + the newest message kept) with exactly one
  model call (`request_count()==1`, as `tests/ledger.rs` asserts); `Threshold` keeps a tail; a split
  turn under `Threshold` makes two model calls and sums usage (mock model with two turns); the
  `summary_cap` caps `max_tokens`; a spec with a window but no `max_output_tokens` gets a `max_tokens` fitted
  to the window, and a spec with neither gets none; a two-turn mock where the second turn errors asserts
  `Failed { usage: Some(_) }` with the first call's usage; a 32k model with no `autocompact_window` keeps at most `input_limit / 4`. The unit tests
  `a_small_window_leaves_the_summarizer_a_budget` (~1218) and `large_window_keeps_default_limits` (~1280)
  are deleted with `fitted_policy`.
- A `Threshold` compaction whose PreCompact hook returns focus produces a request containing
  `Additional focus: <hook>` exactly once. The `Additional focus: <focus>` assertions in `fontaine-sdk/tests/lifecycle_hooks.rs`
  (~1170) and `fontaine-tui/tests/tui.rs` (~1768) stay unchanged.
- A 0.46-era session fixture: a conversation log carrying a `rig.compaction` aside and an old-framed
  summary entry loads, `compaction_summaries` labels it, and a further compaction succeeds — this is
  the on-disk compatibility path users hit on upgrade, and its failure would be silent data loss.
- `tests/rewind.rs`: replace the `undo_summary` assertion with `summarized_in_log` showing the
  compaction before the rewind point still records what it replaced; summary state survives rewind.
  Both rewind tests (rewind.rs:415 and :473) switch from `rig_memory::CompactReason` to
  `fontaine_sdk::core::session::CompactReason`; the second asserts
  `summarized_in_log(&session.store(), CONVERSATION_LOG)` maps the restored summary's id to the
  pre-compaction entries.
- `export.rs` tests: `apply_summary(&mut c, &replaces, &state)`; rewrite the assertion at
  `export.rs` ~827–829 (a plain `summary_author()` entry at index 0 reads as Note): a leading entry by
  `summary_author()` is now a compaction summary.
- `notebook.rs`: a render over 50 KB reports `LinesShown.count` equal to the lines actually shown; add
  a case whose render ends in an `[output: …]` line, one cut by `limit`, and one whose cell source
  contains "read on with offset 7" (not mistaken for rig's note).
- `notebook.rs`: a test (all OSes) that the non-POSIX `read` description has no "`shell`" and names
  `powershell`, so a future rig text change cannot silently disable the substitution.
- Containment: extend `permissions_fast_edits.rs:294` (or a `GuardedTool` test) asserting a dangling
  out-of-root write is routed as an external write and creates nothing when denied.
- `permissions_fast_edits.rs`, next to :294: `an_in_root_dangling_symlink_goes_to_the_guardian` — a
  link `dangling -> missing.txt` (target inside the primary root, absent) written in `auto` gets
  `Tier::Guardian` with one guardian call, not `Tier::TrackedEdit`; plus a variant where the dangling
  link is a parent directory (`dir_link -> missing_dir`, write `dir_link/x.txt`).
- Shared `Seen`: a test (pattern near `notebook.rs:1401`) showing a read through Fontaine's notebook
  path lets a later `write` of that file succeed, and that an unread existing file's write is refused.
- Existing suites: everything in the AGENTS.md CI command set, including the evals and cassettes.

## Open Questions

None.

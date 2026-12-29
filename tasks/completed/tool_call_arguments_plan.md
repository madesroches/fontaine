# Tool Call Arguments Beyond the Primary One Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1049

## Overview

A tool call's card shows one argument (the first of `SUMMARY_KEYS`, or the job id, or the raw
argument JSON when there is no such key) and nil where the rest are concerned. An `ls` that asked
for `depth: 1`, a `shell` with `timeout_secs`, a `grep` with `-i` — none of them appear on any
surface, and a permissioned call such as a `shell` with `timeout_secs` reaches the approval prompt
with its arguments hidden. This plan keeps every argument when the `ToolCall`
event arrives (redacted and capped like tool output), shows the arguments the call line does not
already carry as `key: value` rows in the transcript view, the screen-reader card print and the
approval prompt, and carries the same rows over the `fontaine-remote` wire so an attached terminal
and the Android app show them too. The compact transcript stays as it is.

## Current State

- **Event** — `SessionEvent::ToolCall { id, tool, args: Value }`
  (`rust/fontaine-sdk/src/core/turn.rs:48`). The transcript drops everything but two derived
  strings.
- **Transcript** (`rust/fontaine-tui/src/transcript.rs`):
  - `SUMMARY_KEYS = ["command", "path", "file_path", "url", "pattern", "query"]` (line 167).
  - `summarize(tool, args)` (169) is the one-line card summary; `call_text(tool, args)` (201) is the
    whole call the card keeps in `Entry::Tool.call` (line 80). Both take the first `SUMMARY_KEYS`
    string, the `id` of a `job_output`/`job_cancel`, the counts of a `todo_write`, or
    `args.to_string()` when none of those exists.
  - `Entry::Tool` (lines 71-83) holds `id`, `tool`, `summary`, `status`, `ordinal`, `call`,
    `output`, `diff`. `on_event`'s `ToolCall` arm (792-805) builds it.
  - `tool_lines` (1698) draws the card. `call_rows` (1747) prints `call` under the header only when
    the card is `wide` (multi-line or too long for one row): all rows when `full`, the first
    `CALL_ROWS` (3) otherwise. `entry_lines` (1562) calls it with `full = false` (the compact
    transcript and scrollback); `verbose_render` (1021) calls it with `full` false only for a card
    the view has folded.
  - `keep_output` (217) redacts with `display_text` then clips head and tail at `OUTPUT_KEEP_BYTES`
    (64 KiB) with `clip_middle` (254); `clip_middle`/`clip_bounds` (236-259) are private here.
- **Screen reader / linear** (`rust/fontaine-tui/src/linear.rs`): `label` (226) prints the compact
  one-line entry with the output tail; `expanded_card` (317) prints a settled card whole and is
  what Ctrl-O prints in screen-reader mode (`transcript_print`, 381) and what Alt+PgUp prints.
- **Approval prompt** — `ApprovalRequest` (`rust/fontaine-sdk/src/core/permissions/approver.rs:18`)
  carries the raw `args: Value` and a `summary` built by `permissions::summarize(tool, args)`
  (`rust/fontaine-sdk/src/core/permissions.rs:454`): per-tool keys (the command with its `cwd`,
  the path, the URL, the query, `lsp`'s operation and position, the `ask_user_question` headers)
  falling back to `args.to_string()`. `Approval::body`
  (`rust/fontaine-tui/src/approval.rs:288`) prints only `summary`, the diff preview and the reason.
  The SDK builds the request in `permissions/prompt.rs:484`.
- **Remote wire** — `mirror::Entry::Tool` (`rust/fontaine-remote/src/mirror.rs:146`) carries
  `summary`, `call`, `output`, `diff`; `mirror::Dialog::Approval` (352) carries `tool`, `summary`,
  `reason`, `choices`, `preview`, `proposed_rule`. The host serializes from `transcript::Entry`
  (`to_wire`, `rust/fontaine-tui/src/remote/event.rs:190`), caps every text field at `FIELD_CAP`
  (256 KiB) in `capped` (94) / `capped_dialog` (50), and builds the dialog in
  `App::device_dialog` (`rust/fontaine-tui/src/app.rs:2447`). An attached terminal decodes the
  wire entry back through `from_wire` (`rust/fontaine-tui/src/remote/client_ui.rs:129`) and the
  dialog through `install` (372), which builds a local `ApprovalRequest` with `args: Value::Null`.
- **Android** — reads `fontaine_remote::mirror::Entry` directly. `select::blocks`
  (`rust/fontaine-android/src/select.rs:160`) draws a tool block as `[tool] summary - mark`, the
  failed/denied reason, up to `TOOL_OUTPUT_LINES` (6, line 13) lines of output and the waiting tail;
  `mirror::view` (`rust/fontaine-android/src/mirror.rs:510`) maps the approval dialog to
  `DialogView::Approval`, which `ui/overlays.rs:700` draws as title, summary, reason, diff and the
  offered choices.
- **Docs** — `docs/tui.md` promises the transcript view shows "each tool call with every row of its
  command or arguments" (line 1478) and describes the approval prompt's summary and diff
  (lines 680-700); `docs/android.md` describes the docked approval card and the copy of selected
  blocks.

## Design

### 1. One formatter for a call's arguments (SDK)

`fontaine_sdk::core::preview` gains the shared pieces, so the SDK's approval prompt and the TUI's
transcript format arguments identically:

```rust
/// Most bytes of a call's argument rows kept, like a tool result.
pub const ARG_KEEP_BYTES: usize = 64 * 1024;

/// The head and tail `clip_middle` keeps of `safe`, or `None` when the whole string fits.
pub fn clip_bounds(safe: &str, keep: usize) -> Option<(usize, usize)>;

/// `safe` clipped to its head and tail at `keep` bytes, on line boundaries; `clipped` says
/// whether anything was dropped. `safe` must already be redacted: a cut can leave a credential
/// prefix nothing recognises.
pub fn clip_middle(safe: String, keep: usize) -> (String, bool);

/// The arguments of a call as `key: value` rows, one per top-level entry whose key `shown` does
/// not name: a string value printed raw (so a Windows path stays readable), any other value as
/// compact JSON. Every row is made safe to paint with `display_text` (control characters blanked,
/// credential-shaped text redacted); the joined rows are clipped with `clip_middle` at
/// `ARG_KEEP_BYTES`, and a clipped result ends with the row
/// `… clipped: only the start and end of the arguments are kept`. Empty for a non-object.
pub fn arg_rows(args: &Value, shown: &[&str]) -> String;
```

- `clip_middle`/`clip_bounds` move out of `transcript.rs` with `keep` as a parameter; `keep_output`
  and `keep_reasoning` pass `OUTPUT_KEEP_BYTES` and keep their own constant (64 KiB, the same
  value; the two are independent budgets), and `finish_streaming` calls `clip_bounds(&safe,
  OUTPUT_KEEP_BYTES)` directly to remap its card's settled boundary.
- The clip notice is a row in the returned string, not a separate flag: the card, the expanded
  card, the approval prompt and the wire print the rows whole, so the notice comes with them.
  Android prints only the first `TOOL_ARG_LINES` rows and marks the rest `… N more rows`, which
  stands in for the notice whenever the notice row is past them.
- Rows follow the argument object's order, which `serde_json`'s `preserve_order` keeps as the
  model sent it.
- A multi-line value (a command, a file body) stays multi-line inside its row: continuation lines
  are indented with the rest of the row by the renderer and carry no key.
- A value that is an array or object prints as compact JSON on its single row.

### 2. Which arguments the call line already shows

**Transcript.** `transcript.rs` gains

```rust
/// The argument keys `call_text` already prints in the call line; `None` when the call line is
/// the whole argument object, so nothing is hidden, and empty when the call line shows counts
/// derived from an argument (`todo_write`) whose value is not shown verbatim.
fn shown_keys(tool: &str, args: &Value) -> Option<Vec<&'static str>>;
```

mirroring `call_text`: a `todo_write` with a `todos` key → `Some(vec![])` (the call line shows
only its task and done counts, so the `todos` row still prints); a `job_output`/`job_cancel`
with an `id` → `Some(vec!["id"])`; the first of `SUMMARY_KEYS` present as a string →
`Some(vec![key])`; else `None`. Then

```rust
fn keep_args(tool: &str, args: &Value) -> String {
    shown_keys(tool, args).map_or_else(String::new, |keys| preview::arg_rows(args, &keys))
}
```

`summarize` and `call_text` are untouched (their outputs are pinned by existing tests). The raw-JSON
fallback already shows every argument in the call line, so it produces no rows.

**SDK approval prompt.** `permissions::summarize` is split so the keys it renders are stated once,
beside the text they feed:

```rust
/// The summary line and the argument keys it already shows; `None` for the keys when the line is
/// the whole argument object.
fn summary_parts(tool: &str, args: &Value) -> (String, Option<Vec<&'static str>>);

/// `args` as `key: value` rows for the keys the summary line does not show; empty when it shows
/// them all.
pub fn other_args(tool: &str, args: &Value) -> String;
```

Each arm names the keys it reads, and a secondary key only when the line printed it: shell class
and `powershell` → `["command"]` plus `"cwd"` when it is a string;
`read`/`write`/`edit`/`notebook_edit` → `["path"]`; `lsp` → `["path"]` and, per call, only what
its line printed — `"operation"` when it is a string, `"line"` and `"character"` together when
both are numbers; `webfetch` → `["url"]`; `websearch` → `["query"]`; `memory` → `["topic"]`;
`glob`/`grep` → `["pattern"]` plus `"path"` when it is a string; `ls` → `"path"` when it is a
string; `advisor` → `["question"]`; `ask_user_question` → `["questions"]`. When an arm's key is
missing or not a string it falls back to `args.to_string()` with no keys (no rows), as does every
other tool, with two exceptions that keep `summarize`'s current text: `ls` always yields its text
(`path` or `"."`) and never falls back, with keys `["path"]` only when `path` is a string, and
`ask_user_question` yields keys `["questions"]` only when at least one question has a string
`header` and otherwise falls back to `args.to_string()` with no keys. `summarize` returns the first
element; `other_args` returns `preview::arg_rows(args, shown)` or the empty string.

`ask_user_question`'s `questions` counts as shown: its headers are the summary, and the dialog that
carries the bodies is the question dialog, not the approval prompt.

`ApprovalRequest` gains

```rust
/// The call's other arguments, one `key: value` row per line, redacted and capped, so a prompt
/// shows the whole call; empty when the summary shows them all or from a device that was sent
/// none.
pub arg_rows: String,
```

filled in `permissions/prompt.rs` from `other_args(call.tool, &args)`. Every construction site
gets `arg_rows: String::new()` unless it can do better: `client_ui::install` passes what the wire
sent (see §5).

### 3. The transcript keeps them

`transcript::Entry::Tool` gains, after `call`:

```rust
/// The call's other arguments: one `key: value` row per argument the call line does not show,
/// made safe and capped at `ARG_KEEP_BYTES`; empty when the call line shows them all.
#[serde(default)]
args: String,
```

`on_event`'s `ToolCall` arm fills it with `keep_args(&tool, &args)`. The clone `settle` pushes as a
follow-up carries it, as every other field does.

`tool_lines` prints the rows when `full` (the unfolded card in the transcript view), after the call
rows and before the denial reason, diff or output: each line of `args` (the clip-notice row
included) wrapped at `width - 4` and pushed as `Line::raw(format!("    {row}"))`, the same indent
and style as the call rows. It prints even when the card is not `wide` — a short call has its rows
too. The compact transcript (`full` false) is unchanged: no rows, no marker.

### 4. Screen reader and the Alt+PgUp card

`linear::expanded_card` prints `args`'s lines under the call lines, one per line, the clip-notice
row included. `linear::label` (the compact settled line) keeps its `· cut` marker and adds a
non-empty `args` to its `cut` condition, so a settled call with hidden argument rows is marked as
cut on the screen-reader line.

### 5. Approval prompt, host and device

- `Approval::body` (`approval.rs`) prints `request.arg_rows`, wrapped at `width`, between the
  summary and the diff preview when it is not empty, the clip-notice row included.
- `mirror::Dialog::Approval` gains

  ```rust
  /// The call's other arguments, one `key: value` row per line; absent from an older host.
  #[serde(default)]
  args: String,
  ```

  `App::device_dialog` fills it from `approval.request.arg_rows`; `capped_dialog` caps it at
  `FIELD_CAP` like every other text field; `client_ui::install` puts it back into the device's
  `ApprovalRequest.arg_rows`, which the device's `Approval::body` then shows. A device prompt for a
  call with no hidden arguments is unchanged, and an older host's dialog decodes with `args` empty.

### 6. The wire entry and the Android app

- `mirror::Entry::Tool` gains, after `call`:

  ```rust
  /// The call's other arguments, one `key: value` row per line, redacted and capped; empty from
  /// an older host.
  args: String,
  ```

  Serialized like `call` (always present, `""` when empty); decoded with `text_of(field("args"))`
  so a host that predates the field leaves it empty. `to_wire` copies it, `capped` caps it,
  `from_wire` copies it into the terminal's `transcript::Entry::Tool`.
- **Android transcript.** `select::blocks`' tool arm adds the first `TOOL_ARG_LINES` (6) lines of
  `args` as a dim part (`ColorTag::Dim`) right under the header line, with `… N more rows` when
  cut. The args part is pushed before `let copy = joined(&parts)`, so the rows are copied with
  the call. An entry from an older host has empty `args` and no part.
- **Android approval.** `DialogView::Approval` gains `args: &'a str`, filled by `mirror::view` from
  the dialog; `ui/overlays.rs` draws the first `TOOL_ARG_LINES` (6) lines of `args` wrapped under
  the summary, with `… N more rows` when cut, before the reason and diff. The diff preview stays
  capped at 12 lines. The dock is fitted to at most 60% of the safe height and scrolls past it:
  the six-row cap is the only bound on the argument rows — no per-row ellipsis and no nested
  scroll container — so the dock's own scroll reaches the rows past the six and the choice
  buttons, for the same reason the transcript block's are capped.

## Implementation Steps

1. **SDK formatting** — `rust/fontaine-sdk/src/core/preview.rs`: move `clip_bounds`/`clip_middle`
   from `transcript.rs` as `pub fn clip_middle(safe: String, keep: usize) -> (String, bool)`, add
   `ARG_KEEP_BYTES` and `pub fn arg_rows(args: &Value, shown: &[&str]) -> String`, with unit
   tests for raw string values, JSON for numbers/arrays/objects, `shown` exclusion, key order,
   control characters and credential redaction, head/tail clipping on a line boundary with the
   marker row, the empty/non-object cases.
2. **SDK permissions** — `rust/fontaine-sdk/src/core/permissions.rs`: split `summarize` into
   `summary_parts` + `summarize`, add `pub fn other_args(tool, args) -> String`; tests that the
   summary text is unchanged for every arm — including `ls` with no `path` (`"."`) and
   `ask_user_question` with no string header (raw JSON) — and that `other_args` excludes exactly
   the keys each arm shows (shell `cwd`, `ls` `path`, `glob` `path`, `lsp` position when both
   numbers), keeps the non-string ones — a non-string `cwd` on the shell arms, a non-string `path`
   on `glob`/`grep` and on `ls`, an `lsp` call's lone `line` and non-string `operation` — and is
   empty for the fallback, including header-less `ask_user_question`. Add `arg_rows` to
   `ApprovalRequest` (`permissions/approver.rs`) and fill it in `permissions/prompt.rs`.
3. **Transcript** — `rust/fontaine-tui/src/transcript.rs`: switch `keep_output`/`keep_reasoning` to
   `preview::clip_middle` and `finish_streaming` to `preview::clip_bounds`, and switch
   `finishing_a_streaming_card_past_the_bound_remaps_its_settled_boundary` in
   `rust/fontaine-tui/src/transcript/tests.rs` to it too; add `shown_keys`, `keep_args`, the `args`
   field, `on_event`, and the `tool_lines` rendering. Update the `transcript::Entry::Tool` literal in
   `rust/fontaine-tui/src/remote/event.rs`'s `every_entry` test helper.
4. **Linear** — `rust/fontaine-tui/src/linear.rs`: print the rows in `expanded_card` and mark
   `label`'s line `· cut` when they are non-empty.
5. **Approval prompt** — `rust/fontaine-tui/src/approval.rs`: print `request.arg_rows` in `body`;
   update every `ApprovalRequest` literal in the workspace (`rust/fontaine-tui/src/**`,
   `rust/fontaine/src/acp/approver.rs`, `rust/fontaine-sdk/tests/**`,
   `rust/fontaine-tui/examples/live_area.rs`).
6. **Wire** — `rust/fontaine-remote/src/mirror.rs`: add `args` to `Entry::Tool` and
   `Dialog::Approval` (serialize, lenient decode, round-trip and old-host tests);
   `rust/fontaine-tui/src/remote/event.rs`: `to_wire`, `capped`, `capped_dialog`, and the
   `mirror::Entry::Tool` literal in `events_round_trip_through_json`; `rust/fontaine-tui/src/app.rs`:
   `device_dialog`; `rust/fontaine-tui/src/remote/client_ui.rs`: `from_wire`, `install`, and the
   `Dialog::Approval` literal in the `approval_dialog` test helper.
7. **Android** — `rust/fontaine-android/src/select.rs` (`pub(crate) const TOOL_ARG_LINES`, so
   `ui/overlays.rs` can reuse it, and the arg rows part in the tool block),
   `rust/fontaine-android/src/app.rs` (`DialogView::Approval.args`),
   `rust/fontaine-android/src/mirror.rs` (fill it), `rust/fontaine-android/src/ui/overlays.rs`
   (draw the bounded rows in the approval card), `rust/fontaine-android/src/live.rs` (its two
   `Entry::Tool` literals), and the `Entry::Tool` literals in the Android tests.
8. **Docs** — see below.
9. **Checks** — `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo nextest
   run`, `cargo test --doc`.

## Files to Modify

- `rust/fontaine-sdk/src/core/preview.rs` — `clip_bounds`, `clip_middle`, `ARG_KEEP_BYTES`, `arg_rows`.
- `rust/fontaine-sdk/src/core/permissions.rs` — `summary_parts`, `other_args`.
- `rust/fontaine-sdk/src/core/permissions/approver.rs` — `ApprovalRequest.arg_rows`.
- `rust/fontaine-sdk/src/core/permissions/prompt.rs` — fill it.
- `rust/fontaine-tui/src/transcript.rs` — `Entry::Tool.args`, `shown_keys`, `keep_args`, `tool_lines`.
- `rust/fontaine-tui/src/transcript/tests.rs` — tests and helpers.
- `rust/fontaine-tui/src/linear.rs` — `expanded_card`, `label`.
- `rust/fontaine-tui/src/approval.rs` — `body`.
- `rust/fontaine-tui/src/remote/event.rs` — wire direction, caps, test entries.
- `rust/fontaine-tui/src/remote/client_ui.rs` — `from_wire`, `install`, `approval_dialog` helper.
- `rust/fontaine-tui/src/app.rs` — `device_dialog`.
- `rust/fontaine-remote/src/mirror.rs` — `Entry::Tool.args`, `Dialog::Approval.args`.
- `rust/fontaine-android/src/select.rs`, `app.rs`, `mirror.rs`, `ui/overlays.rs` — Android display;
  `rust/fontaine-android/src/live.rs` — `Entry::Tool` literals.
- `rust/fontaine/src/acp/approver.rs`, `rust/fontaine-tui/examples/live_area.rs`,
  `rust/fontaine-sdk/tests/**` — struct literals.
- `docs/tui.md`, `docs/terminal.md`, `docs/android.md`.
- `CHANGELOG.md` — the `## [Unreleased]` entry.

## Trade-offs

- **`key: value` rows with string values raw, not the whole input as pretty JSON.** Pretty JSON
  escapes a Windows path (`C:\\work`) and a multi-line command into `\n` runs, which is what the
  human is trying to read; rows keep the primary argument legible and put each remaining one on its
  own line. Non-string values stay compact JSON so a list keeps one row.
- **The rows live on the entry as one string, not as a `Vec<(String, String)>` or a raw `Value`.**
  The transcript, the mirror and the session's memory stay bounded and already redacted at the one
  moment the arguments are in hand; a raw `Value` on the wire would have to be capped and re-redacted
  on both ends. Key styling is not worth a structured type: the call rows are printed undecorated
  today.
- **The approval prompt shows the rows, and so does the device's.** It is a permission surface:
  approving a call whose arguments are hidden is worse there than in the transcript view. The
  device gets the formatted rows, not the raw arguments, so nothing unredacted or uncapped leaves
  the host.
- **`write`/`edit` content stays in the rows, capped.** Excluding `content` when a diff preview
  exists would mean one more hidden-argument exception to explain, for a call whose diff is only
  the change and not the whole file. The 64 KiB cap bounds it.
- **Which keys are "already shown" is stated twice, once where each summary is built.** The TUI's
  `call_text` (first of `SUMMARY_KEYS`) and the SDK's `summarize` (per-tool) are already two
  different lines; unifying them would change one of the two UIs. Each names its own keys beside
  the text it builds, and a test pins the pairing in both.

## Documentation

- `docs/tui.md`: the transcript view section (line 1476) — an unfolded card shows the call's other
  arguments under the call line, one `key: value` row per argument the call line does not already
  show, string values raw and other values as JSON, control characters blanked, credential-shaped
  text redacted, at most 64 KiB kept with a `… clipped: only the start and end of the arguments
  are kept` row when clipped; the compact transcript is unchanged. The approval prompt
  section (lines 670-700) — rewrite the sentence at 690-692 that says the prompt shows only the
  path when no diff appears to say the prompt shows the call's summary plus the other argument
  rows whether or not a diff appears, and describe the rows under the summary, clip notice
  included, and that a device's prompt shows them too. Screen-reader mode (line 61) — the `· cut`
  marker also covers a call with argument rows, and the Alt+PgUp whole-card print includes the rows.
- `docs/terminal.md`: the screen-reader table — the `tool:`/`tool error:` row's `· cut` condition
  gains non-empty argument rows, and the `Permission Required:` row and the Alt+PgUp whole-card
  print (`tool: <tool> — done`) both gain the call's argument rows after the call's lines and
  before any diff or output.
- `docs/android.md`: the `## In a session` bullets gain one describing a transcript tool block's
  first six argument rows, as its output, with `… N more rows` when cut; the docked approval card
  (around line 168) shows the first six rows and `… N more rows` when cut; the copy enumeration
  (lines 194-195) is corrected to list the argument rows, the failure/denial reason it already
  copies, and the first six lines of output.
- `CHANGELOG.md`: the entry under `## [Unreleased]` for the change — the call's other arguments on
  the transcript card, the approval prompt, an attached terminal and the Android app (#1049).

## Testing Strategy

Unit tests, all deterministic and offline:

- **`core::preview`** — `arg_rows` (order preserved, `shown` excluded, raw strings, JSON scalars and
  arrays, multi-line values, control characters blanked, credential-shape redacted, head/tail clip
  adding the marker row, empty object, non-object) and `clip_middle` at a given `keep`.
- **`core::permissions`** — every `summarize` arm keeps its exact text (the existing tests), including
  `ls` with no `path` (`"."`) and `ask_user_question` with no string header (raw JSON); `other_args`
  per arm, including an `lsp` call with a lone `line`, one with a non-string `operation`, a shell
  call with a non-string `cwd`, and a `glob`/`grep`/`ls` call with a non-string `path`; the fallback
  tool and header-less `ask_user_question` have none.
- **`transcript`** — a `ToolCall` keeps its rows (`ls` with `depth`/`hidden`, `shell` with
  `timeout_secs`, `todo_write` with `todos`); no row repeats the call's key; a raw-JSON-fallback
  call has none; `verbose_render` shows the rows on an unfolded card and not on a folded one or on
  the compact `commit`/`lines` output; a denied call shows them in the view; the rows survive
  settling and a follow-up copy.
- **`linear`** — `expanded_card` prints the rows; `label` prints none and marks the line `· cut`
  when `args` is non-empty.
- **`approval`** — `body` prints the rows between summary and preview, and prints none for an empty
  `arg_rows`; the device path (`client_ui::install` from a `Dialog::Approval`) puts the wire rows in
  the local prompt.
- **`mirror`** — round-trip of `Entry::Tool` and `Dialog::Approval` with `args`; old-host JSON
  without the field decodes empty.
- **`remote/event` and `client_ui`** — `to_wire`/`from_wire` carry `args`; `capped`/`capped_dialog`
  cut an oversized `args`; `a_snapshot_of_every_kind_decodes_without_a_placeholder` (extended to
  carry `args` on its `Tool` entry and dialog) asserts a call's rows cross into the mirror types;
  the Android-side rendering assertion is the `select::blocks` test above.
- **`app`** — `device_dialog` carries the pending approval's `arg_rows`.
- **Android** — `select::blocks` adds the rows (and the `… N more rows` cut at six), omits the part
  when `args` is empty; `mirror::view` fills `DialogView::Approval.args`; the docked approval card
  draws at most six argument rows plus `… N more rows` and keeps its choice buttons within the
  dock's 60%-height clamp with a long `args` (`ui/tests.rs`).

## Manual Verification

1. `cargo run -p fontaine -- --permission-mode manual` in tmux, ask the model to "list the files
   in `rust/` with depth 1 so I can see the crates" and to "run `cargo build` with a 300 second
   timeout", and approve the `shell` call when prompted. Expect the approval prompt to show
   `timeout_secs: 300` under the call line, and Ctrl-O on the settled `ls` card to show `depth: 1`
   with no `path:` row repeated. Why not automated: the prompt's and the view's layout in a real
   terminal, where wrapping and the live area are involved, is what a human has to see; the row
   content itself is covered by the unit tests above.
2. In the same session, `/remote-control-session` to show a ticket, then in a second terminal
   `cargo run -p fontaine -- attach <ticket>` and answer the host's pairing confirmation with a local
   `y`. Ask for one more `shell` call with `timeout_secs` (for example `cargo build` with a 300
   second timeout) and check the attached terminal's approval prompt and transcript view show the
   rows. Why not automated: the two-process attach path is exercised by integration tests for
   content but its terminal layout is not.

## Decisions

- AFK: Android's docked approval card caps a call's argument rows at six (`… N more rows`) and relies on the dock's own scroll, rather than adding a second bound or scroll container.
- Implementation: Added a reasoned `#[allow(clippy::large_enum_variant)]` to `mirror::Entry`, `mirror::Dialog` and `transcript::Entry`, since the new `args: String` pushed them over clippy's threshold and boxing preview fields would change every wire and pattern site.

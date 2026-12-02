# IDE Integration via Agent Client Protocol Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/59

## Overview

Add `fontaine acp`, a subcommand that serves the agent side of the open
[Agent Client Protocol](https://agentclientprotocol.com/) (ACP v1: JSON-RPC 2.0, one message per
line, on stdin/stdout). Any ACP client (Zed, JetBrains AI Assistant, Neovim's CodeCompanion,
`acpx` and others) can then drive Fontaine as an external agent: open sessions in a project
directory, send prompts, stream the answer, tool calls and diffs into the editor, switch the
permission mode, model and effort, cancel a turn, and list, load and close sessions. Claude Code
reaches IDEs through per-IDE extensions; Fontaine reaches them through one protocol, built over
the same headless core that `fontaine -p` and the Claude Agent SDK mode use. Approval prompts —
including the forced prompt for a guardian deny in `auto` and the guardian's explanation — reach
the editor as ACP `session/request_permission` requests, asked exactly where a person at the
terminal would be asked, so the floor, the guardian and the risk-class registry keep gating every
call.

## Current State

- **No ACP or JSON-RPC dependency.** `rust/Cargo.toml` and `Cargo.lock` have neither; MCP uses
  `rmcp` (client features only).
- **Closest precedent: Claude Agent SDK mode** (`rust/fontaine/src/claude_compat/`, #582,
  `tasks/completed/claude_agent_sdk_compat_plan.md`). It is a second stdio surface beside
  `headless-v1` that already has:
  - framed stdin/stdout with correlated requests in both directions (`router.rs`: one reader task,
    one task owning stdout, `Router::request` with `fontaine-N` ids, no timeout, pending requests
    failing on disconnect or `control_cancel`);
  - a host approver (`approver.rs`, `SdkApprover`) installed with `HumanChannel::Delegate`, reached
    only from the pipeline's `ask_human`;
  - runtime `set_permission_mode` (`state.set_mode(mode, AfkSource::Sdk)`, AFK refused),
    `set_model` applied between turns through the `InputSource` (`mod.rs:150-170`,
    `runtime.switch_main_model_for_session`), `interrupt` through `run::Cancel`;
  - host MCP servers injected into the config at the CLI slot (`mod.rs:41 apply_to_config`);
  - `DetachedStdin` (`mod.rs:76`), so a host that keeps the pipe open does not keep the process
    alive.
  It is single-session per process; ACP clients open many sessions in one agent process.
- **Session assembly** (`rust/fontaine-sdk/src/assemble.rs`): `load_config` (`:72`) for a project
  directory, `prepare_session` with `SessionParams{name, id, resume, continue_session, fork}`
  (`:166`), `start_headless(HeadlessStart, prep, tweak)` returning `Started{runtime,
  guardian_login}`, and `headless_project_executables` (`:151`) for the workspace-trust decision
  headless runs take. `rust/fontaine/src/lib.rs:879-925` wraps these for the binary
  (`run_headless`, `start_headless`, `setup_params`); those wrappers take the parsed `cli` and the
  process cwd, so ACP sessions call the `assemble` functions directly.
- **Shared loop** (`rust/fontaine-sdk/src/run.rs`): `run_session<I: InputSource>(options,
  &mut AgentRuntime, data_dir, guardian_login, input, &mut dyn EventSink, &Cancel) -> u8`
  (`:1086`); `EventSink` (`:79-108`: `session_start`, `turn_start`, `event(session_id,
  &SessionEvent)`, `result`, `notice`, …); `InputSource::next(&mut self, &mut AgentRuntime)`
  (`:125-152`), which can apply commands between turns; `Cancel` (`:157-197`).
- **Turn events** (`rust/fontaine-sdk/src/core/turn.rs:38-69`): `AssistantDelta`, `Assistant`,
  `ReasoningDelta`, `Reasoning`, `ToolCall{id, tool, args}`, `Decision(DecisionRecord)` (gate
  decision with the guardian's rule and explanation), `ToolPreview{id, preview: DiffPreview}`
  (always before that call's result), `ToolResult{id, tool, success, text}`, `Usage`. Todos are a
  `todo_write` `ToolCall` with `{todos: [{content, status}]}` (`tools/todo.rs`). Subagent events are
  not streamed.
- **Approvals** (`rust/fontaine-sdk/src/core/permissions.rs`): `ApprovalRequest{tool, agent,
  agent_name, tool_use_id, args, summary, tier, reason, offers: Offers{session, always},
  proposed_rule, preview: Option<DiffPreview>}` (`:58-77`); the guardian's explanation is folded
  into `reason` (`:3042-3087`); `offers.always` is false under `Delegate` (`:3144-3149`). `Answer`
  is `AllowOnce | AllowSession | AllowAlways | AllowUpdated{…} | Deny{feedback}`. `Approver` also
  carries `ask_user`, `elicit`, `elicit_url`, `notice`, `warn`, `guardian_unavailable`,
  `usage_paused` with defaults.
- **Sessions store** (`rust/fontaine-sdk/src/core/session.rs`): `list(data_dir, root)` →
  `SessionInfo{id, name, first_prompt, updated, primary_root, branched_from}` (`:1030`), `resolve`
  (`:1117`); the conversation log is read with `load_async(store, CONVERSATION_LOG)`. There is no
  "replay as events" API.
- **Modes**: `PermissionMode` = `manual | acceptEdits | dontAsk | auto | afk`
  (`core/config.rs:213`); `SessionState::set_mode`, `set_effort` (`core/gate.rs:606,698`). Model
  listings: `Roles::from_config`, `model_listings`.
- **Docs**: `docs/headless.md`, `docs/agent-sdk.md`, `docs/embedding.md`, `docs/remote.md` cover
  the sibling surfaces. The parity matrix (`research/research-claude-code-parity.md:411`) lists IDE
  integration as missing/backlog; the master plan's TUI decisions record `/ide` as not implemented
  because of this issue (`tasks/fontaine_harness_plan.md:1312`).

## Design

### Surface and process model

```
 ACP client (Zed, …)
   │ stdin/stdout: JSON-RPC 2.0, one JSON object per line
   ▼
 fontaine acp ── Connection (router: reader task + writer task, id correlation)
   │                ├─ agent methods  → Server::handle(method, params)
   │                └─ client requests ← session/request_permission, elicitation/create
   └─ Server: HashMap<SessionId, AcpSession>
        AcpSession = task running run_session(AcpInput, AcpSink, Cancel)
                     over a runtime built by assemble::start_headless
                     with setup.approver = AcpApprover, human_channel = Delegate
```

- `fontaine acp` is a new `Command::Acp(AcpArgs)` in `rust/fontaine/src/cli.rs`, dispatched in
  `lib.rs` right after `load_config`, beside AutoMode/Update/Models (~`:413`), before the
  interactive-terminal check (~`:436`, which would reject pipes) and before the trust prompt. The
  ACP path calls `telemetry::install` (`telemetry.rs:252`) and `export.runtime()` (`lib.rs:547`)
  itself (the tokio runtime comes from `export.runtime()`, not `install`); `Dirs` comes from
  `load_config`. It takes no flags beyond the global ones (`-C/--cd`, `--settings`, `--debug-file`,
  `cli.rs:12-21`): model, effort and mode come from settings and from ACP's own session config.
  The run flags on `Cli` are top-level but not `global` (`cli.rs:33-111`), so clap accepts
  `fontaine --afk acp`; any of them given with `acp` (`--permission-mode`, `--afk`, `--model`,
  `--effort`, `--add-dir` and every other non-global flag left off its default) is a usage error
  naming the flag, exit 2, and ACP's `SetupParams` are built without the `cli`.
  Stdout carries only protocol lines; every diagnostic goes to stderr (clients show it in their
  agent log).
- One process serves many sessions. Each ACP session owns one `AgentRuntime` and one
  `run_session` task. Provider warnings go to stderr in ACP (Decisions): each runtime build calls
  `providers::warn::set_sink(approver.warn)` (`fontaine-sdk/src/core/agent/setup.rs:1134-1141`), so
  ACP calls `providers::warn::set_sink(|m| eprintln!("fontaine: {m}"))` after every
  `start_headless`, with session builds serialized.
- New module `rust/fontaine/src/acp/` (binary crate, beside `claude_compat`):
  - `wire.rs` — JSON-RPC 2.0 framing: `Inbound::{Request{id, method, params}, Notification{method,
    params}, Response{id, result|error}}`, error objects with ACP's codes (`-32700`, `-32600`,
    `-32601`, `-32602`, `-32603`, and `-32002` resource-not-found for an unknown session).
  - `router.rs` — the connection: reader task over `DetachedStdin`, writer task owning stdout,
    `request(method, params) -> Result<Value, RequestError{Disconnected, Cancelled, Client}>` with
    `fontaine-N` ids and no timeout, and dispatch of inbound requests to `Server` on their own task
    so a long `session/prompt` never blocks `session/cancel` or a permission answer.
  - `server.rs` — `initialize`, `session/*` handlers and the session table.
  - `session.rs` — `AcpSession`: build, `AcpInput` (`InputSource`), prompt/cancel/close.
  - `translate.rs` — `AcpSink` (`EventSink`): `SessionEvent` → `session/update`; prompt content
    blocks → prompt text; history replay for `session/load`.
  - `approver.rs` — `AcpApprover` (`Approver`).
- `DetachedStdin` moves from `claude_compat/mod.rs` to a shared `rust/fontaine/src/stdio.rs` so both
  surfaces use it (DRY). The two routers stay separate: their framing, id schemes and error models
  differ (Claude control envelopes vs JSON-RPC).
- Wire types come from `agent-client-protocol-schema` (types and serde only, pinned exactly per
  the workspace's dependency policy), with only stable v1 features enabled. The connection layer
  is Fontaine's own (see Trade-offs).

### Initialization

`initialize` always answers `protocolVersion: 1`,
`agentInfo{name: "fontaine", version}`, empty `authMethods` (credentials are Fontaine's own
accounts; a session whose model cannot sign in fails `session/new` with the same message `fontaine
-p` prints and code `-32603`: with no `authMethods` advertised, auth-required would give the client
no recovery path), and capabilities:

| Capability | Value | Why |
|---|---|---|
| `loadSession` | `true` | history replay from the conversation log |
| `promptCapabilities.embeddedContext` | `true` | `resource` blocks become prompt text |
| `promptCapabilities.image` / `audio` | `false` | Fontaine prompts are text (headless input keeps text only) |
| `mcpCapabilities.http` | `true` | `Transport::Http` exists |
| `mcpCapabilities.sse` | `false` | no SSE transport |
| `sessionCapabilities.list` | `{}` | `session::list` |
| `sessionCapabilities.resume` | `{}` | open without replay |
| `sessionCapabilities.close` | `{}` | ends the runtime, fires `SessionEnd` |
| `sessionCapabilities.additionalDirectories` | `{}` | maps to `--add-dir` roots |
| `sessionCapabilities.delete` | absent | no delete API in the session store |

The client's `clientCapabilities` are stored: `elicitation.form` gates question routing (below) and
`session.notices` gates `notice` updates (the schema forbids sending them otherwise).
`fs` and `terminal` are recorded but never used (Decisions).
`HeadlessStart`/`SetupParams` fields ACP sets by hand: `headless: true`, `afk: false`,
`in_container: false`, `model_override: None`, `budget_name`, `scanner_notice: None`.

### Session lifecycle

- **`session/new{cwd, additionalDirectories, mcpServers}`**: requires an absolute `cwd`
  (`-32602` otherwise). Per session, loads the config for `cwd` with `assemble::load_config`, applies the
  client's `mcpServers` with the same CLI-slot injection `claude_compat::apply_to_config` uses
  (factor that function into a shared helper taking `(name, McpServer)` pairs; ACP `stdio` →
  command/args/env, `http` → url/headers), takes the workspace-trust decision headless runs take
  (`headless_project_executables`), runs `assemble::prepare_session(&PrepareParams{env: Environment
  built from the ACP cwd, add_dirs, session, mode, project_executables, record_resume})`
  (`assemble.rs:353-371`) with a fresh id (`id: None`), then `assemble::start_headless` with a tweak setting
  `approver = AcpApprover`, `human_channel = Delegate`. The start mode is
  `assemble::requested_mode(None, &config, true)` (`assemble.rs:126-138`), passed to `PrepareParams`
  as `session_mode(requested)` (`assemble.rs:142-147`), with `SetupParams.afk = false`; when the
  configured default is `afk` the session starts in `auto` with a stderr line, and that is the
  `currentModeId` reported. `AcpSession` holds the `Option<Scratch>`
  guard (dropping it deletes the scratch dir). `Started.guardian_login` is checked before answering:
  if the session's mode needs the guardian and it is not signed in (`run_session` would return 1 at
  once), `session/new` answers `-32603` with that message instead of success. The
  `headless_project_executables` message (`assemble.rs:151-163`) and `SessionPrep.warnings` go to
  stderr with the `fontaine: ` prefix, and also as `notice` updates when the client advertised
  `session.notices`. Responds `{sessionId, modes, configOptions}`.
- **`session/load{sessionId, cwd, additionalDirectories, …}`**: pre-checks the id with
  `session::resolve(&dirs.data, &config.workspace, id)`, mapping `ResolveError` to `-32002`, starts
  the runtime with `SessionParams.resume` and `record_resume: true`; the request's
  `additionalDirectories` are the session's add-dir roots (the complete list). It then
  replays the stored conversation as `session/update`s before answering: entries typed by the
  user → `user_message_chunk`, using the predicate `render_tail` applies
  (`fontaine-sdk/src/core/export.rs:475-483`: author None or not the summary author, `AuthorKind::User`,
  no title, with `UserContent::Text`; compaction summaries at `:282-293`), factored into a shared
  helper that replay also uses (tool-result user entries have author None too, so the author alone
  is not enough); assistant text → `agent_message_chunk`, reasoning (`AssistantContent::
  Reasoning`, redacted skipped) → `agent_thought_chunk`, each tool use → `tool_call` with status
  `completed`/`failed`, its result taken from the `UserContent::ToolResult` blocks and attached as
  the result text. Replay reads the conversation log; it never re-runs anything.
- **`session/resume`**: as `load` without the replay.
- **`session/list{cwd?, cursor?}`**: `session::list(data_dir, cwd)` newest first, as
  `SessionInfo{sessionId, cwd: primary_root, title: name or first_prompt (truncated), updatedAt}`,
  pages of 50 with an opaque cursor (base64 of the last returned session id); `nextCursor` is omitted
  on the last page.
- **`session/close`**: cancels a running turn, ends the `run_session` task (input EOF), fires
  `SessionEnd` with reason `other`, drops the session. Stdin EOF closes every session the same way,
  then the process exits 0.
- A second `session/new`/`load` for a session id already live in this process answers `-32602`
  ("already open") rather than running two runtimes on one ledger.

### Prompt turn

- **`session/prompt{sessionId, prompt: ContentBlock[]}`**: the blocks are joined into one prompt
  string, in order:
  - `text` → as is;
  - `resource_link{uri, name}` → `@<path>` for a `file://` URI inside a root (the mention syntax the
    TUI uses), else `[<name>](<uri>)`;
  - `resource{uri, text}` (embedded context, e.g. an editor selection) →
    `<context uri="…">\n…\n</context>`; a binary `blob` resource → `-32602`;
  - `image`/`audio` → `-32602` (not advertised).
  The text goes to the session's `AcpInput` queue; the request is answered when that turn's
  `result` reaches `AcpSink::result`, with `stopReason`: `cancelled` when `ResultInfo.interrupted`, `end_turn` for the `Success`
  subtype, `max_turn_requests` for `MaxTurns` (unreachable today, since ACP never sets
  `options.max_turns`, but the spec's own reason for it); every other subtype (`MaxBudget`,
  `Execution`, `UsageLimit`) answers a
  JSON-RPC error `-32603` carrying the result's message (the IDE shows it). A `UsageLimit` result
  ends `run_session` permanently (`run.rs:1247-1250`): the session is then marked ended, later
  `session/prompt`s answer an error naming the usage limit, and `SessionEnd` fires.
- `AcpInput`/`Cancel`: `AcpInput::next` calls `cancel.reset()` when it hands out a prompt;
  `session/cancel` triggers the `Cancel` only while a prompt is running (else a no-op).
  `long_lived()` is true and `is_exhausted()` false, as in `SdkInput`
  (`claude_compat/mod.rs:140-187`); `pending()` is false and `queued_count()` 0, because a queued
  model command must not make `settle` stop notification turns (`run.rs:584-639`). A prompt is
  answered only after running subagents settle.
- One prompt at a time per session: a `session/prompt` while one is running answers `-32602`
  ("a prompt is already running"). Fontaine does not steer an ACP prompt into a running turn,
  because ACP's request/response pairing has no place to report two prompts sharing one turn.
- **`session/cancel`** (notification): triggers the session's `Cancel`, resolves every pending
  client request of that session as cancelled (so a waiting permission becomes a Deny), and the
  running `session/prompt` answers `stopReason: "cancelled"` once the turn is idle. Updates still
  in flight are flushed before that answer, as the spec requires.
- Subagent-notification turns run inside the current `session/prompt`: `settle` runs them before
  `sink.result`, holding back only while input is pending or cancel is set. With one prompt at a
  time, idle job notes stay queued and reach the model with the next prompt (`NotificationStage`).

### Updates (`AcpSink`)

| `SessionEvent` | `session/update` |
|---|---|
| `AssistantDelta(text)` | `agent_message_chunk{text}` |
| `Assistant(text)` | nothing if deltas were sent for it, else one `agent_message_chunk` |
| `ReasoningDelta` / `Reasoning` | `agent_thought_chunk` (same delta rule) |
| `ToolCall{id, tool, args}` | `tool_call{toolCallId: id, title, kind, status: pending, rawInput: args, locations}` |
| `Decision` allow | `tool_call_update{status: in_progress}` |
| `Decision` prompt | nothing (the permission request carries it) |
| `Decision` deny | nothing: a deny normally yields a failed `ToolResult`, whose update is the one emitted. On interrupt, budget or AFK stop the turn future is dropped (`run.rs:452-466`, `:389-397`) and no `ToolResult` comes, so `AcpSink` tracks announced call ids without a result and, in `result` before the prompt is answered, sends `tool_call_update{status: failed}` for each |
| `ToolPreview{id, preview}` | `tool_call_update{content: [diff{path, oldText, newText}]}` |
| `ToolResult{id, success, text}` | `tool_call_update{status: completed\|failed, content: [text], rawOutput}` |
| `todo_write` `ToolCall` | additionally `plan{entries: [{content, priority: medium, status}]}` |
| `Usage` | `usage_update{used, size}` when the context window is known, else nothing |
| `EventSink::notice`, `Approver::notice` / `warn` | `notice{severity: info\|warning, title, description}` update on the session (warning for `warn`), only when the client advertised `session.notices`; else stderr, as when no session is current |

- **Usage**: `AcpSink` reads the context window in `EventSink::turn_start(&AgentRuntime, data_dir: &Path)` from
  `runtime.models.main.completion.spec().and_then(|s| s.context_window)` (an `Option`); `used` is
  the last call's `input_tokens`, which in rig-core 0.46 already counts cache-read and
  cache-creation tokens (`completion/request.rs:680-698`). No update when either is unknown.
- **Title**: the `ApprovalRequest`-style one-line `summary` the pipeline already computes for the
  call (full command, path or URL), prefixed with the tool's Claude-style display name, capped at 120 characters. Computed by
  `fontaine_sdk::core::permissions::summarize` and `claude_compat::translate::wire_name` (moved to
  a shared spot).
- **Kind** is a new column on each descriptor row (positional `const fn row(...)`, so the compiler
  forces a choice for a new builtin), typed by a new SDK-side `ToolKind` enum in
  `tools/descriptor.rs` (`Read | Search | Edit | Execute | Fetch | Think | Other`; the SDK does not
  depend on the ACP schema) that `acp/translate.rs` maps to ACP's `ToolKind`:
  `read`/`job_output`/`read_mcp_resource` → `read`; `glob`/`grep`/`ls`/`lsp` → `search`;
  `edit`/`write`/`notebook_edit` → `edit`; `shell`/`powershell`/`monitor` (shell-class, it runs a
  command) → `execute`; `webfetch`/`websearch` → `fetch`; `todo_write` → `think`; everything else
  (agent, MCP, coordination) → `other`. The existing `every_registered_tool_has_a_descriptor_row_and_its_class`
  test covers the column, and the `rows_are_pinned` tuple (`descriptor.rs:485`) gains a `ToolKind`
  element so each row's kind is pinned.
- **Locations**: the `path` argument of file tools, absolute, so the editor can follow the agent.
  `ToolCallLocation` has only `path` and a 1-based `line` (no offset): a read's `offset` maps to
  `line`.
- **Diff**: ACP's `diff{path, oldText, newText}` means the whole file before and after, with an
  absolute `path` (`tool_call.rs:731-740`); `DiffPreview` holds hunks with context, separated by
  `DiffKind::Gap` rows, a `path` that may be relative, and display-sanitized text (tabs expanded,
  credentials redacted, `core/preview.rs`). Fontaine sends the hunk view, not the whole file
  (Decisions): the path is resolved against the session's primary root to an absolute one; the
  preview is split at `Gap` rows and each hunk becomes its own `diff` item for that path, with
  `oldText`/`newText` rebuilt from its lines (context + removed, context + added), so distant
  hunks never look adjacent; `oldText` is omitted for a newly created file. The text is the
  sanitized display text, never applied by the client (Fontaine writes the file itself). When the
  preview was truncated (`hidden > 0`) a trailing text block says how many lines were left out.
- `AcpSink` drops `Decision`s whose `agent_id != ROOT_AGENT` and ignores `ToolPreview`s for call ids
  it never announced (subagent decisions and previews reach the root feed when
  no agent event sink is installed; `ClaudeSink` ignores every `ToolPreview`, `translate.rs:373`); subagents appear as their parent `agent` tool call, as in
  `headless-v1`.

### Permissions (`AcpApprover`)

- Installed with `HumanChannel::Delegate`, so it is reached only from `ask_human`, after the
  hooks, the floor, the rules, the mode and the guardian; `offers.always` is already false for a
  delegate. Nothing the client answers is written to user settings.
- `approve(request)` sends `session/request_permission{sessionId, toolCall: ToolCallUpdate{
  toolCallId: tool_use_id, title, kind, rawInput: args, content: [text: reason] + [diff from
  preview]}, options}` where `reason` already carries the guardian's rule, explanation and narrower
  alternative for a guardian-deny or escalate prompt. Options:
  - `allow_once` "Allow once" → `Answer::AllowOnce`;
  - `allow_always` "Allow for this session" (only when `offers.session`; the label shows the
    `proposed_rule`) → `Answer::AllowSession`;
  - `reject_once` "Deny" → `Answer::Deny{feedback: None}`.
  Outcome `cancelled`, an unknown `optionId`, a client error or a disconnect → Deny. No timeout,
  as for `can_use_tool`.
- A call without a `tool_use_id` (none today for root calls; defensive) gets a synthetic
  `toolCallId` and a `tool_call` update first, because the spec requires the tool call to be known.
- `ask_user` (the `AskUserQuestion` tool) and MCP form elicitations go to `elicitation/create`
  (form mode) when the client advertised `elicitation.form`; each question becomes one enum (or
  multi-select array) property titled by its `header` with the `question` text as its
  `description`, plus a companion optional string property for the free-text "Other" answer every
  `Question` takes (`tools/ask_user.rs`, `QuestionAnswer.other`, alone or as a note on a choice),
  so the choice property is optional too. Decline/cancel → the tool's existing
  "unavailable/declined" replies. Without the capability: `QuestionReply::Unavailable`, as in
  headless. URL elicitations stay unavailable (no URL elicitation in ACP v1's form-only clients we
  target; a client advertising `elicitation.url` is still answered `ElicitReply::Cancel`, the
  `Approver` default). URL mode exists in ACP v1; Fontaine declines it by choice (Decisions).
- `guardian_unavailable` keeps the default (Deny); `usage_paused` keeps the headless behavior.
- **Modes**: `availableModes` = `manual`, `acceptEdits`, `auto`, `dontAsk` with their docs
  descriptions; `currentModeId` from the session's start mode (see Session lifecycle: ACP sessions never start in
  AFK; a configured `afk` default starts in `auto`). `session/set_mode` → `state.set_mode(mode,
  AfkSource::Sdk)`, answers, and sends `current_mode_update`. `afk` is not offered and the `session/set_mode` handler itself
  refuses it with `-32602` before calling `set_mode`, as `claude_compat/control.rs:304-309` does.
- **Config options** (`session/set_config_option`): `mode` (select, category `mode`, same values
  as `availableModes`, no `afk`, routed through the same afk-refusing path as `session/set_mode`;
  clients that support config options use them instead of `modes`, so every mode change sends both
  `current_mode_update` and `config_option_update`), `model` (category `model`; select over the
  configured roles plus the current model, no provider listings because they need network
  calls at session start; current = the main model reference) and `effort` (category `thought_level`; select: `off`, `low`,
  `medium`, `high`, `max` per `Effort::ALL`, plus a `default` value, "Default", mapping to
  `set_effort(None)` and reported as `currentValue` when no effort is set, because an ACP select's
  `currentValue` is a required, non-null value id (`agent.rs:3804`)).
  Effort applies immediately through `set_effort`. A model change is queued to `AcpInput` and applied between turns with
  `switch_main_model_for_session`, exactly as SDK `set_model`; sent mid-turn it is answered when the
  turn ends. Both answer with the full `configOptions` and also send `config_option_update`.

### Security

- No new route around the pipeline: the approver is a `Delegate`; mode changes go through
  `set_mode`, after the `session/set_mode` handler refuses AFK; `/guardian-disable` is unreachable
  (slash commands are not interpreted except `/goal`, which `run_session` handles as in
  `fontaine -p`, `run.rs:870-872`; a goal's extra turns run inside one `session/prompt`; no
  commands are advertised).
- Client-provided MCP servers load at the CLI slot with user trust, the same as `--mcp-config` in
  SDK mode: the client is the user's own editor configuration, and every MCP tool stays
  `RiskClass::Arbitrary` behind the guardian.
- Project executables follow the headless workspace-trust rule (`[headless] require_trust`).
- `fs/*` and `terminal/*` client methods are never called: Fontaine's tools act on disk
  themselves so workspace containment, protected paths and the ledger keep seeing every write.

## Implementation Steps

1. **Dependency.** Add `agent-client-protocol-schema = "=1.22.0"` (default features off) to the
   workspace dependencies and `rust/fontaine/Cargo.toml`; dev-dependency
   `agent-client-protocol = { version = "=5.6.1", features = ["process"] }` for the conformance
   test. Run `cargo deny check`; add licenses/advisories exceptions only if it flags something.
2. **Shared stdio.** Move `DetachedStdin` to `rust/fontaine/src/stdio.rs`; `claude_compat` imports
   it. Factor `apply_to_config` into a helper both surfaces call.
3. **CLI.** `Command::Acp(AcpArgs)` in `cli.rs` (help: "Serve the Agent Client Protocol on stdin
   and stdout, for IDEs such as Zed"), dispatched in `lib.rs` right after `load_config` (before the
   interactive-terminal check and the trust prompt); the ACP path installs telemetry and builds the
   runtime itself, and hands `Dirs`/`Host` to `acp::serve`.
4. **Wire + router** (`acp/wire.rs`, `acp/router.rs`) with unit tests.
5. **Server + sessions** (`acp/server.rs`, `acp/session.rs`): `initialize`, `session/new`,
   `load`, `resume`, `list`, `close`, `prompt`, `cancel`, `set_mode`, `set_config_option`;
   `AcpInput` with a queue of prompts and model commands; per-session `Cancel`.
6. **Translation** (`acp/translate.rs`): `AcpSink`, content-block → prompt text, conversation
   replay, diff rebuild; the `kind` column on the tool descriptor table, with the `rows_are_pinned` tuple updated
   (`rust/fontaine-sdk/src/tools/descriptor.rs`).
7. **Approver** (`acp/approver.rs`): permission requests, elicitation routing, notices.
8. **Integration tests** (`rust/fontaine/tests/acp.rs`).
9. **Docs** (below), master plan Decisions, parity matrix row, CHANGELOG entry.

## Files to Modify

- `rust/Cargo.toml`, `rust/fontaine/Cargo.toml`, `rust/Cargo.lock`, `rust/deny.toml` (only if
  needed)
- `rust/fontaine/src/cli.rs`, `rust/fontaine/src/lib.rs`
- new `rust/fontaine/src/stdio.rs`, `rust/fontaine/src/acp/{mod,wire,router,server,session,translate,approver}.rs`
- `rust/fontaine/src/claude_compat/mod.rs` (shared stdin and MCP helper)
- `rust/fontaine-sdk/src/core/export.rs` (typed-by-user predicate shared with replay)
- `rust/fontaine-sdk/src/tools/descriptor.rs` (`ToolKind` column and its `rows_are_pinned` element)
- new `rust/fontaine/tests/acp.rs`
- new `docs/ide.md`; `docs/SUMMARY.md`, `docs/index.md`, `docs/permissions.md`,
  `docs/guardian.md:503-504`, `docs/embedding.md:3-14`, `docs/hooks.md:382-384`,
  `docs/headless.md:236-238` (pointer) and its subcommand table (`:20-29`), `docs/mcp.md:95`
- `tasks/fontaine_harness_plan.md` (Decisions), `research/research-claude-code-parity.md:411`,
  `CHANGELOG.md`

## Trade-offs

- **Schema crate + own router vs the full `agent-client-protocol` SDK.** The SDK crate brings its
  own async engine (a hard `futures-concurrency` dependency, optional `blocking`), and has shipped a
  major version roughly monthly; its connection
  layer would wrap the same few hundred lines the Claude-compat router already proves out. The
  schema crate gives typed, serde-checked wire structs with no runtime. The SDK crate is still used
  as a dev-dependency client in the conformance test, so wire mismatches show up against the
  reference implementation rather than against Fontaine's own reading of the spec. The SDK pins the schema at `=1.22.0`, so
  both pins move together, and the dev-dependency enables the schema's `unstable_proxy_chains` in
  test builds.
- **Build on `assemble::start_headless` + `run_session`, not `fontaine_sdk::Session`.** `Session`
  refuses claude-subscription accounts (the binary can serve their inventory mode; an embedder
  cannot), has no runtime mode/model/effort switch or MCP injection, and drops `ToolPreview` and
  reasoning — all of which ACP needs. This is the path SDK mode already takes.
- **Client `fs`/`terminal` not used.** Routing reads and writes through the editor would let the
  agent see unsaved buffers and run commands in the editor's terminal, but every such call would
  leave Fontaine's own tools — containment checks, protected paths, the `tracked_edit` fast path,
  checkpoints and the ledger all key on Fontaine performing the I/O. Correctness of the safety model
  wins over seeing unsaved buffers.

## Decisions

- 2026-12-01: ACP is a third stdio protocol, though the 2026-11-14 embedding decision said foreign
  languages use existing stdio surfaces with "no third protocol": that line scoped embedding
  libraries; ACP is an IDE surface the issue asks for by name.
- 2026-12-01: "Allow always" in ACP maps to a session allow labelled as such, never to user
  settings: the client is a delegate, and nothing a delegate answers outlives the session.
- 2026-12-01: The client's AFK switch is not offered: a client cannot turn AFK on, as an SDK host
  cannot.
- 2026-12-01: IDE integration is ACP rather than Claude Code's per-IDE extensions (deviation).
- 2026-12-01: Provider warnings go to stderr in ACP: the provider warn sink is process-global and
  latest-session-wins, so it would misroute warnings between concurrent sessions.
- 2026-12-01: ACP v1 has no agent-initiated turn, so idle notifications are delivered with the next
  prompt; v2's agent-initiated updates (draft, behind `unstable_protocol_v2`) are the future path
  once v2 is stable.
- 2026-12-01: ACP sessions never start in AFK: a configured `afk` default starts them in `auto`.
- 2026-12-01: ACP does not use the client's `fs/*` and `terminal/*` methods: containment, protected
  paths, the fast path, checkpoints and the ledger all key on Fontaine performing the I/O.
- 2026-12-01: ACP declines URL elicitations (answered `ElicitReply::Cancel`, the `Approver`
  default) even when the client advertises `elicitation.url`.
- 2026-12-01: AFK: Top-level non-global run flags (`--permission-mode`, `--afk`, `--model`, `--effort`, `--add-dir`, …) given with `acp` are a usage error (exit 2) and ACP builds `SetupParams` without the `cli`: failing loudly is safer than silently ignoring a flag the user believes is in force.
- 2026-12-01: AFK: ACP diffs stay hunk-level (deviation from ACP's whole-file `oldText`/`newText`): path made absolute, one `diff` item per hunk split at `Gap` rows, `oldText` omitted for new files, sanitized display text: reconstructing whole files would re-implement each edit tool's logic outside the tool and race the write.
- 2026-12-01: AFK: Each `ask_user` question maps to an elicitation property titled by `header` with the question text as `description`, plus an optional companion string property for the free-text "Other" answer: otherwise the prompt and the always-offered free-text answer are lost.
- 2026-12-01: AFK: The effort config option's unset entry is an ordinary value id `default` mapping to `set_effort(None)` and current when no effort is set: an ACP select's `currentValue` is required and non-null.
- 2026-12-01: AFK: Tool kind is a new SDK-side `ToolKind` enum column in `tools/descriptor.rs`, mapped to ACP's kind in `acp/translate.rs` (`monitor` → execute; `job_output`/`read_mcp_resource` → read; `lsp` → search), pinned per row in `rows_are_pinned`: the SDK must not depend on the ACP schema.
- 2026-12-01: AFK: `Subtype::MaxTurns` answers `stopReason: max_turn_requests` though ACP never sets `max_turns` today: it is the spec's exact reason and costs one match arm.
- 2026-12-01: AFK: `usage_update.used` is the last call's `input_tokens` and `size` the optional `context_window`, no update when either is unknown: rig-core 0.46 `input_tokens` already includes cache-read and cache-creation tokens, so adding them double counts.

## Documentation

- New `docs/ide.md` ("IDE integration (ACP)"): what `fontaine acp` is; setting it up in Zed
  (`agent_servers` entry with `command: "fontaine", args: ["acp"]`) and a generic ACP client;
  capability table (what is and is not supported: images, delete, client fs/terminal, slash
  commands except `/goal`); how prompts, the guardian explanation and "Allow for this session" look; modes and
  why AFK is absent; model/effort selection; sessions (list, load replays text and tool calls,
  resume); MCP servers from the client; workspace trust; troubleshooting (stderr is the agent log).
  Listed in `docs/SUMMARY.md` and `docs/index.md`.
- `docs/permissions.md`: the ACP client as a delegate answerer, beside the SDK host.
- `docs/headless.md:236-238` ("A host that wants to answer those prompts uses Agent SDK mode"): add
  a one-line pointer to `ide.md`. `docs/guardian.md:503-504` (headless escalation is denial except
  Agent SDK mode): add ACP. `docs/embedding.md:3-14`: rewrite the "three routes" count and the
  "There is no fourth protocol" sentence to scope them to embedding, with a pointer to ACP as the
  IDE surface. `docs/headless.md` subcommand table (`:20-29`): add a `fontaine acp` row with the
  shadowing note. `docs/mcp.md:95`: add ACP client MCP servers. `docs/hooks.md:382-384` (surfaces delivering notes with the next message): add
  ACP.
- Master plan Decisions (`### Headless`, appended at the end of the subsection): the decisions
  above plus the deviation lines for not using client fs/terminal, no steering, hunk-level diffs.
  The line amending the 2026-11-14 "no third protocol" decision goes at the end of the master's
  `### Embedding` subsection (`tasks/fontaine_harness_plan.md:580-582`), not `### Headless`.
  Add a dated line under the master plan's `### TUI` decisions: `/ide` stays unimplemented; IDE
  integration ships as `fontaine acp` (#59).
- `research/research-claude-code-parity.md:411`: status "implemented differently (ACP)".

## Testing Strategy

Unit tests (no network, no model):

- `wire`/`router`: parse requests, notifications, responses, batch-less framing; malformed line →
  `-32700` with `id: null`; unknown method → `-32601`; correlation of outbound requests; a pending
  request resolved as `Cancelled` by `session/cancel` and as `Disconnected` at EOF; inbound
  requests handled concurrently (a `session/cancel` is processed while a `session/prompt` waits).
- `translate`: every `SessionEvent` row of the table above, including the delta/no-delta rule,
  deny decisions, diff rebuild from a `DiffPreview` with and without `hidden`, split at a `Gap`
  row, a relative path made absolute, `todo_write` →
  `plan`, locations; content blocks → prompt text for each block type and each rejected type;
  conversation replay from a constructed conversation log.
- `approver`: request shape (options with and without `offers.session`, guardian reason passed
  through, diff content); each outcome → `Answer` (allow once, session, reject, cancelled, unknown
  option, client error → Deny); elicitation routing with and without the client capability, and
  the form shape (header title, question description, optional "Other" string property).
- Modes/config: `set_mode` for each offered mode, `afk` refused, unknown mode refused; the `mode`
  config option likewise; both mode notifications on a change; effort values, `default` current
  when unset and mapping to `set_effort(None)`; model change queued until idle.
- `fontaine --afk acp` (and each other non-global run flag with `acp`) exits 2 naming the flag.
- A `UsageLimit` result ends the session: later prompts answer an error naming the limit.
- An interrupted turn closes every announced tool call without a result as `failed`.
- `AcpSink` drops `Decision`s from non-root agents and ignores `ToolPreview`s for unannounced call
  ids.

Integration (`rust/fontaine/tests/acp.rs`, scripted model through `tests/common`'s `Sandbox`,
driving the real `fontaine acp` binary with the official `agent-client-protocol` client crate):

- initialize → new session → prompt that streams text and runs a `read` tool → `end_turn`, with
  `agent_message_chunk`, `tool_call`, `tool_call_update` observed in order.
- A `write` outside the fast path in `manual` mode → `session/request_permission` reaches the
  client; answering reject leaves the file untouched and the audit log records `decision=deny` with
  `human_channel=delegate` (`fontaine-sdk/src/core/audit.rs:160`);
  answering allow-once writes it. This is the permission path: a regression here is silent
  (approval routing), so it is pinned end to end.
- A floor-denied call (protected path) never reaches the client.
- In `auto`, a scripted soft guardian deny (scripted guardian endpoint as in
  `rust/fontaine/tests/auto_headless.rs`) reaches `session/request_permission` with the rule and
  explanation in `content`; a hard deny never reaches the client.
- Two concurrent sessions in different cwds in one process: updates, permissions and cancel stay
  per-session.
- `session/cancel` during a pending permission → the prompt answers `cancelled`, the call is denied.
- `session/set_mode` to `afk` rejected; to `acceptEdits` takes effect on the next call.
- `session/list` shows the session; a second process `session/load`s it and receives the replayed
  user and agent chunks.
- Client-provided stdio MCP server (the `repo_mcp_server` example, `fontaine/examples/repo_mcp_server.rs`) is connected and
  its tool callable through the guardian path.

## Manual Verification

1. Build (`cargo build -p fontaine`) and add to Zed's `settings.json`:
   `"agent_servers": {"Fontaine": {"command": "<repo>/rust/target/debug/fontaine", "args": ["acp"]}}`.
   Open a project, start a Fontaine thread, ask it to edit a file in `manual` mode: the permission
   card shows the diff and "Allow once / Allow for this session / Deny"; the edit lands after
   allowing. Expected: streaming text, tool cards with follow-able locations, the diff view.
   Not automated because it checks how a real editor renders the updates, which only a person can
   judge.
2. Switch the mode selector to `auto` and ask for something the guardian soft-denies (e.g. ask it to
   push to a git remote): the card shows the guardian's explanation. Only rendering is checked
   here; the routing is automated.

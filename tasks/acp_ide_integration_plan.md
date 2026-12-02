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
  (`run_headless`, `start_headless`, `setup_params`).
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

- `fontaine acp` is a new `Command::Acp(AcpArgs)` in `rust/fontaine/src/cli.rs`, dispatched early
  in `lib.rs` like `attach`. It takes no flags beyond the global config/data-dir ones: model,
  effort and mode come from settings and from ACP's own session config. Stdout carries only
  protocol lines; every diagnostic goes to stderr (clients show it in their agent log).
- One process serves many sessions. Each ACP session owns one `AgentRuntime` and one
  `run_session` task, exactly what the SDK's embedded sessions already prove can coexist in one
  process (embedding decision on the process-global provider warn sink applies unchanged).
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
  differ (Claude control envelopes vs JSON-RPC), and forcing one abstraction over both would cost
  more than the ~150 lines of correlation logic it would save.
- Wire types come from `agent-client-protocol-schema` (types and serde only, pinned exactly per
  the workspace's dependency policy), with only stable v1 features enabled. The connection layer
  is Fontaine's own (see Trade-offs).

### Initialization

`initialize` answers `protocolVersion: 1` (or the client's if lower — v1 is the only version),
`agentInfo{name: "fontaine", version}`, empty `authMethods` (credentials are Fontaine's own
accounts; a session whose model cannot sign in fails `session/new` with the same message `fontaine
-p` prints and code `-32000` auth-required), and capabilities:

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

The client's `clientCapabilities` are stored: `elicitation.form` gates question routing (below).
`fs` and `terminal` are recorded but never used (Decisions).

### Session lifecycle

- **`session/new{cwd, additionalDirectories, mcpServers}`**: requires an absolute `cwd`
  (`-32602` otherwise). Loads the config for `cwd` with `assemble::load_config`, applies the
  client's `mcpServers` with the same CLI-slot injection `claude_compat::apply_to_config` uses
  (factor that function into a shared helper taking `(name, McpServer)` pairs; ACP `stdio` →
  command/args/env, `http` → url/headers), takes the workspace-trust decision headless runs take
  (`headless_project_executables`), runs `prepare_session` with a fresh id and `add_dirs`, then
  `start_headless` with a tweak setting `approver = AcpApprover`, `human_channel = Delegate`.
  Responds `{sessionId, modes, configOptions}` and then sends `available_commands_update` with an
  empty list.
- **`session/load{sessionId, cwd, …}`**: resolves the id under `cwd`'s primary root
  (`session::resolve`; unknown → `-32002`), starts the runtime with `SessionParams.resume`, then
  replays the stored conversation as `session/update`s before answering: user turns →
  `user_message_chunk`, assistant text → `agent_message_chunk`, each tool use → `tool_call` with
  status `completed`/`failed` and its result text, reasoning omitted (it is not stored as a turn
  item the client can attribute). Replay reads the conversation log; it never re-runs anything.
- **`session/resume`**: as `load` without the replay.
- **`session/list{cwd?, cursor?}`**: `session::list(data_dir, cwd)` newest first, as
  `SessionInfo{sessionId, cwd: primary_root, title: name or first_prompt (truncated), updatedAt}`,
  pages of 50 with an opaque cursor (the index into the sorted list, base64 of the last id).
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
  `result` reaches `AcpSink::result`, with `stopReason`: `end_turn` for success, `cancelled` after
  `session/cancel`, `max_turn_requests` for the turn-limit subtype, `max_tokens` for a provider
  length stop; any other error subtype answers a JSON-RPC error `-32603` carrying the result's
  message (the IDE shows it).
- One prompt at a time per session: a `session/prompt` while one is running answers `-32602`
  ("a prompt is already running"). Fontaine does not steer an ACP prompt into a running turn,
  because ACP's request/response pairing has no place to report two prompts sharing one turn.
- **`session/cancel`** (notification): triggers the session's `Cancel`, resolves every pending
  client request of that session as cancelled (so a waiting permission becomes a Deny), and the
  running `session/prompt` answers `stopReason: "cancelled"` once the turn is idle. Updates still
  in flight are flushed before that answer, as the spec requires.
- Background-job notifications that would start their own turn between prompts (`settle` /
  `wait_for_news` in headless) are not run as turns in ACP: they are delivered with the next prompt,
  because an ACP agent may only produce updates inside a prompt turn or a load replay. Their text is
  sent as an `agent_message_chunk` at the start of that next turn.

### Updates (`AcpSink`)

| `SessionEvent` | `session/update` |
|---|---|
| `AssistantDelta(text)` | `agent_message_chunk{text}` |
| `Assistant(text)` | nothing if deltas were sent for it, else one `agent_message_chunk` |
| `ReasoningDelta` / `Reasoning` | `agent_thought_chunk` (same delta rule) |
| `ToolCall{id, tool, args}` | `tool_call{toolCallId: id, title, kind, status: pending, rawInput: args, locations}` |
| `Decision` allow | `tool_call_update{status: in_progress}` |
| `Decision` deny | `tool_call_update{status: failed, content: [text: "Denied: <tier> — <rule/explanation>"]}` |
| `ToolPreview{id, preview}` | `tool_call_update{content: [diff{path, oldText, newText}]}` |
| `ToolResult{id, success, text}` | `tool_call_update{status: completed\|failed, content: [text], rawOutput}` |
| `todo_write` `ToolCall` | additionally `plan{entries: [{content, priority: medium, status}]}` |
| `Usage` | `usage_update{used, size}` when the context window is known, else nothing |
| `Approver::notice` / `warn` | `notice` update on the session (warn level for `warn`); stderr when no session is current |

- **Title**: the `ApprovalRequest`-style one-line `summary` the pipeline already computes for the
  call (full command, path or URL), prefixed with the tool's Claude-style display name. Computed by
  the same helper the gate uses, exposed from `tools::descriptor` if it is not already reachable.
- **Kind** from the tool descriptor row: `read` → `read`; `glob`/`grep` → `search`; `edit`/`write`
  → `edit`; `shell` and background shell → `execute`; `web_fetch`/`web_search` → `fetch`;
  `todo_write` → `think`; everything else (agent, MCP, coordination) → `other`. The mapping lives on
  the descriptor table as a new column so a new builtin must choose one (the risk-class choke-point
  test is the model: a test asserts every registered builtin has a kind).
- **Locations**: the `path` (and `line`/`offset` when present) argument of file tools, absolute,
  so the editor can follow the agent.
- **Diff**: ACP's `diff{path, oldText, newText}` wants text before and after; `DiffPreview` holds
  hunks with context. `oldText`/`newText` are rebuilt from the preview lines (context + removed,
  context + added). That is the hunk view, not the whole file; when the preview was truncated
  (`hidden > 0`) a trailing text block says how many lines were left out.
- Gate decisions for calls that never reach the ACP stream (subagents' calls) are not sent;
  subagents appear as their parent `agent` tool call, as in `headless-v1`.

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
  multi-select array) property titled by its `header`. Decline/cancel → the tool's existing
  "unavailable/declined" replies. Without the capability: `QuestionReply::Unavailable`, as in
  headless. URL elicitations stay unavailable (no URL elicitation in ACP v1's form-only clients we
  target; a client advertising `elicitation.url` is still answered unavailable — Decisions).
- `guardian_unavailable` keeps the default (Deny); `usage_paused` keeps the headless behavior.
- **Modes**: `availableModes` = `manual`, `acceptEdits`, `auto`, `dontAsk` with their docs
  descriptions; `currentModeId` from the session's start mode (`config.permissions.default_mode`,
  else `manual`). `session/set_mode` → `state.set_mode(mode, AfkSource::Sdk)` (a new
  `AfkSource::Acp` only if the audit log needs to tell them apart — it does: add it), answers, and
  sends `current_mode_update`. `afk` is not offered and `session/set_mode{"afk"}` answers `-32602`:
  a client cannot turn AFK on, as an SDK host cannot.
- **Config options** (`session/set_config_option`): `model` (select over the configured roles and
  model listings, current = the main model reference) and `effort` (select: `default`, `low`,
  `medium`, `high`, `xhigh`, `max` as `--effort` accepts). Effort applies immediately through
  `set_effort`. A model change is queued to `AcpInput` and applied between turns with
  `switch_main_model_for_session`, exactly as SDK `set_model`; sent mid-turn it is answered when the
  turn ends. Both answer with the full `configOptions` and also send `config_option_update`.

### Security

- No new route around the pipeline: the approver is a `Delegate`; mode changes go through
  `set_mode`, which already refuses AFK from a host source; `/guardian-disable` is unreachable
  (slash commands are not interpreted from ACP prompts — a leading `/` is prompt text, and no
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
   and stdout, for IDEs such as Zed"), dispatched in `lib.rs` before TUI/headless setup; resolve
   `Dirs`/`Host` once and hand them to `acp::serve`.
4. **Wire + router** (`acp/wire.rs`, `acp/router.rs`) with unit tests.
5. **Server + sessions** (`acp/server.rs`, `acp/session.rs`): `initialize`, `session/new`,
   `load`, `resume`, `list`, `close`, `prompt`, `cancel`, `set_mode`, `set_config_option`;
   `AcpInput` with a queue of prompts and model commands; per-session `Cancel`.
6. **Translation** (`acp/translate.rs`): `AcpSink`, content-block → prompt text, conversation
   replay, diff rebuild; the `kind` column on the tool descriptor table plus its every-builtin test
   (`rust/fontaine-sdk/src/tools/descriptor.rs`).
7. **Approver** (`acp/approver.rs`): permission requests, elicitation routing, notices.
8. **`AfkSource::Acp`** in `core/gate.rs` (and its audit-log string).
9. **Integration tests** (`rust/fontaine/tests/acp.rs`).
10. **Docs** (below), master plan Decisions, parity matrix row, CHANGELOG entry.

## Files to Modify

- `rust/Cargo.toml`, `rust/fontaine/Cargo.toml`, `rust/Cargo.lock`, `rust/deny.toml` (only if
  needed)
- `rust/fontaine/src/cli.rs`, `rust/fontaine/src/lib.rs`
- new `rust/fontaine/src/stdio.rs`, `rust/fontaine/src/acp/{mod,wire,router,server,session,translate,approver}.rs`
- `rust/fontaine/src/claude_compat/mod.rs` (shared stdin and MCP helper)
- `rust/fontaine-sdk/src/tools/descriptor.rs` (ACP kind column), `rust/fontaine-sdk/src/core/gate.rs`
  (`AfkSource::Acp`)
- new `rust/fontaine/tests/acp.rs`
- new `docs/ide.md`; `docs/SUMMARY.md`, `docs/index.md`, `docs/permissions.md`,
  `docs/headless.md` (pointer), `README.md` (one line, if it lists surfaces)
- `tasks/fontaine_harness_plan.md` (Decisions), `research/research-claude-code-parity.md:411`,
  `CHANGELOG.md`

## Trade-offs

- **ACP over per-IDE extensions.** The issue's direction: one protocol reaches Zed, JetBrains,
  Neovim and others without maintaining a VS Code and a JetBrains plugin; inline diffs and
  selections arrive through ACP's diff content and embedded resources.
- **Schema crate + own router vs the full `agent-client-protocol` SDK.** The SDK crate brings its
  own async engine (`futures-concurrency`, `blocking`), an `anyhow`-typed API at odds with the
  project's error-chain rules, and has shipped a major version roughly weekly; its connection
  layer would wrap the same few hundred lines the Claude-compat router already proves out. The
  schema crate gives typed, serde-checked wire structs with no runtime. The SDK crate is still used
  as a dev-dependency client in the conformance test, so wire mismatches show up against the
  reference implementation rather than against Fontaine's own reading of the spec.
- **Build on `assemble::start_headless` + `run_session`, not `fontaine_sdk::Session`.** `Session`
  refuses claude-subscription accounts (the binary can serve their inventory mode; an embedder
  cannot), has no runtime mode/model/effort switch or MCP injection, and drops `ToolPreview` and
  reasoning — all of which ACP needs. This is the path SDK mode already takes.
- **One process, many sessions.** ACP clients keep one agent process per configured agent and open
  a session per thread; a process per session would break `session/list`/`load` expectations of
  the client and the protocol's process model.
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

## Documentation

- New `docs/ide.md` ("IDE integration (ACP)"): what `fontaine acp` is; setting it up in Zed
  (`agent_servers` entry with `command: "fontaine", args: ["acp"]`) and a generic ACP client;
  capability table (what is and is not supported: images, delete, client fs/terminal, slash
  commands); how prompts, the guardian explanation and "Allow for this session" look; modes and
  why AFK is absent; model/effort selection; sessions (list, load replays text and tool calls,
  resume); MCP servers from the client; workspace trust; troubleshooting (stderr is the agent log).
  Listed in `docs/SUMMARY.md` and `docs/index.md`.
- `docs/permissions.md`: the ACP client as a delegate answerer, beside the SDK host.
- `docs/headless.md`: one-line pointer to `ide.md` among the machine surfaces.
- Master plan Decisions (`### Headless`, appended at the end of the subsection): the decisions
  above plus the deviation lines for not using client fs/terminal, no steering, background
  notifications deferred to the next prompt, hunk-level diffs. Replace the `/ide` line's "backlog"
  wording is not needed (still true: `/ide` stays unimplemented; ACP replaces it).
- `research/research-claude-code-parity.md:411`: status "implemented differently (ACP)".

## Testing Strategy

Unit tests (no network, no model):

- `wire`/`router`: parse requests, notifications, responses, batch-less framing; malformed line →
  `-32700` with `id: null`; unknown method → `-32601`; correlation of outbound requests; a pending
  request resolved as `Cancelled` by `session/cancel` and as `Disconnected` at EOF; inbound
  requests handled concurrently (a `session/cancel` is processed while a `session/prompt` waits).
- `translate`: every `SessionEvent` row of the table above, including the delta/no-delta rule,
  deny decisions, diff rebuild from a `DiffPreview` with and without `hidden`, `todo_write` →
  `plan`, locations; content blocks → prompt text for each block type and each rejected type;
  conversation replay from a constructed conversation log.
- `approver`: request shape (options with and without `offers.session`, guardian reason passed
  through, diff content); each outcome → `Answer` (allow once, session, reject, cancelled, unknown
  option, client error → Deny); elicitation routing with and without the client capability.
- Modes/config: `set_mode` for each offered mode, `afk` refused, unknown mode refused; effort
  values; model change queued until idle.
- Descriptor: every registered builtin has an ACP kind (choke-point style).

Integration (`rust/fontaine/tests/acp.rs`, scripted model through `tests/common`'s `Sandbox`,
driving the real `fontaine acp` binary with the official `agent-client-protocol` client crate):

- initialize → new session → prompt that streams text and runs a `read` tool → `end_turn`, with
  `agent_message_chunk`, `tool_call`, `tool_call_update` observed in order.
- A `write` outside the fast path in `manual` mode → `session/request_permission` reaches the
  client; answering reject leaves the file untouched and the audit log records a delegate deny;
  answering allow-once writes it. This is the permission path: a regression here is silent
  (approval routing), so it is pinned end to end.
- A floor-denied call (protected path) never reaches the client.
- `session/cancel` during a pending permission → the prompt answers `cancelled`, the call is denied.
- `session/set_mode` to `afk` rejected; to `acceptEdits` takes effect on the next call.
- `session/list` shows the session; a second process `session/load`s it and receives the replayed
  user and agent chunks.
- Client-provided stdio MCP server (the test fixture server other MCP tests use) is connected and
  its tool callable through the guardian path.

## Manual Verification

1. Build (`cargo build -p fontaine`) and add to Zed's `settings.json`:
   `"agent_servers": {"Fontaine": {"command": "<repo>/rust/target/debug/fontaine", "args": ["acp"]}}`.
   Open a project, start a Fontaine thread, ask it to edit a file in `manual` mode: the permission
   card shows the diff and "Allow once / Allow for this session / Deny"; the edit lands after
   allowing. Expected: streaming text, tool cards with follow-able locations, the diff view.
   Not automated because it checks how a real editor renders the updates, which only a person can
   judge.
2. Switch the mode selector to `auto` and ask for something the guardian denies (e.g. `curl … |
   sh`): the card shows the guardian's explanation. Same reason.

## Open Questions

- Whether background-job completions should instead be surfaced through a future ACP mechanism for
  agent-initiated turns; v1 defers them to the next prompt.

# Headless Bare, Tool-Free Mode Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/916

## Overview

Add two flags for clean model probes: `--tools <list>` (interactive and headless) picks the built-in tools the root
agent is built with (`""` for none, `default` for all), and `--bare` (headless only) keeps everything the user or
project would add from the model's context. That covers instruction files, auto memory, skills,
plugin and configured MCP servers, and hook-injected context, so with `--system-prompt` the model
sees only the caller's prompt and message. Both reuse machinery that already exists: the Claude
Agent SDK surface's `--tools` parser and `AgentSetup.root_tools`. The `init` event reports what the
prompt carries, so a caller can check that the context is clean, and a `claude-subscription` main
model, whose CLI always injects the account email, is warned about (through `Approver::warn`, which
prints to stderr in `fontaine -p`).

## Current State

- **Native CLI flags** (`rust/fontaine/src/cli.rs`): `--system-prompt` replaces only the base
  layer; `--disallowed-tools` adds deny rules (`lib.rs:108-139`), which gate calls but leave every
  schema advertised. There is no `--tools` and no `--bare`. `Cli::first_run_flag` (`cli.rs:164`)
  lists every run flag so one given beside a subcommand is refused.
- **Root toolset**: `AgentSetup.root_tools: Option<Vec<String>>`
  (`fontaine-sdk/src/core/agent.rs:167`) filters registration in `register_tools`
  (`core/agent/build.rs:325-336`); only `tool_search` is exempt. `assemble::agent_setup` always
  sets `None` (`assemble.rs:648`); only the SDK surface sets it (`claude_compat/mod.rs:277`), from
  `claude_compat/cli.rs:550` `root_tools()` (`"default"`→`None`, `""`→`Some([])`, list mapped
  through `extensions::map_tool_entry`). The embedding `SessionBuilder` has `builtin_tools`
  (`session.rs:364`).
  - `register_tools` filters only `tools::registry` output (builtins, extension and host tools;
    `core/tools.rs:181-229`). MCP tools are added straight to the tool server by `connect_server`
    and the stand-ins (`mcp_supervisor.rs:214`), so `root_tools` never filters them, rebuild or not.
  - Provider-native web search is added as a raw `tools` entry by `finish_builder`
    (`build.rs:472-475`, `native_search::offered`), which `root_tools` never sees.
  - With `Some([])`, `DeferredAdvertiser` patches `active_tools([])` (`core/agent/deferred.rs:73-85`).
    rig-core 0.46.0 already omits `tools` when empty on every wire: Chat
    (`openai/wire/chat.rs:333`, which also drops `tool_choice` at `:296`), Anthropic
    (`anthropic/completion.rs:350`) and Responses (`responses_api/mod.rs:627`).
- **Prompt layers** (`core/prompt.rs`, `build.rs:225-262` `prompt_layers`): base (or
  `--system-prompt`), instruction files, memory, skill index, scheduling (off headless), MCP
  section, output style (unset headless), append.
  - Instruction files come from `instructions::load(Sources::for_state(..))`, which includes
    `~/.claude/CLAUDE.md`, `<config_dir>/FONTAINE.md` and the directory walk. Nothing turns it
    off. The same loader feeds subagent preambles (`setup.rs:1100`) and the nested-file stage
    that attaches instruction files to `read` results (`setup.rs:690` `instruction_stage`). The
    guardian gets its own copy (`setup.rs:518`).
  - Memory comes from `prepare_session` (`assemble.rs:409`) when `[memory] auto`; it also adds a
    `(memory)` root and registers the `memory` tool.
  - Plugins (`assemble.rs:431-441`) contribute hooks, MCP servers, LSP servers, skills, agent files
    and guardian prose. Extensions are loaded in `assemble.rs:451-458`.
  - Hook context from `SessionStart` and `UserPromptSubmit` is prepended to the user message
    (`run.rs:282` `with_hook_context`). `PostHookStage` (`core/user_hooks.rs` ~1096) appends
    `post_tool_use` `additionalContext` to tool results, and `Stop`/`SubagentStop` continuation
    notes (`user_hooks.rs` ~1755-1780) become model input.
  - LSP servers come from `Config::lsp_table()` (`core/config/merged.rs:402`), which merges
    `config.lsp_servers` with `plugin_lsp_servers`; `DiagnosticsStage` appends diagnostics to tool
    results.
  - `SubagentGate::subagent_start` (`user_hooks.rs` ~1441-1466) collects each `SubagentStart`
    hook's `additionalContext` as notes, and `child_runner.rs` (~951-957) prepends them to the
    child's prompt.
- **No environment block**: Fontaine adds no date, OS or git status to the root prompt. The
  workspace roots (absolute paths) appear only in the default base layer.
- **Claude subscription** (`core/providers/claude_subscription/cli.rs:931-988`): the request
  already carries `--tools ""`, `--setting-sources ""`, `--strict-mcp-config`, and
  `CLAUDE_CODE_DISABLE_CLAUDE_MDS=1`. `--bare` is deliberately absent because it disables OAuth.
  The CLI still adds a `<system-reminder>` with `# userEmail` (`reminder.rs:35`) and a date/budget
  block. Fontaine cannot remove them.
- **`init` event** (`fontaine-sdk/src/events.rs:117`, `init_event` at `:502`): reports `tools`
  but nothing about prompt layers. The per-layer data exists in `AgentRuntime.prompt_pieces`
  (`agent.rs:241`).
- **Claude Code** (`claude --help`, observed): `--tools ""` advertises no built-ins (MCP tools are
  separate). `--bare` skips hooks, LSP, plugin sync, attribution, auto-memory, background
  prefetches, keychain reads and CLAUDE.md auto-discovery. Skills still resolve via `/skill-name`,
  and context is given explicitly via `--system-prompt[-file]`, `--append-system-prompt[-file]`,
  `--add-dir`, `--mcp-config`, `--settings`, `--agents` and `--plugin-dir`. It keeps the default
  system prompt unless `--system-prompt` is given.

## Design

### `--tools <list>` (native CLI)

- `#[arg(long, value_name = "TOOLS")] pub tools: Option<String>` in `Cli`, also listed in
  `first_run_flag`.
- Parsing moves from `claude_compat/cli.rs::root_tools` into the SDK as
  `fontaine_sdk::core::extensions::parse_tool_list(text) -> Result<Option<Vec<String>>, String>`.
  It accepts `default`, `""`, or a comma-separated list of Fontaine or Claude Code names. Entries with
  a specifier and unknown names are refused. Its behaviour is identical to today's compat parser,
  which accepts `is_mcp` names through `map_tool_entry` (`core/extensions.rs:155`). The native
  `--tools` wrapper in `fontaine/src/lib.rs` alone refuses `mcp__*` entries, with a message that
  `--tools` names built-in tools, so the SDK surface is unchanged. The SDK surface keeps its own
  `Refusal` wrapper around the parser. `split_list` (today in
  `fontaine/src/claude_compat/cli.rs`) moves into `fontaine_sdk::core::extensions`, used by
  `parse_tool_list` and `map_rules`. An invalid value is a usage error (exit 2).
- `SetupParams` gains `root_tools: Option<Vec<String>>`, which `agent_setup` copies into
  `AgentSetup.root_tools` instead of hard-coding `None`.
- **MCP tools are outside `--tools`**, as in Claude Code: `root_tools` never filters them in the
  current code. `tool_search` stays exempt.
- **Native web search follows it**: `native_search::offered` takes the setup's `root_tools` and
  returns `None` unless `root_tools` is `None` or contains `websearch`. Gating it there keeps
  `refresh_before_turn` (`core/agent.rs` ~563), which compares `native_search_entry().is_some()`
  with `self.native_search`, from rebuilding the agent every turn.
- **No empty `tools` array on the wire**: rig already omits `tools` (and `tool_choice`) when
  nothing is advertised; wiremock tests per wire (Chat, Anthropic Messages, Responses) pin it.
- The run with no tools still has the turn loop. A model with no tools can only answer, so
  `--max-turns 1` becomes a usable cap.

### `--bare`

`#[arg(long)] pub bare: bool`, listed in `first_run_flag`. Headless only: without `-p` it is a
usage error (exit 2). `--tools` works interactively and headless through `SetupParams.root_tools`.
Principle: **`--bare` removes what the model sees and
keeps what gates.**

| Source | Under `--bare` |
|---|---|
| Base layer | Kept unless `--system-prompt` replaces it (as in Claude Code) |
| Instruction files (launch, nested-in-`read`, subagent preambles) | Not loaded |
| Auto memory (layer, `(memory)` root, `memory` tool) | Off for the session |
| Skills, agent files, output styles (user, project, plugin) | Not loaded (`Extensions::default()`) |
| Configured and plugin MCP and LSP servers | Dropped before connection |
| Plugin hooks and guardian prose, configured hooks | Kept: they gate |
| `SessionStart`/`UserPromptSubmit` context (`with_hook_context`) | Dropped, with one `Approver::warn` the first time |
| `post_tool_use` `additionalContext` (`PostHookStage`) | Dropped when `AgentSetup.bare` |
| `SubagentStart` hook `additionalContext` (prepended to the child's prompt) | Dropped when bare |
| `Stop`/`SubagentStop` block reason | Kept: blocking the stop is gating, and the continuation text is how the block takes effect |
| `Stop`/`SubagentStop` context-only (non-blocking `additionalContext`) | Dropped when bare: only blocked reasons are collected |
| `pre_compact` | Plain output dropped as compaction focus; a block is kept |
| Settings files (accounts, rules, mode, guardian) | Loaded as usual |
| Guardian's own context (project instructions, environment) | Unchanged |
| `--append-system-prompt` | Kept: the caller gives it |

Plumbing:

- `PrepareParams.bare: bool` (`assemble.rs:360`). In `prepare_session`, `bare` skips the memory
  dir. After `apply_plugins` it clears `config.mcp_servers`, `config.mcp_origins`,
  `config.lsp_servers` and `config.plugin_lsp_servers`, and it uses `Extensions::default()` in place of `extensions::load`.
- `SetupParams.bare` → new `AgentSetup.bare: bool`. Built agents read it in three places:
  `prompt_layers` passes an empty instruction list, the `InstructionStage` is still built but left
  out of the result pipeline so it never attaches nested files, and the subagent preamble skips
  `instructions::load`. `with_hook_context` drops the notes and `PostHookStage` drops
  `post_tool_use` `additionalContext` when it is set; `Stop`/`SubagentStop` block reasons are kept.
  `LifecycleHooks::stop` and `subagent_stop` (`user_hooks.rs` ~1755-1780, ~1497-1520) collect only
  blocked reasons under bare and drop context-only ones. `SubagentGate::subagent_start` notes are
  dropped where `child_runner.rs` prepends them.
- `bare` is also copied from `AgentSetup` into the retained `Setup` struct (`core/agent.rs` ~259),
  as `root_tools` is, because the build paths and `with_hook_context` read `p.setup` /
  `runtime.setup`.
- The SDK `SessionBuilder` gains `.bare(bool)` for parity with its existing `system_prompt` and
  `builtin_tools`. The SDK surface (`claude_compat`) keeps `--bare` unsupported. Its own
  `--setting-sources ""` and `--strict-mcp-config` cover the same ground there.

### Claude subscription

The `userEmail` reminder and the date block come from the Claude CLI itself and cannot be removed.
When `--bare` runs with a `claude-subscription` main model, Fontaine sends one warning through `Approver::warn`, which prints to stderr in `fontaine -p`
(`fontaine: warning: --bare: the claude-subscription account's CLI adds the account email to
every request; use an API-key account for an identity-free context`) and reports it in `init`
(below).

### `init` event (additive within `headless-v1`)

- `bare: bool`.
- `prompt_layers`: array of `{ "layer": "base" | "system_prompt" | "instructions" | "memory" |
  "skills" | "scheduling" | "mcp" | "output_style" | "append", "path"?: string }`. There is one entry per layer
  present in `AgentRuntime.prompt_pieces`, and instruction entries carry the file path. A new
  `PromptPieces::layer_list(replaced: bool)` builds it: `PromptPieces.base` (`core/prompt.rs`
  ~187) holds either the default base or the replacement, so `init_event` passes whether the
  retained setup's `system_prompt` is `Some`.
- `provider_context`: array of strings naming the context the provider adds that Fontaine cannot
  remove, such as `["account_email", "date"]` for `claude-subscription`. It is empty otherwise.
  The provider kind supplies it through a small method on the provider descriptor
  (`Provider::injected_context()`), so the warning and the event share it.
- `docs/schemas/headless-v1.schema.json` gains the three optional properties.

## Implementation Steps

1. **Shared tool-list parser**: add `parse_tool_list` to `fontaine-sdk/src/core/extensions.rs`
   (same behaviour as the compat parser, no `mcp__` refusal); move `split_list` there too; make
   `claude_compat/cli.rs::root_tools` delegate to it; move its unit tests alongside and keep the
   compat tests green.
2. **Native `--tools`**: add the flag and the `first_run_flag` entry in `fontaine/src/cli.rs`.
   Parse it in `lib.rs` (the native wrapper also refuses `mcp__*` entries), failing with exit 2 on
   an invalid value, and pass it
   through `setup_params` → `SetupParams.root_tools` → `AgentSetup.root_tools`
   (`assemble.rs:562-670`).
3. **Native search gating**: `native_search::offered` takes the setup's `root_tools` and returns
   `None` unless it is `None` or contains `websearch`; update its callers (`finish_builder`,
   `native_search_entry`). `warn_if_no_search` (`core/agent.rs` ~385) skips its warning when
   `root_tools` is `Some` and lacks `websearch`.
4. **Empty toolset on the wire**: add a wiremock test per wire asserting that `tools` is absent or
   empty with `--tools ""`.
5. **`--bare` flag**: add it to `cli.rs` and `first_run_flag`, with a headless-only check in
   `lib.rs`. `PrepareParams.bare` handles memory, MCP, LSP and extensions in
   `assemble::prepare_session`. `SetupParams.bare` → `AgentSetup.bare` drives instructions, the
   nested stage, subagent preambles, hook context, `post_tool_use` context, context-only
   `Stop`/`SubagentStop` and `SubagentStart` notes (`build.rs`, `setup.rs`, `run.rs`,
   `user_hooks.rs`, `child_runner.rs`). Copy `bare` into the retained `Setup` struct
   (`core/agent.rs` ~259) as `root_tools` is. Update
   every `AgentSetup`/`PrepareParams` literal (tests, ACP, TUI helpers) with `bare: false`.
6. **SDK builder**: `SessionBuilder::bare(bool)` in `fontaine-sdk/src/session.rs`, threaded the
   same way.
7. **Provider-injected context**: `injected_context()` on the provider kind (claude-subscription
   returns `["account_email", "date"]`); `Approver::warn` warning at headless start when `bare` and the main
   model's provider injects anything.
8. **`init` event**: `bare`, `prompt_layers`, `provider_context` in `events.rs` `Init` and
   `init_event`; `PromptPieces::layer_list(replaced: bool)` in `core/prompt.rs`, with `init_event` passing whether
   `system_prompt` is `Some`; schema update; regenerate any
   init snapshots/fixtures.
9. **Docs** (below), `CHANGELOG.md`, and the master plan's `### Headless` Decisions: copy this plan's
   Decisions lines there as dated lines.

## Files to Modify

- `rust/fontaine/src/cli.rs`, `rust/fontaine/src/lib.rs`
- `rust/fontaine/src/claude_compat/cli.rs`
- `rust/fontaine-sdk/src/core/extensions.rs`
- `rust/fontaine-sdk/src/assemble.rs`
- `rust/fontaine-sdk/src/core/agent.rs`, `core/agent/build.rs`, `core/agent/setup.rs`,
  `core/user_hooks.rs`, `core/child_runner.rs`
- `rust/fontaine-sdk/src/run.rs`, `rust/fontaine-sdk/src/session.rs`
- `rust/fontaine-sdk/src/core/prompt.rs`, `rust/fontaine-sdk/src/events.rs`
- provider descriptor for `claude-subscription` (`core/providers/...`)
- `docs/schemas/headless-v1.schema.json`, `docs/headless.md`, `docs/configuration.md`,
  `docs/claude-subscription.md`, `docs/embedding.md`, `docs/tools.md`
- `rust/fontaine/tests/headless_tools.rs` (or a new `headless_bare.rs`), SDK unit tests
- `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md` (`### Headless` Decisions)

## Trade-offs

- **`--bare` is about the model's context, not the permission posture**: settings files and
  hooks keep gating; only model-visible text is dropped.
- **Without `--system-prompt` the base layer stays** and names the workspace roots; the docs say
  to pass `--system-prompt` for a probe with no paths.
- **Reuse `root_tools`** rather than a new "advertise nothing" switch: one source of truth.
- **Warn, not refuse, on claude-subscription**: `init`'s `provider_context` lets a caller fail its
  own probe programmatically.
- **`prompt_layers` in `init` rather than `doctor`**: `init` describes the exact session the run
  used.

## Decisions

- 2026-12-12: Fontaine's `--bare` drops the skill index (Claude Code keeps skills, resolved via `/skill-name`).
- 2026-12-12: Fontaine's `--bare` keeps hooks running but drops their model-visible text (Claude Code skips hooks): a hook can still gate.
- 2026-12-12: `--bare` is headless-only (Claude Code also accepts it interactively): it exists for scripted probes, and a TUI session without instruction files, memory or skills has no use case yet.
- AFK: 2026-12-12: kept the condensed `## Trade-offs` section rather than replacing it with two Decisions lines, because round 1 already trimmed it and its entries record design rationale, not deviations from Claude Code.

## Documentation

- `docs/headless.md`: rows for `--tools` and `--bare` in the flag table, and the `init` row of the
  event table (~line 280) gains `bare`, `prompt_layers` and `provider_context`. A short "Clean model
  probes" section covers what `--bare` drops and keeps, pairing it with `--system-prompt`, the
  `init` fields to check, and the claude-subscription caveat.
- `docs/schemas/headless-v1.schema.json`: the new `init` properties.
- `docs/configuration.md` (CLI flag table near line 1679): the two flags.
- `docs/claude-subscription.md`: the CLI's account email and date block cannot be removed, so
  `--bare` warns.
- `docs/embedding.md`: `SessionBuilder::bare`.
- `docs/tools.md`: `--tools` narrows the built-in set; MCP tools are governed by MCP config.
- `CHANGELOG.md` under `[Unreleased]`: the new `--tools` and `--bare` flags, and the new public
  struct fields (`SetupParams`, `PrepareParams`, `AgentSetup`, `events::Init`) as Breaking for
  embedders.

## Testing Strategy

Unit tests (SDK):

- `parse_tool_list`: `default`, `""`, a Claude/Fontaine name list, a specifier, an unknown name,
  an `mcp__` name, and duplicates.
- `PromptPieces::layer_list`: each layer present or absent, with instruction paths, and `base` vs
  `system_prompt` by the `replaced` argument.
- `native_search::offered` under `root_tools` `None`, `Some([])` and `Some(["websearch"])`.
- `injected_context` per provider kind.

Headless integration tests (wiremock endpoints, sandboxed `FONTAINE_CONFIG_DIR` and `HOME`):

- `--tools ""`: the captured request has no tool definitions on each wire (Chat, Anthropic,
  Responses), `init.tools` is `[]`, and `--max-turns 1` ends with a `success` answer.
- `--tools read,grep`: exactly those two tools advertised.
- `--bare --system-prompt X`: with a project `CLAUDE.md`, a `<config>/FONTAINE.md`, a
  `$HOME/.claude/CLAUDE.md`, auto memory with a `MEMORY.md`, a user skill, a configured MCP
  server, and a `SessionStart` hook that adds context, the request's text contains `X` and the
  prompt and none of the markers. `init.bare` is true and `init.prompt_layers` is
  `[{layer: "system_prompt"}]`. With `--bare --tools read`, a `post_tool_use` hook's
  `additionalContext` is absent from the request that follows a `read`. A deny rule from settings still denies (with `--tools read` and a
  denied read). This is the acceptance case from the issue, and a leak here is silent, so it is
  automated.
- `--bare --tools agent` with a `SubagentStart` hook that adds context: its marker is absent from
  the child's request. A context-only `Stop` hook under `--bare`: its text is absent from the
  request and does not continue the turn.
- `--bare` without `-p` → exit 2; an invalid `--tools` value → exit 2.
- A claude-subscription main model with `--bare` (using `claude_cli_double`) prints the warning
  and `init.provider_context` lists `account_email`.
- Existing `claude_compat` `--tools` tests stay green after the parser move.

## Manual Verification

1. `fontaine -p "list your tools" --tools "" --bare --system-prompt "You are a helpful
   assistant." --model <api-key account>/<model> --output-format stream-json`. Expected: the answer
   names no tools, and `init` shows `tools: []`, `bare: true` and a single `system_prompt` layer.
   This needs a live model, which the tests never call.
2. Same with `"quote anything you know about me"` → the model reports nothing personal.

# Headless Bare, Tool-Free Mode Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/916

## Overview

Add two headless flags for clean model probes: `--tools <list>` picks the built-in tools the root
agent is built with (`""` for none, `default` for all), and `--bare` keeps everything the user or
project would add from the model's context. That covers instruction files, auto memory, skills,
plugin and configured MCP servers, and hook-injected context, so with `--system-prompt` the model
sees only the caller's prompt and message. Both reuse machinery that already exists: the Claude
Agent SDK surface's `--tools` parser and `AgentSetup.root_tools`. The `init` event reports what the
prompt carries, so a caller can check that the context is clean, and a `claude-subscription` main
model, whose CLI always injects the account email, is warned about.

## Current State

- **Native CLI flags** (`rust/fontaine/src/cli.rs`): `--system-prompt` replaces only the base
  layer; `--disallowed-tools` adds deny rules (`lib.rs:108-139`), which gate calls but leave every
  schema advertised. There is no `--tools` and no `--bare`. `Cli::first_run_flag` (`cli.rs:164`)
  lists every run flag so one given beside a subcommand is refused.
- **Root toolset**: `AgentSetup.root_tools: Option<Vec<String>>`
  (`fontaine-sdk/src/core/agent.rs:167`) filters registration in `register_tools`
  (`core/agent/build.rs:323-336`); only `tool_search` is exempt. `assemble::agent_setup` always
  sets `None` (`assemble.rs:648`); only the SDK surface sets it (`claude_compat/mod.rs:277`), from
  `claude_compat/cli.rs:550` `root_tools()` (`"default"`→`None`, `""`→`Some([])`, list mapped
  through `extensions::map_tool_entry`). The embedding `SessionBuilder` has `builtin_tools`
  (`session.rs:364`).
  - MCP tools that connect after the build are added straight to the tool server
    (`connect_server`, `mcp_supervisor.rs:214` for stand-ins), so `root_tools` restricts them only
    on a rebuild. The `tool_search` comment says MCP tools are not restricted, but the filter does
    restrict them.
  - Provider-native web search is added as a raw `tools` entry by `finish_builder`
    (`build.rs:376-379`, `native_search::offered`), which `root_tools` never sees.
  - With `Some([])`, `DeferredAdvertiser` patches `active_tools([])` (`core/agent/deferred.rs:73-85`).
    Whether each rig wire then omits `tools` or sends `[]` is unverified; OpenAI-style endpoints
    reject an empty array.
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
    (`run.rs:282` `with_hook_context`).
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
  separate). `--bare` skips hooks, LSP, plugin sync, auto-memory, keychain reads and CLAUDE.md
  discovery; context must then be given explicitly. It also ignores user/project/local settings
  files and keeps the default system prompt unless `--system-prompt` is given.

## Design

### `--tools <list>` (native CLI)

- `#[arg(long, value_name = "TOOLS")] pub tools: Option<String>` in `Cli`, also listed in
  `first_run_flag`.
- Parsing moves from `claude_compat/cli.rs::root_tools` into the SDK as
  `fontaine_sdk::core::extensions::parse_tool_list(text) -> Result<Option<Vec<String>>, String>`.
  It accepts `default`, `""`, or a comma/space list of Fontaine or Claude Code names. Entries with
  a specifier and unknown names are refused. `mcp__*` entries are refused with a message that
  `--tools` names built-in tools. The SDK surface keeps its own `Refusal` wrapper around it.
  An invalid value is a usage error (exit 2).
- `SetupParams` gains `root_tools: Option<Vec<String>>`, which `agent_setup` copies into
  `AgentSetup.root_tools` instead of hard-coding `None`.
- **MCP tools are outside `--tools`**, as in Claude Code: `register_tools` also exempts names for
  which `extensions::is_mcp` holds, so a rebuild matches the first build. `tool_search` stays
  exempt.
- **Native web search follows it**: `finish_builder` offers the native search entry only when
  `root_tools` is `None` or contains `websearch`.
- **No empty `tools` array on the wire**: with no tool advertised, the request must omit `tools`
  (and `tool_choice`). Verify per wire (Chat, Anthropic Messages, Responses); where rig sends
  `[]`, `DeferredAdvertiser` (or the provider patch) drops the key instead.
- The run with no tools still has the turn loop. A model with no tools can only answer, so
  `--max-turns 1` becomes a usable cap.

### `--bare`

`#[arg(long)] pub bare: bool`, listed in `first_run_flag`. Headless only: without `-p` it is a
usage error (exit 2), and so is `--tools`. Principle: **`--bare` removes what the model sees and
keeps what gates.**

| Source | Under `--bare` |
|---|---|
| Base layer | Kept unless `--system-prompt` replaces it (as in Claude Code) |
| Instruction files (launch, nested-in-`read`, subagent preambles) | Not loaded |
| Auto memory (layer, `(memory)` root, `memory` tool) | Off for the session |
| Skills, agent files, output styles (user, project, plugin) | Not loaded (`Extensions::default()`) |
| Configured and plugin MCP servers, plugin LSP servers | Dropped before connection |
| Plugin hooks and guardian prose, configured hooks | Kept: they only tighten |
| Hook context added to the model input | Dropped, with one stderr line the first time |
| Settings files (accounts, rules, mode, guardian) | Loaded as usual |
| Guardian's own context (project instructions, environment) | Unchanged |
| `--append-system-prompt` | Kept: the caller gives it |

Plumbing:

- `PrepareParams.bare: bool` (`assemble.rs:360`). In `prepare_session`, `bare` skips the memory
  dir. After `apply_plugins` it clears `config.mcp_servers`, `config.mcp_origins` and
  `config.plugin_lsp_servers`, and it uses `Extensions::default()` in place of `extensions::load`.
- `SetupParams.bare` → new `AgentSetup.bare: bool`. Built agents read it in three places:
  `prompt_layers` passes an empty instruction list, `instruction_stage` is not wired, and the
  subagent preamble skips `instructions::load`. `with_hook_context` drops the notes when it is
  set.
- The SDK `SessionBuilder` gains `.bare(bool)` for parity with its existing `system_prompt` and
  `builtin_tools`. The SDK surface (`claude_compat`) keeps `--bare` unsupported. Its own
  `--setting-sources ""` and `--strict-mcp-config` cover the same ground there.

### Claude subscription

The `userEmail` reminder and the date block come from the Claude CLI itself and cannot be removed.
When `--bare` runs with a `claude-subscription` main model, Fontaine prints one stderr warning
(`fontaine: warning: --bare: the claude-subscription account's CLI adds the account email to
every request; use an API-key account for an identity-free context`) and reports it in `init`
(below). The run proceeds; the issue asks for a warning, not a refusal.

### `init` event (additive within `headless-v1`)

- `bare: bool`.
- `prompt_layers`: array of `{ "layer": "base" | "system_prompt" | "instructions" | "memory" |
  "skills" | "mcp" | "output_style" | "append", "path"?: string }`. There is one entry per layer
  present in `AgentRuntime.prompt_pieces`, and instruction entries carry the file path. A new
  `PromptPieces::layer_list()` builds it, so the event and `/context` read the same source.
- `provider_context`: array of strings naming the context the provider adds that Fontaine cannot
  remove, such as `["account_email", "date"]` for `claude-subscription`. It is empty otherwise.
  The provider kind supplies it through a small method on the provider descriptor
  (`Provider::injected_context()`), so the warning and the event share it.
- `docs/schemas/headless-v1.schema.json` gains the three optional properties.

## Implementation Steps

1. **Shared tool-list parser**: add `parse_tool_list` to `fontaine-sdk/src/core/extensions.rs`
   (with `mcp__` refusal); make `claude_compat/cli.rs::root_tools` delegate to it; move its unit
   tests alongside and keep the compat tests green.
2. **Native `--tools`**: add the flag and the `first_run_flag` entry in `fontaine/src/cli.rs`.
   Parse it in `lib.rs`, failing with exit 2 on an invalid value or without `-p`, and pass it
   through `setup_params` → `SetupParams.root_tools` → `AgentSetup.root_tools`
   (`assemble.rs:562-670`).
3. **Filter fixes** in `core/agent/build.rs`: exempt MCP names in `register_tools`; gate the native
   search entry in `finish_builder` on `root_tools`.
4. **Empty toolset on the wire**: add a wiremock test per wire asserting that `tools` is absent or
   empty with `--tools ""`. Where rig sends `[]`, strip `tools`/`tool_choice` in
   `DeferredAdvertiser::on_completion_call` (`core/agent/deferred.rs`) when nothing is advertised.
5. **`--bare` flag**: add it to `cli.rs` and `first_run_flag`, with a headless-only check in
   `lib.rs`. `PrepareParams.bare` handles memory, MCP, LSP and extensions in
   `assemble::prepare_session`. `SetupParams.bare` → `AgentSetup.bare` drives instructions, the
   nested stage, subagent preambles and hook context (`build.rs`, `setup.rs`, `run.rs`). Update
   every `AgentSetup`/`PrepareParams` literal (tests, ACP, TUI helpers) with `bare: false`.
6. **SDK builder**: `SessionBuilder::bare(bool)` in `fontaine-sdk/src/session.rs`, threaded the
   same way.
7. **Provider-injected context**: `injected_context()` on the provider kind (claude-subscription
   returns `["account_email", "date"]`); stderr warning at headless start when `bare` and the main
   model's provider injects anything.
8. **`init` event**: `bare`, `prompt_layers`, `provider_context` in `events.rs` `Init` and
   `init_event`; `PromptPieces::layer_list()` in `core/prompt.rs`; schema update; regenerate any
   init snapshots/fixtures.
9. **Docs** (below) and the master plan's Decisions lines.

## Files to Modify

- `rust/fontaine/src/cli.rs`, `rust/fontaine/src/lib.rs`
- `rust/fontaine/src/claude_compat/cli.rs`
- `rust/fontaine-sdk/src/core/extensions.rs`
- `rust/fontaine-sdk/src/assemble.rs`
- `rust/fontaine-sdk/src/core/agent.rs`, `core/agent/build.rs`, `core/agent/setup.rs`,
  `core/agent/deferred.rs`
- `rust/fontaine-sdk/src/run.rs`, `rust/fontaine-sdk/src/session.rs`
- `rust/fontaine-sdk/src/core/prompt.rs`, `rust/fontaine-sdk/src/events.rs`
- provider descriptor for `claude-subscription` (`core/providers/...`)
- `docs/schemas/headless-v1.schema.json`, `docs/headless.md`, `docs/configuration.md`,
  `docs/claude-subscription.md`, `docs/embedding.md`, `docs/tools.md`
- `rust/fontaine/tests/headless_tools.rs` (or a new `headless_bare.rs`), SDK unit tests
- `tasks/fontaine_harness_plan.md` (`### Headless` Decisions)

## Trade-offs

- **`--bare` keeps settings files** (Claude Code's ignores them): Fontaine's settings carry the
  accounts `--model` resolves against and the deny rules and guardian config that gate every call.
  Dropping them would loosen permissions and break model resolution. `--bare` is about the model's
  context, not the permission posture.
- **Hooks keep running but their context is dropped** (Claude Code skips hooks): a hook can tighten
  a decision, and a CLI flag that removes tightening would weaken the floor. Dropping only the text
  a hook adds to the model input gets the clean context without that.
- **Plugins load but contribute nothing model-visible**: their hooks and guardian prose are
  gating; their skills, servers and LSP are context.
- **`--bare` without `--system-prompt` keeps the base layer**, as Claude Code keeps its default
  prompt. The base names the workspace roots, so a probe that wants no paths passes
  `--system-prompt`; the docs say so.
- **Reuse `root_tools` rather than a new "advertise nothing" switch**: the filter, the SDK surface
  and the subagent bound already key on it; a separate switch would be a second source of truth.
- **Warn, not refuse, on claude-subscription**: the issue asks for a warning, and `init`'s
  `provider_context` lets a caller fail its own probe programmatically.
- **`prompt_layers` in `init` rather than `doctor`**: `init` describes the exact session the run
  used, after `--bare`, `--system-prompt` and plugins applied; `doctor` would describe a
  hypothetical one.

## Decisions

## Documentation

- `docs/headless.md`: rows for `--tools` and `--bare` in the flag table. A short "Clean model
  probes" section covers what `--bare` drops and keeps, pairing it with `--system-prompt`, the
  `init` fields to check, and the claude-subscription caveat.
- `docs/schemas/headless-v1.schema.json`: the new `init` properties.
- `docs/configuration.md` (CLI flag table near line 1679): the two flags.
- `docs/claude-subscription.md`: the CLI's account email and date block cannot be removed, so
  `--bare` warns.
- `docs/embedding.md`: `SessionBuilder::bare`.
- `docs/tools.md`: `--tools` narrows the built-in set; MCP tools are governed by MCP config.

## Testing Strategy

Unit tests (SDK):

- `parse_tool_list`: `default`, `""`, a Claude/Fontaine name list, a specifier, an unknown name,
  an `mcp__` name, and duplicates.
- `PromptPieces::layer_list`: each layer present or absent, with instruction paths.
- `native_search` offering under `root_tools` `None`, `Some([])` and `Some(["websearch"])`.
- `register_tools` keeps MCP tools and `tool_search` under `Some([])`.
- `injected_context` per provider kind.

Headless integration tests (wiremock endpoints, sandboxed `FONTAINE_CONFIG_DIR` and `HOME`):

- `--tools ""`: the captured request has no tool definitions on each wire (Chat, Anthropic,
  Responses), `init.tools` is `[]`, and `--max-turns 1` ends with a `success` answer.
- `--tools read,grep`: exactly those two tools advertised.
- `--bare --system-prompt X`: with a project `CLAUDE.md`, a `<config>/FONTAINE.md`, a
  `$HOME/.claude/CLAUDE.md`, auto memory with a `MEMORY.md`, a user skill, a configured MCP
  server, and a `SessionStart` hook that adds context, the request's text contains `X` and the
  prompt and none of the markers. `init.bare` is true and `init.prompt_layers` is
  `[{layer: "system_prompt"}]`. A deny rule from settings still denies (with `--tools read` and a
  denied read). This is the acceptance case from the issue, and a leak here is silent, so it is
  automated.
- `--bare` or `--tools` without `-p` → exit 2; an invalid `--tools` value → exit 2.
- A claude-subscription main model with `--bare` (using `claude_cli_double`) prints the warning
  and `init.provider_context` lists `account_email`.
- Existing `claude_compat` `--tools` tests stay green after the parser move.

## Manual Verification

1. `fontaine -p "list your tools" --tools "" --bare --system-prompt "You are a helpful
   assistant." --model <api-key account>/<model> --output-format stream-json`. Expected: the answer
   names no tools, and `init` shows `tools: []`, `bare: true` and a single `system_prompt` layer.
   This needs a live model, which the tests never call.
2. Same with `"quote anything you know about me"` → the model reports nothing personal.

## Open Questions

- Should `--tools` also be accepted in the interactive TUI? This plan keeps both flags headless
  only, matching the issue's scope.

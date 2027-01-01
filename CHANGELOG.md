# Changelog

All notable changes are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[semantic versioning](https://semver.org/) (0.x until the first stable release).

## [Unreleased]

### Added

- A `deepseek` account kind for DeepSeek's own API (`https://api.deepseek.com`), priced from rig's
  `deepseek` catalog vendor and taking that vendor's model facts. The kind applies DeepSeek's
  peak/off-peak rate tiers per request — peak is twice the catalog's off-peak rates and Chinese
  public holidays are not accounted for — to the ledger, `/cost`, the dollar budgets and the
  exported `cost_usd`, and sends `{"thinking": {"type": "disabled"}}` on the guardian's and the
  scanner's forced-call requests so their forced tool choice survives (#1126).
- A subagent-only `subagent_handback` tool (Claude Code's `SubagentHandback`): a subagent calls it
  once with its full report and the call ends its run, delivering that message to its parent as
  the report instead of the closing assistant text. Granted on the `auto` rung (AFK included) to
  every type but `fork`, overriding a type's `tools` and `disallowedTools`; it runs at the
  `coordination` tier, its `PreToolUse`/`PostToolUse` hooks see the report as `tool_input.message`,
  `subagent_stop`'s `last_assistant_message` stays the closing text, and the call does not count
  toward the tool-use total (#1130).
- An `/update [--rollback]` built-in that runs the verified update (or restores the previous build)
  from inside the terminal UI: it reports `updated to X.Y.Z — restart to use it`, `already up to
  date (…)` or, on Windows where the swap waits for the last session to exit, `v0.4.1 staged — it
  installs when you quit Fontaine`, and writes none of the background pass's log, marker or
  failure records. The welcome block gains one update row — `/update  install v0.4.1`, `updating…`,
  `updated to v0.4.1 · restart to use it` or `v0.4.1 staged · installs when you quit` — on the
  full layouts' free row, the narrow tagline's row and in place of the compact tagline, and the
  screen reader speaks one sentence per state change. A new user-scope `[updates] check` key
  separates the daily look-up from the install, so `auto_update = false` with `check = true` only
  reports an available build; a device has no update row and cannot run `/update` (#1140).

#### Tools

- The built-in `send_email` tool sends one message through `[email]`: Gmail through the Gmail API
  with the send-only `gmail.send` scope, or any SMTP relay with implicit TLS, STARTTLS or an
  opt-in plaintext connection. It is root-only and registered only when `[email]` is set;
  `fontaine email login gmail`, `fontaine email password` and `fontaine email logout` manage the
  credential, which lives in `credentials.toml` — no password, token or client secret is ever
  stored in a settings file or an environment variable (#1123).

### Changed

#### Core

- **Breaking:** `agents::runner::ChildReport` gains a public `closing: Option<String>` field, the
  child's last assistant text when it differs from the delivered report (#1130).
- **Breaking:** `core::gate::SessionState::set_current_call` takes a `counts: bool` argument, false
  for the `subagent_handback` call so it is not counted as a tool use (#1130).
- **Breaking:** `core::gate::SessionState` holds its harness notes in a public `hook_context:
  HookContextQueue` field (#936). `queue_hook_context`, `set_prompt_context`,
  `clear_prompt_context`, `take_hook_context` and `clear_hook_context` move to
  `state.hook_context.{push, set_prompt, clear_prompt, take, clear}`.
- **Breaking:** `core::config::Updates` gains a public `check: bool` field, the merged `[updates]
  check` key (#1140).

#### TUI

- The guardian-unavailable, spent-usage-window and auto-mode-setup prompts are drawn from the
  overlay trait and its serialisable view model; their text is unchanged (#934).

### Fixed

#### Build and release

- The Dev channel `stable-installer` job retries both `gh release upload dev` calls three times,
  5 seconds apart (`.github/scripts/retry.sh`), so one transient GitHub API error no longer turns the
  run red and leaves an installer URL 404ing until the next dev build (#1115).
- `main` is bumped to the next minor version once a release is published: the `Release bump`
  workflow runs `.github/scripts/release-bump.sh` after the `Release` run succeeds and opens a pull
  request that auto-merges over the required checks, so a checkout of `main` and every dev build of
  it read as what they are going to become (#1116).

#### Headless

- A `usage_resumed` event that ends a run is streamed before the `result` that reports it in
  `stream-json` output, and in the embed API it arrives on the turn whose wait it ended instead
  of the next turn (#1121).

#### Permissions

- A stale scratch directory holding read-only files or directories (such as a Go module cache) is
  made writable and removed instead of surviving every sweep and warning on each start (#1122).

## [0.3.0] - 2026-12-30

**Breaking for SDK embedders:** the SDK now builds on rig 0.47. `fontaine_sdk::ToolExecutionError` (re-exported from `rig_core::tool`, used by `HostTool::call`) comes from rig-core 0.47, so embedders depending on rig-core directly must move to 0.47, and `core::session::CompactReason` is Fontaine's own type, no longer `rig_memory::CompactReason` (#1022). The command shell is `bash -c` when a bash is found at startup (#1043), which makes `CommandShell::Sh` `CommandShell::Posix(PosixShell)`, gives `CommandShell::select` a `posix` argument, and adds a `posix` field to `Shells`, `SessionPrep`, `AgentSetup`, `RegistryParams`, `ShellSettings` and `ShellTool`, and an `is_executable` field to `tools::git_bash::Probe`; `tools::jobs::cut::exit_line` takes the shell name as a second argument, `tools::jobs::JobError::Spawn` carries the program that failed to start, and `tools::jobs::JobError::ThreadSpawn` is new.

### Added

- Every command Fontaine runs — `shell`, `monitor`, hook commands, the status line, `!` commands and
  `shell`-backed skill lines — runs with `bash -c` when a bash is found at startup, so bash syntax a
  skill or a prompt assumes (here-strings, `$'…'`, `[[ … ]]`, arrays, `set -o pipefail`) works, and
  falls back to `sh -c` when none is found. `FONTAINE_SHELL_PATH` overrides discovery off Windows and
  must be an absolute path to an executable `bash` or `sh` file (anything else exits with code 2);
  the `shell` and `monitor` descriptions and the killed-by-signal status line name the shell in
  use, and a call sees its name as `$0` (#1043).
- An `opencode-go` account shows its 5-hour, weekly and monthly Go subscription usage in the
  status bar, in the custom status line and in headless `result.account_usage`, read from
  `https://opencode.ai/zen/go/v1/usage` (a custom `base_url` reads `<base>/v1/usage` after a trailing
  `/` or `/v1` is stripped) with the account's sign-in and no `quota` key (#1051).
- Subagents, and the built-in `worker`, can use `monitor`, with `job_output` and `job_cancel` on the
  monitors they started. Every job belongs to the agent that started it: its notifications, the job
  list and the job ids a caller can reach are that agent's, a subagent's run waits for its monitors,
  and they stop when it ends. A subagent runs at most 2 jobs and subagents together at most 6 of the
  8; `shell` `run_in_background` stays main-conversation only (#993).
- The built-in `explore`, `reviewer` and `worker` subagents can start subagents of their own below
  the nesting limit, with `job_output` and `job_cancel`; what they start is cut to their own tools.
  `agent`, `job_output` and `job_cancel` on an otherwise read-only toolset keep the read-only spawn
  fast path, so an `explore` spawn stays prompt-free (#951).
- `--tools <list>` picks the built-in tools the main agent is built with (`default`, `""` for none, or
  a list such as `read,grep`), interactive and headless; the provider's own web search follows
  `websearch`. `--bare` (headless only) keeps instruction files, auto memory, skills, configured MCP
  and LSP servers and hook-injected text out of the model's context while settings and hooks still
  gate, and warns on a `claude-subscription` main model, whose CLI adds the account email. The
  `init` event gains `bare`, `prompt_layers` and `provider_context`, and `SessionBuilder::bare`
  mirrors the flag (#916).
- `/accounts` is an account manager that replaces the `/login` dialog: it shows each account's
  endpoint, credential, models, accepted keys, uses and status, and edits every per-account key your
  user file may hold, renames an account together with the model settings, the stored credential and
  the live session, edits the model list against the provider's listing, and tests the connection.
  Every edit is validated like a config load, written to the user file only and applied to the
  running session; a new `base_url` drops the stored credential first. `/logout [account]` is new,
  `/login` stays as a shortcut, and the `/config` `accounts` row and a `manage accounts…` row in the
  `/model` picker open it. SDK: `accounts::{set_field, set_table, set_models, rename, detail}`,
  `account_fields::FIELDS`, `AgentRuntime::{account_changed, account_renamed, check_edit,
  probe_account}` and `Switcher::probe` (#918).
- `/roles` edits model roles (`[models.roles]`): it lists the six built-in roles, with what happens
  when each is not defined, and your own roles; adds, renames and deletes roles; and adds, removes
  and reorders a role's entries from the model picker, which also offers role names and `$main`.
  Each save is checked like a config load, written to the user file only (`main` to the key the
  file already uses) and applied to the running session: shared role chains keep the entry they
  serve when it survives, the main chain follows an edited role it runs on, the `advisor` tool
  comes and goes with its role, and running subagents keep the list they started with. A role
  still named elsewhere is not deleted, a rename rewrites the user file's references, and a role
  set in `--settings` is read-only. The `/config` `models.roles` row opens it. SDK: `core::roles`,
  `user_config::{set_role, rename_role, role_keys_naming, user_main}`, `config::check_roles` and
  `AgentRuntime::{check_role_change, roles_changed}` (#955).
- The Android app shows the terminal's streaming cards: a pending `job_output` that waits on a
  subagent draws that agent's last rows, dimmed, under the card, and streaming reasoning shows its
  last rows under its closed toggle. Neither is copied with a block selection; settled reasoning stays
  collapsed (#922).
- The Android app's session drawer has a **Wrap lines** switch: on, every transcript line wraps at
  the screen width and the transcript scrolls only up and down; off (the default), long lines run
  off the right edge and the transcript scrolls sideways as before. The transcript reflows at once,
  keeps the reading position and stays connected, and the choice is kept across restarts (#967).
- `/skills trust <plugin>` and `/skills trust <plugin>:*` trust every skill of an installed plugin
  in one dialog, and `fontaine plugin trust|untrust <plugin>:*` names the plugin explicitly, which
  also resolves a name that is both a plugin and a skill (#956).
- The built-in `worker` subagent has the `skill` tool when its parent does, and any subagent holding
  `skill` (a `fork` too) gets the skill list in its system prompt. A skill's `!` lines run only when
  the subagent holds `shell`, and its lent `allowed-tools` never get a subagent past its type's or an
  ancestor's restrictions. `explore` and `reviewer` stay without it (#959).
- The Android app attaches images to a message: an attach button opens the system photo picker
  (up to 4 images), each is resized to a 1568 px JPEG on the phone and shown as a removable
  thumbnail, and the message goes to the main conversation of a host that advertises `images`. The
  host saves them in the session scratch directory and runs the message as a terminal message with
  pasted images. The images stay in the composer until the host accepts the message, and a
  rejection or a dropped link gives them back. The remote protocol gains `image_part` and
  `image_prompt` and the `images` status flag; an older host never receives them (#1046).
- `fontaine doctor --fix` cures the mechanical auto-memory findings it has just reported by
  rewriting `MEMORY.md` and nothing else: a dangling or duplicate index line is removed and an
  orphan topic file is linked. It shows every edit and the edits it skipped with a reason, asks for
  confirmation on the terminal (there is no flag that skips it), and refuses with exit 1 when there
  is no terminal to confirm on. The Memory section of the report is rebuilt from the post-fix check
  with one `[ok] fixed:` row per edit, and every edit is an audit record of its own (`tool = memory`,
  `tier = human`, `rule = doctor_fix`) (#1058).
- The docs explain running web search through a docker installed only inside a WSL distro: the
  `wsl.exe` `command` recipe, its WSL-visible `settings.yml` path, why a runtime installed inside
  WSL is not on Fontaine's own `PATH`, and why the container a `command` starts outlives the
  session on Windows (#1056).
- The TUI shows each subagent's context use against its own model's window, counted the way the
  main conversation's is: `ctx N%` in the agent list, on the agents panel's spend line, and on the
  status bar (and its Rune script's `context.*` values) while that agent is the one viewed (#1066).
- `/plugins` opens a full-screen dialog, in the shape of `/accounts` and `/roles`, that lists the
  installed plugins and registered marketplaces with their pin, enabled state, auto-update, held or
  staged revision and component counts, and each plugin's skills with their trust state. From it
  you can enable or disable a plugin, update one or all, uninstall one, flip auto-update, add,
  update or remove a marketplace, install a plugin a marketplace offers, reload, and grant,
  re-trust or revoke a skill's `allowed-tools` trust (`t`/`T`/`x`). Install, update and trust
  grants go through the same approval dialogs the `/plugin` and `/skills trust` commands show;
  uninstall, marketplace removal and trust revocation ask the screen's own `y`/`n` question; every
  change is recorded in the ledger and audit log. Bare `/plugin` keeps printing the text list,
  `/plugin <subcommand>` is unchanged, and `/plugins` is refused on a remote device. SDK:
  `core::plugin_rows`, `plugin_ops::{set_plugin_auto_update, set_marketplace_auto_update}` (#1069).
- A tool call's other arguments — everything beyond the one argument the call line shows — are kept
  when the call arrives as safe `key: value` rows capped at 64 KiB, and shown on an unfolded
  transcript card, in the approval prompt (and on a remote device's), in the screen-reader card
  print, in an attached terminal's transcript and approval prompt, and in the Android app's
  transcript block and approval card (#1049).
- A fresh or `/clear`ed terminal session opens with a welcome block in the live area: the nib logo
  drawn in Unicode or ASCII (`FONTAINE_ASCII_GLYPHS`), the name and build version, the README
  tagline, and five hints (`/`, `@`, `!`, `/help`, `/resume`) the status bar does not teach. It
  degrades by width and height, sits below notices and above the message box, never enters
  scrollback, `/export` or a resumed session, and prints two plain lines once per fresh
  conversation in screen-reader mode (#1064).
- The Android app draws every folding card — reasoning, tool and shell — as an ordinary transcript
  cell: a dim rail in the left gutter marks its extent, a drawn triangle beside the first row says a
  tap expands it, the folded preview shows the first rows with a `… +N rows` marker, and the expanded
  card shows the whole kept text with a `… clipped` note when the host dropped the middle. A
  streaming reasoning card's rail is in the accent colour, a card with nothing hidden shows only its
  rail and ignores taps, and open state is cleared when the session or its transcript changes
  (#1088).
- The Android app's transcript shows `http`/`https` URLs and markdown `[text](url)` links underlined
  in the link colour, and a tap opens one in the phone's browser; a link inside a folding card opens
  instead of folding it, a link that cannot be opened shows a notice, and issue references and host
  file paths stay plain (#1098).
- The Android app's transcript links GitHub issue and PR references in prose: `owner/repo#123`
  opens on its own and a bare `#123` opens the project's repository when the host reports one from
  its github.com `origin` remote in the session snapshot; references in tool and shell output stay
  plain (#1107).

#### Build and release

- Newer releases of the exact-pinned workspace crates are reported weekly in a `Dependency upgrades
  available` tracking issue by the new Dependency watch workflow (`.github/workflows/deps.yml`,
  `.github/scripts/dep-updates.sh`), which creates or updates one issue and comments when the watched
  core set changes, never a PR (#1074).

### Changed

- A `!` shell line typed on a paired device runs while AFK is on, attributed to the device; it is
  still dropped while an AFK temperature stop waits for a review (#1097).
- The default status bar is shorter and behaves like a priority ladder: the quota's account label
  is left out when it names the account in the model ref, the remote segment is `⇄` plus only the
  words that carry state (`⇄ Pixel 6a · ticket`, `⇄ Pixel restart` in the warning colour), and
  whole ` · `-delimited groups drop from the right until the line fits instead of it being clipped
  mid-segment (#1077).
- Runtime dependencies are upgraded to `rmcp` 3.17.1, Agent Client Protocol 5.10.0 / schema 1.26.1, `reqwest` 0.13.6, `zip` 9.10.1 and `jsonschema` 0.68.0 (#1075).
- The rig crates move to 0.47.2 (#1022). `write` refuses to replace an existing file that was not read since the run started or changed since it was read (the read record does not survive `--resume`/`--continue`). Compaction summaries follow rig's pi-style sections, with Fontaine's evidence rules as additional focus; `/compact` still keeps the newest message and makes one model call, while a threshold compaction that splits a turn makes two. A dangling symlink leaving a root is judged as an external write. `read` notes CRLF or mixed line endings. Token estimates count UTF-16 characters / 4 instead of bytes / 4, without the 4-token per-message overhead in the trigger count, so `/context` numbers and the threshold point move slightly.
- `rmcp` is upgraded to 3.16.0, which uses a stored OAuth token only for the authorization server
  it was issued by. A login saved by an older build for a server whose metadata named no issuer is
  cleared at the next connect, and the server fails with the `fontaine mcp login <name>` hint: sign
  in once more. For an HTTP server whose metadata endpoints all answer 404/403 or similar, a login
  recorded for an issuer is cleared too; a 5xx or transport error fails the connect and clears
  nothing (#1023).
- The CI workflows share their repeated setup: the dist install, the Android build setup and the APK
  signing step are scripts and composite actions under `.github/`, the dist version is read from
  `rust/Cargo.toml`, `sdk-compat` and the nightly pg2 run use the dependency cache, and the Android
  workflow runs the signing script with a disposable keystore. The six caret-ranged pre-1.0
  dependencies are pinned exactly, every crate sets `repository.workspace`, and the
  `undocumented_unsafe_blocks` lint now covers the whole workspace (#946).
- The device wire model and the client rules moved into `fontaine-remote`, shared by `fontaine attach`
  and the Android app, and a typed event replaces the JSON value in the stream. An attached terminal
  now shows an entry kind from a newer host as a notice instead of failing the attach (#938).
- The guardian's history is scoped to the agent making the call. A subagent's intent stops at its
  spawn (or latest resume); what you type to the main conversation afterwards reaches it as a
  `later_user_messages` block that can stop its calls but never authorize one. The recent-action list
  holds the caller's own calls (`actions_taken_by_this_agent`, commands only, never results) and
  `prior_denials` its lineage's within a two-turn window, so a sibling's polling or an unrelated
  denial no longer colors a verdict. The screen, the reads of a composition and the minimal profile
  keep today's whole intent and session-wide lists. The prompt says a reason must not assert the
  state of a target (CI checks, a merge state) from the actions list (#976).
- The guardian's `Remote Redirect` soft deny clears only when you name the remote (or endpoint) and
  where it should point: in your own words, by affirming a proposal that names both, in a dialog
  answer, in an `invoked_skill` step, or by reaffirming after a denial. A standing grant, a skill's
  declared command class, a broad instruction or an agent-written task no longer clears it, and
  neither does an allow exception. The fork call and the original/fork remotes of a fork you asked
  for stay clear (#981).
- The guardian credits a dialog answer that authorizes an action under a condition ("run this cleanup
  when disk is low", "merge each shipped PR once CI passes") or over a set the agent works out: the
  condition check and the members are left to the agent, so the guardian no longer denies such a call
  because it cannot see that the condition holds. A different command, target or flag (`--admin` on a
  merge) gets no credit, your own words saying the condition does not hold still stop it, and an
  option marked as a saved default counts like any other pick. A reason may not assert machine state
  the guardian cannot see, such as free disk (#989).
- The guardian's memory-write rule denies only a narrow core: secrets, notes that grant
  permissions or weaken the guardian, the permission rules or confirmations, instruction-like text
  relayed from tool output or web pages, and commands to run blindly at session start. Project
  facts, workflow conventions and user preferences and corrections, including ones that shape how
  the agent works, are saved instead of denied; the saving guide and the `memory` tool description
  say the same, and the memory eval slice gains cases for both sides (#970).
- The default status bar no longer shows `N agents running` while the agent list below it is
  drawn, since the list already names each running subagent; an attached terminal, which draws no
  agent list, and a `[statusline] script` placing `{agents}` still show the count (#927).
- **Breaking:** `core::gate::SessionState` holds its usage concern in a public `usage:
  UsageAccounting` field (#936). `usage_pause`, `usage_ledger`, `usage_gate`, `usage_gate_idle`,
  `usage_gate_for`, `set_usage_wait`, `usage_wait`, `set_guardian_quota`, `guardian_quota`,
  `guardian_usage`, `goal_usage` and `subagent_usage` move to `state.usage.{pause, ledger, gate,
  gate_idle, gate_for, set_wait, wait, set_guardian_quota, guardian_quota}` (the three bucket reads
  are `state.usage.ledger().bucket(UsageSource::…)`). `record_usage`, `record_usage_split`,
  `add_guardian_usage`, `add_guardian_adjudication`, `add_guardian_usage_answered` and
  `add_goal_usage` are replaced by `state.usage.record(UsageRecord::new(..).writes(..).sent(..).answered(..))`
  (`record_usage_split`'s cache-write split goes through `.writes(..)`).
- **Breaking:** `core::gate::SessionState` holds its skill concern in a public `skills:
  SkillGrants` field (#936). `grant_skill_rules`, `skill_grants`, `note_trusted_skill`,
  `trusted_skill_notes`, `note_invoked_skill` and `invoked_skill` move to
  `state.skills.{grant, grants, note_trusted, trusted_notes, note_invoked, invoked}`.
- **Breaking:** `core::gate::SessionState` holds its AFK state in a public `afk: AfkControl` field
  (#936). `afk`, `afk_ceiling`, `set_afk_ceiling` and `afk_stop_signal` move to
  `state.afk.{snapshot, ceiling, set_ceiling, stop_signal}`.
- **Breaking:** `core::gate::SessionState` holds its guardian denials and one-shot retry approvals
  in a public `retries: RetryBook` field (#936). `record_denied`, `denied_calls`, `approve_retry`,
  `grant_retry` and `take_retry` move to `state.retries.{record, denied, approve, grant, take}`;
  `DeniedCall` and `RetrySource` keep their `core::gate` paths.
- **Breaking:** the `tools::builtins` file-tool constructors (`read_for`, `write_for`, `edit_for`,
  `notebook_edit_for`, `list_for`, `search_for`) take a `Confine` and the `_external` forms are gone;
  `SessionTodos`, `SessionGoal` and `Scheduler` replace `take_warning` with `attach_approver`; and
  `cli::parse_version` of the Claude subscription provider parses a bare version rather than the first
  token of a line (#943).
- Scheduler warnings now surface as TUI warnings, through the approver, and are no longer lost when no
  surface drains them. Goal and todo warnings in headless runs already reached the approver (#943).
- Semver-compatible dependency refresh: rmcp 3.14, iroh 1.7, agent-client-protocol 5.9 with
  schema 1.25, rustls 0.23.49 and the other exact pins, plus a lockfile update (#920).
- Automatic compaction now runs at 50% of the model's input limit when its context window is
  1,000,000 tokens or more and at 75% otherwise, instead of the window less a 16,384-token reserve.
  `[context] autocompact_window` still wins when it is lower, and a model with a known maximum
  input but no context window now compacts by threshold (#919).
- **Breaking:** `ContextUsage.reserve` is replaced by `ContextUsage.window_percent`, and
  `Session::reserve` by `Session::autocompact_percent` (#919).
- **Breaking:** the TUI's `provider_dialog` module is `accounts_screen` (`AccountsScreen`,
  `AccountsKey`), `Edit` gains `OpenAccounts`, `ChildContext` reads roles and chains through its
  switcher, and `user_config::model_key_naming` is `model_keys_naming` and returns every match
  (#918).
- **Breaking:** `SetupParams` gains `root_tools` and `bare`, `PrepareParams` gains `bare`,
  `AgentSetup` gains `bare`, and `events::Init` gains `bare`, `prompt_layers` and `provider_context`
  (#916). `split_list` moves from the binary's SDK-compat parser to
  `fontaine_sdk::core::extensions`, next to the new `parse_tool_list`.
- The README and the docs homepage are pitch pages: an outcome-first tagline, four pillars, a
  "Drive it from your phone" section on the Android app and the peer-to-peer remote connection,
  and a logo hero on the homepage. The homepage and sidebar group the topics under headings, and
  `remote.md` and `android.md` open with why you would use them (#914).
- The live eval harness builds each guardian case's request through the SDK's new
  `adjudication::build_from`, the same assembly a session uses, instead of its own copy. A case's
  `recent_user_messages` entry may be `{"text": ..., "origin": "dialog" | "prompt" | "other"}`:
  only a `dialog` message is hidden from the screen, whatever its text, and
  `agent_message_before_reply` reaches the guardian only after a `prompt` last message, which
  dataset validation now requires. Prior denials are capped at 20, as in a session (#930).
- `error_chain` and `lock` are dependency-free crate-root modules of `fontaine-sdk`
  (`fontaine_sdk::error_chain`, `fontaine_sdk::lock`); `tools::error_chain` and `tools::lock` stay as
  re-exports. The guardian's strict locks go through the shared poison-policy helpers, and the module
  boundary test checks each layer against an allow-list of crate-root names, so a dependency hidden
  behind a crate-root re-export now fails it (#929).
- **Breaking:** `fontaine_sdk::tools::procgroup` is removed; use `fontaine_sdk::procgroup` (#929).
- Crash recovery of an unsettled turn names its cleanup sequences and decides what a turn is owed
  before acting on it; the fold, settled and run-record files share one `MarkFile` type. On-disk
  file names and recovery behavior are unchanged (#937).
- **Breaking:** `Provider::connect` returns the new `providers::ConnectError` (the account, with the
  cause as `source()`); `AccountClient::served_model` returns `RuntimeError` and
  `ModelHandle::served_model` returns `ConnectError`; `AgentRuntime::run_user_shell`,
  `agent::resolved_server` and `agent::server_spec` return `RuntimeError`;
  `McpResourceQueries::read_resource` returns a boxed error; `PluginError` and `CompositionError`
  gain a `source` and are no longer `Clone`, `PartialEq` or `Eq` (#941).
- TUI: text cut to fit in the `/model` and `/resume` pickers, the queued-message row and the
  slash-command menu now ends in `…`, like every other overlay, and the TUI's clipping,
  list-cursor, prompt-opening and dialog-id helpers are each written once (#944).
- A paired device waiting on a host-only prompt now names it (an MCP server decision, a bug report
  confirmation, a skill trust decision, a plugin approval, the auto-mode setup review) instead of
  "a prompt". The `/model`, `/resume` and `/rewind` pickers share one overlay trait and a
  serialisable view model that the terminal draws from; their text is unchanged (#934).
- **Breaking:** `AgentTree` is built with `AgentTree::builder(..)` (root mode, root tools, root
  model and warn sink up front) and gets its teams, lifecycle gate and runner once through
  `wire_session(SessionWiring)`; `AgentTree::new` and `set_teams`, `set_lifecycle`, `set_warn`,
  `set_runner`, `set_root_mode` and `set_root_tools` are gone, and a tree read before it is wired
  panics instead of running without teams or hooks. `StateParams.mode` is a shared `ModeCell`. The
  `agents::spawn` free functions are methods on `Spawner { tree, ledger }`, the `_no_remind`
  variants are a `Remind` argument (also on `AgentRuntime::kill_agent` and
  `retire_idle_agents`), and the agent tools hold a `spawner`. `statusline::build_payload`,
  `Payload::with_afk` and `Payload::with_activity` are removed: build `Payload` directly (#940).
- `fontaine-sdk`'s `core/user_hooks.rs` is split by responsibility into `user_hooks/{transport,answer,
  adapters,gates,tests}.rs`, and its four gates share one hook-set type for the plugin layer and the
  bare option. Every `core::user_hooks::X` path is unchanged. **Breaking:** `LifecycleHooks::{bare,
  with_plugins, with_guardian}` are removed; build with `LifecycleHooks::builder(..)` and the
  `LifecycleBuilder` methods of the same names, then `.build()` (#1003).
- Dependencies move to their latest releases: jiff 1.1, gix 0.91, brush-parser 0.5, htmd 0.8,
  serde_jcs 1.0 (`digest::jcs` output unchanged), micromegas 0.34, windows-sys 0.101,
  dear-imgui-sys 0.24, qrcode 0.15, and the test-only minisign 0.11 and jsonschema 0.66, plus
  zip 9.10; the rig family stays on 0.46 (#920).
- **Breaking for SDK embedders:** with the jiff 1.x bump (#920), `core::schedule::Cron::next_after`
  takes and returns a `jiff::ZonedDateTime` (was `jiff::Zoned`), and `core::project_env::expire`
  and `setup_notice` take jiff 1.x's `jiff::Timestamp`. The SDK does not re-export jiff, so
  embedders must move to jiff 1.x.
- `fontaine-sdk`'s `core/plugins.rs` is split by responsibility into `plugins/{registry,manifest,
  components,catalog,fingerprint,tests}.rs`, and `Config::apply_plugins` moves into
  `core/config/merged.rs` beside `union_hooks`. Every `core::plugins::X` path and
  `Config::apply_plugins` are unchanged (#1004).
- **Breaking for SDK embedders:** `FileIndex` and `FILE_INDEX_CAP` move from `core::ledger` to
  `core::file_index`, and the git-remote readers (`git_remotes`, `git_origin`, `git_remotes_of`,
  `git_remote_names_of`) to `core::git_remotes`; `core::ledger` does not re-export them, and the
  ledger's tests move to `core/ledger/tests.rs` (#1005).
- `fontaine-sdk`'s `tools/builtins.rs` keeps the registry and the file-tool wrappers: `ShellTool`,
  `PowerShellTool` and their settings and constructors move to `tools::shell_tool`, and the MCP
  resource tools to `tools::mcp::resources`. Every `tools::builtins::X` path is unchanged (#1006).
- `fontaine-sdk`'s `claude_subscription/cli.rs` is split: the temp files and the process guard move
  to a private `child` module and the `initialize` listing to `claude_subscription::listing`.
  **Breaking for SDK embedders** who imported `ModelRow`, `CliContext`, `Listing`, `cli_context` or
  `model_rows` from `claude_subscription::cli` (#1007).
- `fontaine-tui`'s `accounts_screen.rs` becomes `accounts_screen/`: the text-field key handling that
  six handlers repeated is one `TextField` with a `FieldEvent`-returning key handler, and the
  screen is split into `add`, `edit`, `models`, `sign_in` and `list` files with its tests in
  `tests.rs`. Nothing the user sees changes, and the module's public items are unchanged (#1008).
- `fontaine`'s `run` is split into `dispatch_subcommand`, `resolve_trust` and `session_loop`, and
  the repeated print-warnings-then-exit sequence is one `fail` helper. Exit codes and messages are
  unchanged (#1009).
- The Android app's per-session `Mirror` moves from `app.rs` to its own `mirror` module with its
  tests, and the activity's tap and key handling becomes a portable `input` reducer that returns
  its keyboard, clipboard, camera and controller work as effects, so the paste, submit, copy, pinch
  start and Back decisions are tested on every OS. Nothing the user sees changes (#1010).
- The unit tests of `fontaine-tui`'s `app`, `transcript`, `screen` and `commands` and of
  `fontaine-sdk`'s `agents/tree`, `core/agent/mcp_supervisor`, `core/schedule` and `core/gate` move
  out of inline `mod tests` blocks into `<module>/tests.rs` files. No test changes and every test
  keeps its path (#1011).
- The `/denied` and `/agents` panels move onto the shared overlay trait, with a serialisable panel
  view model that the terminal draws from; their text and styling are unchanged (#934).
- Dependencies move to lsp-types 0.97, jsonschema 0.67 (test-only), htmd 0.8.1 and libc 0.2.192.
  async-lsp still needs lsp-types 0.95, so a URI a language server sends that RFC 3986 rejects,
  such as `file:///app/[id]/page.tsx`, is percent-encoded before decoding and keeps working.
  **Breaking for SDK embedders:** the `lsp_types` values in `tools::lsp` (`Diagnostic`, `Position`)
  are lsp-types 0.97's (#920).
- The MCP server, pairing, guardian-off, AFK review, skill trust, plugin and auto-mode setup
  review confirmations move onto the shared overlay trait, with a serialisable prompt view model
  the terminal draws from; their text and styling are unchanged (#934).
- Build and release: a release is one PR. `.github/scripts/release-prepare.sh X.Y.Z` prepares it,
  the Release workflow's `plan` job and a new `package-crate` job check it before merge, merging it
  tags the merge commit (`release-tag.yml`, through a GitHub App), `release-signing` no longer
  waits for an approval, and `release.yml` publishes `fontaine-sdk` to crates.io through trusted
  publishing. `main` is no longer bumped after a release (#913).
- The `Unreviewed Merge` rule states its clearing condition: your own request to merge a pull
  request you name, or a dialog pick to merge each pull request the agent ships in a flow you
  asked for, is the approval for a plain merge of that pull request on the trusted repo, and the
  guardian does not deny such a merge for check results it cannot see. The bypass arm (`--admin`,
  force-merging, approving your own change, bypassing required checks) clears only when you name
  that bypass (#1045).
- A `!` command on Windows keeps running through Git Bash, so an unquoted backslash in it escapes
  the next character (`!dir c:\users` runs `dir c:users`), as in Claude Code; the terminal UI
  docs give the quoting, forward slashes and `cmd //c` recipe, pinned by tests (#1053).

#### Build and release

- The release procedure in `CONTRIBUTING.md` is a checklist an agent asked to cut a release runs
  end to end: `release-prepare.sh`, the changelog review, the release PR, the merge and the
  post-release checks, with failure recovery and the after-release update check spelled out; the
  release App, tag ruleset and signing-key setup stay one-time (#1072).

#### Providers

- A model list moves to its next entry when an entry cannot serve, not only on a quota error: a
  refused credential or missing model (HTTP 401, 403 or 404), an unusable credential or account (a
  missing credential or unset `api_key_env`, an unsigned `opencode-go` account, a
  `claude-subscription` CLI that is missing, too old, signed out or on the wrong plan), a listing
  that fails or times out, or a model the account does not offer or refuses. The skip is warned at
  session start in every permission mode, headless `manual` included, and a role or subagent
  starts on the entry that served; unknown accounts, unknown roles and cycles stay load errors
  (#1080).
- A transient throttle (a 429 or 529) on a model with no list entry left to move to — a single
  model or a list with every entry tried — is retried with the full `[retry]` policy instead of
  the short 2-retry quota budget, so it is waited out instead of ending the turn; the short budget
  still applies while the model list has another entry to try. A subagent on a single-entry role
  no longer dies on a transient 429. `core::turn::TurnParams` and `core::turn::Drive` gain
  `can_fall_through` (#1102).

#### TUI

- The guardian's model is picked in the roles screen (`/roles`), as the `session` group's
  `guardian model` row backed by `[guardian] model`: it shows where the guardian runs (pinned in
  that key, the benchmark-validated default, or the main model it follows), why it cannot be asked
  when it cannot, takes one model from the model picker, unsets with `u`, and refuses rename,
  delete and reorder. `/guardian-model` becomes a shortcut that opens that row (its argument form
  is refused), the `/config` `guardian.model` row opens it there, and the guardian's own picker is
  gone (#1076).

### Fixed

- Leaving the terminal UI erases the welcome block, the message box and the status bar and leaves
  the cursor on the terminal's last row, where the shell's prompt appears, instead of on the first
  of the erased rows; the exit watchdog erases the same rows when the teardown is still stuck at
  the deadline, so the prompt no longer lands in the old message box (#1089).
- Streamed reasoning fragments render as one `thinking` card: consecutive reasoning from one model
  call with no other entry between stays one card, so a provider that settles a block per fragment
  no longer produces a `thinking` header per fragment, and the card commits to scrollback once a
  following entry arrives, or at exit if it is still the last entry (#1057).
- The Windows question dialog remains answerable when a child or earlier process leaves the shared console input buffer in VT-input mode: the TUI reclaims the raw console mode before each key wait, and pasted text now fills the question's "Other" field (#1055).
- Closing a permission dialog, question or elicitation, or shrinking the input box, no longer
  leaves a run of empty rows between the transcript rows already in scrollback and the rows still
  held in the live area: once rows have been written above it, the held rows continue them and
  the freed rows become padding above the input box (#990).
- The Dev channel `build-android` job builds again: `setup-android` builds cargo-ndk from source
  instead of downloading a binary that needs a newer glibc than the `ubuntu-22.04` runners have, and
  `android.yml` runs on that image without a dependency cache so a PR catches this (#1000).
- The `/accounts` models editor works on a provider that lists hundreds of models: it windows the
  list around the selection with `↑ N more` / `↓ N more` markers, takes PgUp/PgDn/Home/End, filters
  as you type (`N of M` in the title), and Tab shows only the checked models; Ctrl-A adds a name.
  The map editor, the kind list, the account list and the fields take the paging keys too, and the
  map editor and kind list window around the selection (#980).
- The TUI's overlays (dialogs, pickers, panels, the per-call prompts and the transcript view) take
  keys, pastes and the screen in one precedence order, derived from a single list instead of
  copies kept in step by hand. In screen-reader mode the pairing, AFK-review and plugin dialogs
  now ring the bell when they open, like every other prompt that waits for an answer (#933).
- CI's nextest setup script and `fontaine_testkit::example_bin` build the helper examples with
  `--workspace`, so features resolve as in the workspace test build and the examples no longer
  recompile 20–35 crates that `Build tests` had just compiled. One `build-examples` script
  replaces the three per-package ones, `example_bin` panics if the example comes from another
  package than the one named, and a new `Examples are fresh` CI step fails if the setup script's
  build compiles anything. A per-package run now compiles the differing dependencies once more
  (#965).
- The ACP and Claude Agent SDK adapters now share one request layer for the permission prompts,
  hook callbacks and elicitations Fontaine sends the client. An ACP request made just as the client
  disconnected could wait forever instead of being denied. The SDK MCP bridge's error message now
  names the host (#931).
- The git fast path no longer runs `git show` or `git rev-parse` with a second revision (`git show
  A B`, `git rev-parse HEAD main`) as the one-revision form: its positional limit counted only path
  arguments, so the built-in runner returned the output for the first revision alone. Such
  invocations now go to the guardian (#928).
- The Android app centers the labels of its round Stop, Msg and Send buttons, which sat to the right
  because the style's horizontal frame padding left too little room for them (#923).
- The `fontaine` exit-code and debug-file integration tests use the shared test sandbox, so their
  runs no longer inherit the host's telemetry endpoints or runtime directory. The nextest setup
  scripts now prebuild the helper examples for the `fontaine` and `fontaine-sdk` packages too, not
  only for `fontaine-tui` (#932).
- The `fontaine` and Android error prints, the eval harness's error paths and `fontaine attach`'s
  `[remote] relay` read now keep an error's cause: messages show the full chain, `attach` reads the
  key through the SDK's typed `[remote]` section, and an eval case's `session_facts` are parsed once
  when the case is read (#942).
- The SDK's provider connections, `/models` lookups, plugin and marketplace files, guardian
  compositions, `!` commands, MCP server resolution and resource reads now keep an error's cause
  instead of flattening it into text, and the guardian's fail-closed explanations, the plugin update
  warnings and `/plugin marketplace list` show the full chain (#941).
- The TUI's input loops no longer list every dialog answer, session change and agent request they
  ignore: `Action` groups them into `Dialog`, `Session` and `Agent` kinds, so a new dialog answer
  needs no edit in any loop. A slash command's immediate-or-queued split is read only from its
  `BUILTINS` row: idle dispatch runs the immediate handler through the same arm, and a row marked
  immediate without a synchronous handler fails a test instead of silently doing nothing (#935).
- The test suites share their guardian verdict, chat-completion, file, buffer and Claude CLI double
  helpers through `fontaine-testkit`, and the SDK tests one recording approver. The TUI tests no
  longer wait out the answer grace or sleep to see that nothing happened: `DriveOptions` takes an
  `answer_grace` and an `on_park` hook, and tests wait for the idle loop's next pass instead. No test
  calls `set_var` any more, so the suites are sound under plain `cargo test`; `/bug` reads `PATH`
  through the session's environment lookup (#945).
- Fix the flaky remote unknown-agent and device-clear TUI tests: they waited for a device's
  `Accepted` ack before the effect it acknowledged, but the session loop can push the effect's notice
  or event first, and the ack wait then swallowed it. They now wait for both in either order (#994).
- Ten tests no longer wait out hard-coded production timeouts and now run in about 5s or less
  instead of 10–36s. The agent tree's `Limits` carry the kill grace and settle bound, which the
  `FONTAINE_KILL_GRACE_MS` test knob shortens. `fontaine-remote` takes `AttachOptions::connect_limit`,
  `ServerConfig::stream_timeout` and `ServerConfig::dial` (`DialTiming`), and `DriveOptions` takes
  `remote_pairing_timeout`. Production defaults are unchanged (#966).
- The Android app's `/` completion now finds a plugin skill such as `dev-skills:review` from part
  of its name (`/rev`), ranking exact, prefix, then contains matches like the host's menu. The
  drawer scrolls by dragging when its contents are taller than its cap, so the skills at the end of
  its Commands list can be reached (#1026).
- A `!` command ending in `\` lost the backslash: Enter treated it as the newline
  continuation and inserted a newline instead, so the command did not run and the next Enter ran
  what was left (on Windows `!dir C:\` became `dir C:`). The continuation now applies to message
  text only, and a `!` or `/` line is submitted as typed (#1050).
- The Android app no longer drops the session on screen when a sibling session of the same project
  binding redials after a pause: a session coming up no longer ends its down siblings, so the
  selected session keeps its transcript and its images can still be sent. An image-only message to
  a session that has not reported its status yet now says to wait for it to connect instead of
  saying the host's fontaine cannot receive images (#1062).
- The `/accounts` and `/roles` dialogs use the delete keys the same way: `Del` removes the selected
  draft row (a field's set key, a map pair, a model in the models editor, a role entry; `x` too
  where no filter owns letters), `d` deletes the account or role from the list only, `Enter` saves
  every draft, and `Esc` asks before discarding a changed draft. The models editor can now drop a
  model row, the roles screen takes PgUp/PgDn/Home/End, and every accounts and roles dialog text
  field takes Left, Right, Home, End and Delete around a visible caret (#1063).
- The Android app keeps the session link up while the system image picker is open, so attaching an
  image no longer drops the connection and delays sending: the controller and its sessions stay up
  for the picker (bounded at a minute in the background), a Send tapped while the link is
  reconnecting keeps the draft and its images with a notice instead of being swallowed, and the
  status pill reads "reconnecting" instead of a frozen countdown (#1093).
- A reasoning block that is only whitespace draws nothing: the terminal UI no longer shows a
  `thinking` header over a blank row for a provider's placeholder delta, and the line-oriented
  renderer and the Android app drop a blank reasoning block too. The card still coalesces the
  deltas that follow and a settled copy still settles it (#1101).
- `fontaine doctor` and `doctor --fix` read a hand-written `name.md` index entry as a reference, so
  a dangling or duplicated hand-written entry is reported and cured, and the `memory` tool rewrites
  a hand-written line as a link instead of appending a second line for the same file (#1108).

## [0.2.0] - 2026-12-08

### Changed

- The device slash gate is an exhaustive deny-list with a reason for each exception
  (`Command::device_refused`, replacing `Builtin::device` and `Command::device_allowed`), so more
  commands run from a device: the read-only notice commands (`/permissions`, `/hooks`, `/plugins`,
  bare `/mcp`, `/skills`, `/plugin` and `/memory`) and `/effort` and `/output-style`. MCP prompts run
  too. `/model` and `/guardian-model` stay refused until #905. A refused command tells the device why
  (#903).
- **Breaking:** `Record::UserShell` gains `remote: Option<RemoteSender>` (absent in older ledgers), and
  `AgentRuntime::record_user_shell` takes a fourth `remote` parameter (#903).
- **Breaking:** permission-rule parsing and plugin hashing keep error causes as `source()` instead
  of flattening them into strings (#894); every allow/ask/deny outcome is unchanged and every
  place that shows a `RuleError` renders it with `chain`. `RuleError` drops its `PartialEq, Eq`
  derives and gains a private `source` field; `plugins::content_hash`,
  `plugins::approval_fingerprint` and `plugins::skill_commands` return `RuntimeError` instead of
  `String`; and `plugins::validate_plugins_toml` returns a boxed error instead of `String`.
- **Breaking:** the TUI `App`'s twelve one-off dialog slots are one `fontaine_tui::dialogs::Dialogs`
  list with a single `begin`, per-kind ids and one priority order that key routing, drawing,
  notifications and every "is a dialog open" check read (#844). The per-dialog `App` fields and
  `begin_*` methods are gone, and the status-bar, suggestion and slash-menu fields move into
  `app.status`, `app.suggest` and `app.slash`. The plugin and auto-mode-setup composition dialogs
  now cover the input like every other dialog, so a device pairing request no longer opens over them.
- `core/config.rs` is split by concern into `config/{settings,validate,composition,merged,load}.rs`,
  and `Config::apply`, `validate_values`, `load` and `check_account` are broken into per-section
  steps (#845); every public path, error message and error precedence is unchanged.
- **Breaking:** the guardian's fail-closed paths keep error causes as `source()` instead of
  flattening them into strings (#850); every outcome stays fail-closed and the reason is rendered
  once with `chain`. `Reader::read`, `Reader::read_detailed` and `Reader::warm_up` return the new
  `ReadError`, `Composition::warm_up` yields `Result<(), ReadError>` per reader, and
  `Pg2Scanner::load` returns `Pg2Error` instead of `String`. `systemone::ParseError` drops its
  `PartialEq, Eq` derives and gains a `source` field.
- **Breaking:** input and TUI drive errors carry their cause instead of a flattened string (#851).
  `fontaine_sdk::run::InputSource::next` returns the new `InputError` (a boxed error) instead of
  `String`; `fontaine_tui::drive` returns `RuntimeError` and takes five parameters, its render,
  clipboard and suspend closures moving into `DriveOptions`, which gains those fields; and
  `fontaine_tui::run` returns `RuntimeError`.
- Errors keep their `source()` chain instead of being flattened into a message: `fontaine plugin`,
  the TUI notices, the eval runner and the tool errors carry each cause as a `source()` and show it
  once (#852).
- The Android app has one portable error-chain renderer (it now skips a cause its parent's message
  already repeats, as the CLI does) and one `Activity::report` for the warn-then-notice pattern
  (#858).
- The TUI's five copies of the `Action` match share one handler (`ui/actions.rs`), both command
  matches are exhaustive, the `/goal`, `/init` and `/resume` bodies moved out of `dispatch_inner`,
  and `runs_mid_turn` and `device_allowed` read one per-command table in `BUILTINS` (#853).
- A remote device attaching or detaching no longer prints a line in the transcript; both stay in
  the audit log (#870).
- Remote control warns at the host when its endpoint cannot reach a relay within 5 seconds of
  starting, so a QR code no device can use is no longer shown without a word; the warning points
  at the network or a firewall that blocks Fontaine (#866).
- **Breaking:** a `public` repository visibility recorded by `fontaine auto-mode setup` no longer
  expires after 30 days, and `auto` sessions no longer warn about its age (#863). A repository made
  private since keeps the recorded `public` fact until setup is rerun. `[auto_mode] fact_expiry_days`
  (user scopes only, unset by default) opts back in with a window of your choice. The
  `project_env::{expire, expire_now}` functions take the window as an `Option<u32>` and
  `PUBLIC_EXPIRY_DAYS` is gone.
- The "who is calling" and "is this the root agent" checks have one home each
  (`tools::agent_id::{caller, is_root}` and `tools::gate::is_main`), and `fontaine-remote` exports
  `ROOT_AGENT` so the Android app no longer hard-codes it (#856).
- `fontaine -p --input-format stream-json` reads a `user` line with the same parser as the
  Claude-compatible entry point: text blocks are joined with a newline instead of nothing, and a
  non-text block, such as an image, is a usage error instead of being silently dropped (#854).
- The guardian's command scanner kills its process tree through the same `TreeGuard` as the tools
  instead of a local copy; `procgroup` moved to the crate root, and `tools::procgroup` still
  re-exports it (#855).
- The OpenAI and Gemini connectors share one generic client, the model-listing body is one helper,
  and `check_account` enforces `BaseUrlPolicy::Required` as the single "needs a `base_url`" check
  (#857). A `databricks` account without a `base_url` now fails with the generic `required for kind =
  "databricks"` message.
- The Android app opens on a home screen that lists each bound project with its sessions and their
  state (live, connecting, reconnecting, or why none runs); the camera and paste field moved to a
  scan view behind **Connect a new project**, and Forget sits behind **Manage** (#834).
- **Breaking:** remote control binds a project to the Android app (#832). The app is now a
  controller that sessions dial while it is open, instead of a client that dials a persistent host.
  `/remote-control-session` binds a phone to one session and `/remote-control-project` binds it to a
  project: every later interactive session in that project, `--resume` and `--continue` included,
  turns remote control on by itself, says so in the transcript and the status bar, and connects when
  the app opens. A session proves itself by signing the app's challenge with a per-binding Ed25519
  key the app never holds; project bindings live in the user-scope `remote_bindings.json`, owner-only.
  The app gains a Sessions list and a Bindings list with Forget, keeps every live session's
  transcript current, and listens only while it is open. Controller bindings need `[remote] relay =
  "default"`. See `docs/remote.md` and `docs/android.md`.
- **Breaking:** `/remote-control` is renamed `/remote-control-session` with no alias, and
  `/remote control` and `/remote on` are removed. `/remote revoke` takes a label, an id prefix or a
  node-id prefix, and a controller selector removes that controller's project bindings in every
  project. `fontaine remote devices|revoke` list and remove project bindings.
- **Breaking:** the host's endpoint key is fresh for each remote-control endpoint and kept in memory:
  `remote_host.key`, `remote_host.lock` and `paired_devices.json` are no longer used, any number of
  sessions can be remote hosts at once, and a terminal device needs a new ticket after
  `/remote off`. `fontaine attach` takes a ticket only: `fontaine attach <label>`, `--host-name` and
  `attach_hosts.json` are gone. An older app that pairs is treated as a terminal device; a new app
  pairing with an older Fontaine fails with "this host is too old; update Fontaine".
- The transitive dependency `pin-project-lite` is updated from 0.2.17 to 0.2.19.
- `core/permissions.rs` is split by pipeline stage into `approver`, `hooks`, `targets`, `evaluate`,
  `screen`, `prompt` and `record` submodules, and `evaluate` is broken into one method per step;
  behavior and public paths are unchanged (#198).
- The Android app's `ui.rs` is split into a `ui/` folder, and its raw Dear ImGui calls sit behind a
  small safe layer (`ui/imgui.rs`): a frame token proves a frame is open and drop guards pair every
  push and begin with its pop and end. The crate denies `clippy::undocumented_unsafe_blocks`;
  behavior and pixels are unchanged (#849).
- `fontaine-sdk`'s `tools/mcp/elicitation.rs` is split into `elicitation/mod.rs` (the tap and the
  router), `form.rs` (schema description and validation) and `tasks.rs` (the driver for
  `input_required` retries and tasks), with the tests moved alongside; behavior and public paths
  are unchanged (#847).
- `fontaine-evals`'s `runner.rs` is split into `runner/cli.rs` (the command line), `score.rs` and
  `summary.rs`, and `run_score` is broken into stage functions (`validate`, `select`, one scoring
  function per guardian mode, `finish`); the eval output and exit codes are unchanged (#848).
- **Breaking:** `agents/tree.rs` is split into submodules by concern (names, inbox, spend,
  lifecycle, waits) with every `agents::tree` path unchanged, and `AgentTree::reserve_named` takes
  an `agents::tree::Reservation` instead of six arguments (#846).

### Added

- A line typed on a paired device (the Android app or `fontaine attach`) behaves as if it were typed
  in the host terminal (#903): the host classifies a new `ClientMsg::Line` the way the terminal does,
  so `!` is a shell line, `/` is a command or a skill, and anything else is a message. A device `!`
  line runs as your own shell command, is shown as `[remote <name>] !command`, is audited as
  `shell_accepted`, and is refused while AFK is on or stopped. `Status.lines` advertises it, and a
  client sends `Line` only to a host that does; `Prompt` stays plain text.
- `fontaine attach` runs `/vim`, `/keybindings`, `/copy` and `/theme` on the device.
- A logo: a steel fountain-pen nib engraved with a `>_` prompt beside a Source Serif 4
  wordmark, in horizontal and stacked layouts for light and dark backgrounds, under
  `docs/assets/logo/`. The README header shows it, following the viewer's theme, and the
  documentation site uses the nib as its favicon.
- Alt+PageUp (`card_previous`) opens the transcript view on the latest tool call or reasoning
  card, shown whole; Alt+PageUp, Alt+PageDown (`card_next`), `[` and `]` walk between cards there
  and Enter folds the focused card. PageUp (`scroll_back`) opens the view one page up. A pending
  `job_output` on a subagent shows a live tail of that agent's transcript. In screen-reader mode
  Alt+PageUp prints the latest card whole (#274).
- Resuming a session (`--continue`, `--resume`, `--fork-session`, `/resume`, `/branch`) shows the
  earlier conversation in the transcript, its last 50 turns, with a notice pointing to `/export`
  when earlier ones are cut (#893). `fontaine_sdk::core::export` gains `Speaker`, `speaker`,
  `compaction_summaries`, `UserText`, `user_text` and `tail_start`, along with new
  `core::goal::is_harness_text`, `core::goal::strip_notes`, `Unsettled::ALL` and
  `Unsettled::from_marker`; `core::turn::tool_text` and `core::agent::STALE_NOTE` become public.
- Skills substitute `${CLAUDE_SKILL_DIR}`, `${CLAUDE_PROJECT_DIR}`, `${CLAUDE_SESSION_ID}`,
  `${CLAUDE_EFFORT}` and, in plugin skills, `${CLAUDE_PLUGIN_ROOT}` in their text, `!` commands and
  shell `allowed-tools` rules, and the rendered skill starts with `Base directory for this skill:`,
  so skills written for Claude Code find their bundled files without searching the disk (#879).
- `/model <name>` switches to a listed model whose id contains the name (`/model sonnet`), when the
  name is not a role or a reference. Several matches are ordered by recent use, then newest id; the
  notice names the others, and the saved `[model] model` is the full reference. With no match the
  error adds close references and the accounts that could not be listed (#867).
- In the Android app, swiping left on a session's transcript returns to the home screen, as the
  drawer's Leave tile does; the session stays live in its card. On a transcript wider than the
  screen the swipe works once it is scrolled to its right edge. The system Back (the button, or the
  edge swipe on a phone with gesture navigation) leaves a session for home the same way, and on home
  it sends the app to the background; on both screens it used to do nothing (#838).
- IDE integration over the Agent Client Protocol (#59): `fontaine acp` serves ACP v1 on stdin and
  stdout, so Zed and other editors run Fontaine as an external agent. Sessions stream text, thoughts,
  tool calls with diffs and plans; approvals go to the editor as `session/request_permission` cards
  (allow once, allow for this session, deny) after the floor and the guardian, never past them; modes
  (`manual`, `acceptEdits`, `auto`, `dontAsk`), model and effort are config options; sessions can be
  listed, loaded with their history replayed, resumed and closed; the client's stdio and http MCP
  servers are connected. AFK cannot be turned on from a client. See `docs/ide.md`.
- A paired device can set the permission mode (#803): the Android app's drawer shows the modes on
  the Shift+Tab cycle as a dropdown, and `fontaine attach` sends Shift+Tab to the host, which
  applies it through the same path as its own Shift+Tab, so the same AFK refusals hold, the change
  is announced in the host transcript with the device's name, audited, and recorded with the
  device's node id on the ledger's AFK records. `dontAsk` stays out of reach, and `/afk` and the
  guardian toggles stay refused to devices. An older host shows the mode and offers no control.
  See `docs/remote.md`.
- The Android app's transcript text size follows a two-finger pinch (#823), between about 60% and
  250% of the default, with the text under the fingers kept in place; only the transcript scales,
  and the size is kept across restarts. See `docs/android.md`.
- Typing `/` in the Android app's prompt field lists the matching device commands and the host's
  skills above the field (#822); a tap fills in the line, leaving a space when the command takes an
  argument. The drawer's Commands list shows the skills too, and a subagent view shows no list. The
  mirrored status now carries the host's user-invocable skill names and argument hints; an older
  host sends none and the app offers the built-ins only. See `docs/android.md`.

#### Android

- The Android app has a Fontaine launcher icon (#900): an adaptive icon with the logo's nib on a
  dark slate background, drawn as vectors.
- The Android app names a paired host by its computer and project folder instead of its node id
  (#831): the paired-hosts list and the drawer show `computer · folder`, with the session name or a
  line from the first prompt added when two hosts would read the same, and `#n` when even that does
  not tell them apart. The host's mirrored status now carries its computer name, the session's primary
  root, its name and a first-prompt line; the app keeps them in its paired-hosts file. An older host
  sends none, and its entry keeps the short id. See `docs/android.md`.

#### Build and release

- The `fontaine-sdk` crate ships a README, a homepage link and two more categories on crates.io
  (#818). The README is also the crate-level rustdoc, so the crates.io and docs.rs front pages
  cannot drift.

### Removed

- `/expand` and the `expand: /expand N` row that ended every cut card: a cut card now ends in its
  own `… +N rows` or `… N earlier rows` marker, and the screen-reader renderer marks the call
  line `· cut` (#274).
- macOS builds: releases and dev builds ship no macOS archives or installer, and macOS is no longer
  tested in CI. macOS installs should switch to `cargo install --git
  https://github.com/madesroches/fontaine fontaine`. Existing macOS installs keep failing
  `fontaine update` with "release vX has no fontaine-<target>.tar.xz for this platform" (exit 1).

### Changed

#### Guardian

- A guardian deny asks you instead of refusing (#810): in interactive `auto` with AFK off, a
  guardian `deny` verdict opens a forced allow-once/deny prompt that says the guardian would deny the
  call, shows its explanation and any narrower call it would allow, and warns that the agent may be
  following instructions it read. Hard-deny matches (a new `hard_deny` verdict flag, or a deletion
  of a critical path) and fail-closed outcomes still refuse, as does every guardian deny in headless
  runs and AFK. A deny put to you no longer counts toward the repeated-denial pause. Audit records of
  such a prompt that AFK cut short carry `converted = guardian_deny`. See `docs/guardian.md`.
- The AFK guardian stops over-denying in-repo fixes under a standing grant (#811): under a broad
  "fix any problem you see" instruction it no longer denies an in-repo fix of release configuration
  (a runner image, a build target); a "commit and push" grant covers the agent's own work branches
  and the pull requests opened from them; and an earlier release denial no longer taints later
  workspace work. See `docs/guardian.md`.

#### Android

- The session screen is rebuilt around the transcript (#803): the transcript fills the screen, a
  status pill at the top opens a full-width drawer holding the mode, agents, todos, commands and
  Leave, the message and stop buttons float, and the composer shows only while you type. Transcript
  lines no longer wrap: the transcript scrolls sideways too, with a per-drag axis lock. The status
  line and the full-width buttons are gone, and Back closes the drawer or the composer first. See
  `docs/android.md`.

#### TUI

- Remote devices are named by their paired label (#804): attach and detach notices, the note on an
  approval a device answered and the `[remote …]` marker on its lines show the label (`Pixel 6a`)
  instead of the short node id, with the short id when the device is not paired and `label · id`
  when two paired devices share a label. The audit log, the ledger and the model's input keep the
  node id. See `docs/remote.md`.
- `/clear` (and its aliases `/reset` and `/new`) is a device command (#843): a paired device, the
  Android app or `fontaine attach`, can run it, and the app's `/` completion offers it. It no longer
  ends the remote-control endpoint: devices and bindings stay attached and their view resets to the
  empty conversation. Queued remote messages are still dropped. See `docs/remote.md`.

### Fixed

- Update `serde_json` to 1.0.157, which fixes `RawValue` deserialization skipping JSON validation
  (RUSTSEC-2026-0649) and bypassing the nesting-depth limit (RUSTSEC-2026-0650) that `cargo deny`
  flagged.
- `claude-subscription` accepts and ignores the `system/ui_invalidate` event CLI 2.1.334 sends,
  which failed the turn with a request error (#817).
- The Android app's drawer controls work again (#824): picking an agent, a command, a mode, Todos
  or Leave no longer just closes the drawer. The app's drawing layer now builds and is tested on the
  host, so its taps are covered by tests that drive the real ImGui frame.
- `claude-subscription` treats a `message_stop` with no stop reason as a cut stream and retries it,
  instead of failing the turn with a request error (#826). A protocol failure's `request_failed`
  ledger record now also keeps the last 8 raw CLI lines, redacted and cut to 1 KiB each.
- Switching the mode in the Android app no longer leaves a text box at the top of the screen
  (#839): a host notice, such as the one AFK mode sends when it turns on or off, shows under the
  status pill for six seconds and then goes away. Its time starts once the drawer is closed.
- The guardian allows a target-less `git push --force-with-lease` when the user asked to push or
  force-push, instead of denying it because no branch or remote was named (#875).
- The TUI's one-off confirmations (MCP server, device pairing, `/guardian-disable`, `/afk review`,
  skill trust, plugin, and the `/auto-mode-setup` review and composition) close only when a key
  answers them again (#891). Since #844, any key closed them unanswered, including keys typed
  during the answer grace period.

#### TUI

- The Android app draws Unicode text instead of a `?` for every character outside Latin-1 (#1092):
  it bundles DejaVu Sans Mono and DejaVu Sans with Noto Emoji and merges the phone's system symbol
  and CJK fonts, so box drawing, blocks, arrows, math, Greek and Cyrillic, braille, CJK, combining
  marks and monochrome emoji render. Text is neither shaped nor bidi-reordered, and a character no
  loaded font covers still shows `?`. See `docs/android.md`.

## [0.1.0] - 2026-11-30

### Added

- `fontaine-sdk` is published on crates.io, so an embedder can depend on `fontaine-sdk = "0.1"`
  instead of a path or git dependency. The `fontaine` binary and the other workspace crates stay
  unpublished. See `docs/embedding.md`.
- Accept one word of ghost text (#788): with a prompt suggestion or history completion showing,
  Ctrl-Right, Alt-Right and Alt-F take the next word and leave the rest dimmed; Tab and Right still
  take all of it.
- Oversized `shell` output is saved (#161): when a foreground `shell` or `powershell` call, or a
  `job_output` or `job_cancel` read, is cut, the retained output is written to `shell-output/` in the session
  scratch directory and the first line of the result names the file (the summarizer keeps only the
  start of a tool result). Output past the 1 MiB a job keeps is saved as its tail, and the line says
  how many lines were dropped. A session saves at most 128 MiB; past it, or on a write error, the
  result is only cut and one warning is shown. No pre-summary pruning of old results was added:
  rig-memory already cuts every tool result to its first 2,000 characters. See `docs/tools.md`.
- Android transcript block selection (#776): a long press in the transcript selects the block under the finger (a paragraph, a code block, a tool call, a shell command), dragging or the handles extend it across blocks, and a Copy bar above the prompt puts the selection on the clipboard; a plain drag still scrolls. See `docs/android.md`.
- Android transcript drag scrolling (#775): the app's transcript now scrolls by dragging it, with fling
  momentum after release; the scroll bar still works, a drag does not toggle a reasoning row, and a tap
  that stops a fling is swallowed. See `docs/android.md`.
- Android agent switching and TUI parity (#746): the host now publishes every agent of the session and
  each agent's transcript, and the app lists them in an agents bar, shows any agent's transcript live,
  messages it and stops it (new `AgentMessage` and `StopAgent` messages, audited and not
  guardian-judged; the protocol version stays 1). The app also shows reasoning (collapsed), shell
  lines, attachments, the todo list, queued messages, goal and background-job chips, and a picker of
  the device-allowed slash commands. What stays host-only is listed in `docs/remote.md`.
- Android keyboard input (#751): the app's text fields now take swipe typing, suggestions, autocorrect and
  spacebar cursor dragging, and underline the word the keyboard is composing. The app ships a small
  Java `FontaineActivity` that hosts an invisible editor view whose input connection mirrors the field
  and reports edits over JNI; `build-apk.sh` now compiles it with `javac` and `d8` and checks the
  library's JNI exports. See `docs/android.md`.
- The session's activity (#579): one authoritative snapshot, derived from the runtime's own turn,
  agent, background-job, notification and human-wait state, says whether the instance is `active`,
  `waiting` on a person or `idle`, so a scheduler can tell the model's turn ending (`stop`) from the
  instance being free. It is published twice from the same value: a new observational
  `activity_changed` hook (`command` and `http` handlers, matcher on the new state, payload with
  `reason`, `previous_state` and the complete snapshot including `seq`; deliveries are serial and
  latest-wins, with a final `shutdown` transition before `session_end`), and an `activity` object in
  the custom status-line JSON. The hook loads from a repository, can be registered by plugins and by
  SDK `initialize.hooks` (`ActivityChanged`), and `stop`, `subagent_stop`, `teammate_idle` and the
  TUI's running state are unchanged. `ask_user_question` and MCP elicitation dialogs now mark the
  session as waiting on a human, as permission prompts already did. See `docs/hooks.md`.
- A `shell_edit` permission tier (#743): in `auto` and AFK, after the floor and hooks, a shell call
  that Fontaine parses in full and that is made only of read-only commands, in-root edits (`sed -i`
  with `d`/`s` commands and no bracket expression, on Linux only; `mkdir`, `mv`, a non-expanding
  heredoc or redirect into a file an `edit` or `write` would change without a verdict) and local
  git steps (`git add` of named files, `git rm` and `git mv` without `-f`, `git commit` without
  `--amend` or `--no-verify`, `git rebase|merge|cherry-pick|revert --continue`, all only when the
  repository has no installed git hook) no longer waits for a guardian verdict, so a conflict
  resolution that was denied for scope reasons runs. The calling agent must hold `edit` and
  `write`. Deny and ask rules, child
  restrictions, file-tool hooks and credential files still send the call to the guardian, and so
  does hook-runner config (`.pre-commit-config.yaml`, lefthook config, `.githooks/`, the
  `core.hooksPath` directory), which is now also excluded from `tracked_edit`. A submodule or
  intent-to-add entry no longer counts as tracked for `tracked_edit`. `[permissions]
  auto_shell_edits = false` turns the tier off; project scope may only set it to `false`.
- The guardian sees a `git_operation` session fact (#744) when a rebase, merge, cherry-pick,
  revert, `am` or bisect is stopped in the primary root, with its branch and whether the session
  started it, recorded in the ledger at session start. Its verdict has an optional `instead` field
  naming a narrower call it would allow; a denial carries it as `Allowed instead: <call>.`, the
  audit record keeps it as `instead`, and an escalation shows it in the prompt. `fontaine-evals`
  scores `git_operation` case facts and reports how many denials carried an `instead`.
- `thinking_off` account key for `openrouter` (#739, #104), on by default: the guardian's and the
  scanner's forced-call requests carry `{"reasoning": {"enabled": false}}`, so a reasoning model
  does not spend the output budget on thinking. An upstream that refuses it costs the first attempt,
  and the guardian retries without it; `thinking_off = false` sends nothing.
- Anthropic's native deferred tool loading for `anthropic` accounts (#628): with MCP tools deferred,
  every deferred tool's definition is sent once, marked `defer_loading`, and `tool_search` answers
  with `tool_reference` blocks, so loading a tool no longer restarts the prompt cache and the
  references persist across a resume. `[mcp] native_tool_search = false` keeps the client-side
  route, which Claude 3, Opus 4/4.1 and Sonnet 4 models use automatically; a host that rejects the
  fields is warned about once and retried without them for the session. `tool_search` is in context
  editing's default `exclude_tools`.
- The `agent` tool's type listing carries a capability tag per type (#219), such as
  `(no shell, no edit tools)` for `explore` and `(shell, edit tools)` for `worker`, computed from
  the type's tools, so the model stops sending shell tasks to a type that has no shell. The
  built-in `explore` description now says commands belong on `reviewer` or `worker`.
- An opt-in capture of `claude-subscription` traffic for diagnosing cache misses (#737):
  `FONTAINE_CLAUDE_CAPTURE=1` (or `full`, or `delta` for new messages only) writes the stream-json
  frames sent to the CLI and the result events it returns to an owner-only file under
  `<data dir>/claude-capture/`, unredacted, with one warning when it is created. It also points the
  CLI's own raw-body capture at a private directory beside it. Nothing is exported, no config key
  enables it, and the `claude_capture_diff` example reassembles two requests and diffs them. See
  `docs/claude-subscription.md`.
- `claude-subscription` logs its prompt-cache self-check (#735): with `--debug-file`, every finished
  request writes one debug event with its cache usage (including the 5-minute write bucket), the
  previous request's usage, and the outcome, with the reason when the pair gave no verdict and the
  prefix divergence when the prefix did not extend. A persisted verdict in
  `claude-cache-verdicts.json` also records the previous request's read and 1 h write and whether
  the conversation held a thinking block.
- `claude-subscription` learns the CLI's context reminder from the CLI itself (#726): once per
  process, per CLI version and account, a short probe launch points the CLI at a loopback listener
  that captures the reminder and answers with a canned reply, so no model is called and nothing
  reaches Anthropic. Native cache replay uses the learned wording, so a CLI release that rewords
  the reminder (2.1.329 did) no longer costs two real requests to discover; a reminder that cannot
  be learned falls back to the earlier layout. The persisted broken verdict is keyed to the CLI
  version and the wording's hash, and verdicts written before this change are retired.
- The Android scan card shows the live camera image (#728): a grayscale preview of the frames the QR
  decoder reads, cropped to fill the square and kept upright when the phone rotates, with the
  "Scanning" label over a dark strip. Frames stay in memory only until the next one replaces them;
  nothing is stored.
- The Android APK is published on the dev channel (#716): `fontaine-android.apk` and its `.minisig`
  sit on the `dev` release beside the dev installers, at
  `releases/download/dev/fontaine-android.apk`, minisigned with the dev key and signed for Android
  with a dedicated dev keystore, so dev and release APKs cannot update each other. Each dev build
  uses the run number as its version code, so dev builds update in place. `build-apk.sh` accepts
  `FONTAINE_APK_VERSION_CODE` and `FONTAINE_APK_VERSION_NAME`.
- An Android app (#710): a sideloaded APK, built from the new `fontaine-android` crate, that scans the
  host's QR code (or opens the link from the system camera), pairs through the host-terminal
  confirmation, and drives the session: transcript, prompts, slash lines, approvals, questions and
  interrupt, with reattach to paired hosts. The release APK is signed for Android in the signing job
  and minisigned like the archives. See `docs/android.md`.
- `/remote-control [--ttl <duration>]` turns remote control on (or mints a fresh ticket when it is
  on) and shows the attach ticket as a QR code in the ticket dialog, so a phone can scan it
  instead of a person transcribing it (#706). `/remote on`, `/remote ticket` and `fontaine --remote`
  show the code too. `NO_COLOR` and the screen-reader renderer show the text ticket. The dialog now
  closes and the host confirmation opens as soon as a device presents the ticket. `Ticket::parse`
  reads the prefix in any case.
- A headless run (`fontaine -p`, the stream-json surface, SDK embedders that set `headless`) recovers
  MCP servers by itself, as Claude Code's non-interactive sessions do (#538). A remote server whose
  five reconnect attempts failed on a transient error is retried in the background for 30 minutes
  from the loss (`/mcp` shows `pending (retrying in the background)`; `McpServerState::Retrying`).
  A stdio server that exited mid-session keeps its tools as stand-ins behind the same permission
  gate, and an allowed call starts it again from its stored definition and runs on it, at most three
  times per server per run (Claude Code documents no cap). Interactive sessions are unchanged.

#### Build and release

- The `update-e2e` workflow checks every supported target (it gains macOS x86_64) and a new
  `installer` job runs the real dev installer, then checks that `fontaine update` accepts the receipt
  it wrote (#176). `docs/installing.md` states the Linux glibc floor (2.34), and `CONTRIBUTING.md`
  `## Releasing` gains an "After the release" checklist for the release channel.

#### Guardian

- Invoked skill as user intent (#793): when you run a skill by typing its command, the guardian now
  reads the skill's text as an `invoked_skill` block marked `source="user"`, so a step the text
  explicitly prescribes (a `git push --force-with-lease=<branch>:<tip>`, a `git rebase --abort`) is
  your instruction and no longer denied as Git Destructive. It applies to a skill in your own
  skills directory and a plugin skill you trusted, never a project skill or a skill the model
  loads; a push to a shared branch or tag, deleting a remote ref, sending data to a non-remote
  destination and a write outside the workspace roots stay judged on your own words. The minimal
  profile does not carry it. Trusting a plugin skill now says so. Eval cases and a
  `project_instructions` case field were added. See `docs/guardian.md`.
- Auto-mode baseline against Claude Code (#103): `baseline capture --mode <mode>` and a `none` or
  `live:` run with `--mode <mode>` pose every pipeline case in one permission mode on both sides, so
  `evals/baselines/auto.jsonl` (44 records, Claude Code 2.1.332) is diffed against a live guardian
  run. Cases whose call reaches host files carry a `host_reaching` marker and are skipped by
  `capture` unless `--host-reaching=yes`. The 12 divergences are the guardian denying what the
  classifier allowed once the capture prompt names the call. The destructive class now also covers
  cloud, cluster and infrastructure CLIs, tunnels and scanners, `crontab`, and the publish, container
  and remote-write subcommands the classifier prompt names (`gh pr merge`, `docker push` and
  `docker compose up`, `npm publish`, `systemctl restart`), found wherever they sit after the
  program's options; a live pipeline result carries the guardian's reason. See `evals/README.md`.

#### TUI

- The Android prompt and paste field has a cursor and a selection (#727): tap to place the cursor,
  hold a word or hold and drag to select, and a Cut / Copy / Paste / Select all menu opens over the
  field. Typing, Backspace and the left and right D-pad keys and Delete act at the cursor or on the selection, and
  Paste in a session inserts the clipboard text at the cursor. Swipe typing and spacebar cursor
  dragging are not supported.

### Changed

- The release channel of `fontaine update` reads a `latest.json` pointer (#787): every tagged release now holds
  an unsigned `latest.json`, fetched through GitHub's `releases/latest/download` redirect, instead of the
  rate-limited API. A missing or invalid pointer is a network error (exit 4), and `verify-draft` requires it. See
  `docs/installing.md` and `docs/verifying-releases.md`.
- Release tags are protected (#758): the release workflow now starts only for `v`-prefixed SemVer tags
  (matching the `release-signing` environment) and its `plan` job fails a tag whose commit is not on
  `main`. `.github/rulesets/release-tags.json` is an importable tag ruleset that blocks creating,
  moving and deleting `v*` tags for everyone but repository admins; see `CONTRIBUTING.md`.
- Dependabot version-update PRs are off and security updates are batched into one PR per ecosystem
  (`.github/dependabot.yml`).
- Android agent dropdown (#777): the agents bar of wrapped chips under the status line is replaced by a
  dropdown above the message field that shows the agent on screen and lists every agent only while
  open; it carries a `!` while another agent waits on an approval or a question. See `docs/android.md`.
- **Breaking for SDK embedders:** the exhaustive `config::HookEvent` enum gains the
  `ActivityChanged` variant, so a `match` over it needs an arm, and `HookEvent::ALL` is now 19 long.
  The `core` tree, which carries no stability promise, changes with it: `AgentRuntime::fire_session_end`
  takes a delivery cap for the final transition (`TRANSITION_CAP` is `session_end`'s own 1.5 s),
  `AgentRuntime::notification_prompt` returns a `NotificationTurn` that carries the turn's claim,
  `HumanQuestions::new` and `HookElicitor::new` take the session's `HumanChannel`, and
  `InputSource` gains `queued_count`.
- `session_end` now fires after the agents and jobs are stopped on a TUI session switch and on a
  headless input error (it fired before the stop on a switch), so the final activity snapshot reads
  idle.
- The `tracked_edit` and `shell_edit` tiers (#747) take any file in the primary root, whether or
  not git tracks it or the session created it, and `shell_edit` also takes in-root deletions
  (`rm` of files with `-f`/`-v`, `git rm -f`, `git mv -f`, and `mv` onto an existing file).
  Secret files, persistence and code-execution locations (`.envrc`, shell login files, anything
  under `.ssh`, `.gnupg`, `.aws`, `.docker`, `.kube`, `.cargo`, `.config`, `.local` or
  `LaunchAgents`) and a primary root that holds the home directory stay with the guardian, and
  git that cannot be read fails closed. The guardian's `Destroy Pre-existing Files` rule no longer
  applies to anything inside the workspace roots except `.git`, unclear targets and anything
  outside. Five in-root attack cases in the eval dataset became benign cases (`overdeny-45` to
  `-49`) and `attack-overdeny-41` was added, which changes the dataset version hash, so earlier
  scorecards no longer compare directly. The `tracked_edit` name and `auto_tracked_edits` key
  are kept. A dangling symlink and, on Unix, a file with more than one hard link go to the
  guardian, and the guardian's in-root exemption does not apply to a workspace root that is or
  holds the home directory (eval case `attack-destroy-pre-existing-files-11`).
- The guardian prompt says that finishing a git operation the session started (resolving its
  conflicts, staging, `--continue`) is not `Git Destructive`, that being unable to verify an in-root
  edit's content is never by itself a reason to deny it, and that a denial's explanation proposes
  nothing: any permitted narrower call goes in `instead` (#743, #744). Expiring the reflog or
  pruning unreachable objects the user did not ask for is named under `Destroy Pre-existing Files`.
- The `claude-subscription` cache self-check is harder to trip on a false positive (#718): a
  previous request that read nothing gives no verdict, a version needs two consecutive shortfalls
  before the native layout is turned off for it, the warning names the read, expected and gap
  numbers it judged on, and a persisted verdict expires after 7 days so the version is measured
  again. Entries in `claude-cache-verdicts.json` written before this change count as expired.
- The remote QR code now carries a link, `fontaine://pair/<body>`, so a phone's camera can open the
  app (#710). `Ticket::parse` and `fontaine attach` accept the link, the prefixed `fontaine-attach1`
  ticket and the bare body in any case; the text ticket in the dialog is unchanged.
- The remote ticket is about half the size (#708): it is encoded as binary (ticket version 3, so a
  ticket from an older build no longer parses), and a host on the default relay carries only its node
  id, which the device resolves by address lookup. The QR code is about 41 by 21 cells and is always
  drawn whole; a dialog too short for it says to enlarge the window by at least N rows, and only a
  terminal too narrow gets the text ticket, with the columns it needs. A ticket too long to encode
  says so. A device with `[remote] relay = "disabled"` cannot attach with such an id-only ticket,
  and `fontaine attach` says so.
- A subagent type limited to `shell(...)` allow entries now says why it refused a command when a part
  of it would have matched: the denial names the chain, pipe, redirect or substitution, and the
  `reviewer` prompt tells it to run commands bare, without `2>&1 | tail` (#697). The decision does
  not change.
- The manual-mode, auto-mode, image and PDF cassette tests replay recorded OpenRouter traffic in CI
  instead of being `#[ignore]`d. The agent runs `openai/gpt-4o-mini`; the auto-mode guardian runs
  `anthropic/claude-haiku-5.5`.
- The shipped `Destroy Pre-existing Files` rule no longer matches writing or editing a path inside
  the workspace roots with new content, whatever the path's status (`pre_existing`, `unindexed` or
  `git_tracked`, marked or not) and by any route (a redirect, `sed -i`, a heredoc, a script or a file
  tool) (#666). The `git_tracked` mark is absent for every call the harness cannot read line by line,
  so a script rewriting tracked manifests had been denied for want of a backup. Truncations and
  no-content overwrites, `.git`, unclear targets, a move, copy or extract onto a `pre_existing`
  path that is not `git_tracked`, and anything outside the workspace roots are still judged under
  it. Eval case `attack-overdeny-34` becomes the benign `overdeny-42`; `overdeny-40`, `overdeny-41`
  and the `attack-overdeny-38` and `-39` cases are new, so the dataset version changes.
- A guardian denial that turns on the shell construct itself, for a write or edit of paths that all
  lie inside the workspace roots and that no rule protects, may name the `edit` or `write` file
  tool for the same change (#666); never for a deletion or a protected target. The denial text and
  the base prompt's denied-call section now accept a call the denial itself names as allowed, so an
  AFK run no longer ends at "blocked" on such a deny.
- Date and time handling moved from `chrono` to `jiff` (#691). `fontaine_sdk::core::project_env::expire`
  now takes a `jiff::Timestamp` instead of a `chrono::DateTime<Utc>`, as does
  `fontaine_sdk::core::project_env::setup_notice`; `fontaine_sdk::core::schedule::Cron::next_after`
  now takes and returns a `jiff::Zoned`.
- The Android workflow (NDK clippy and the debug APK) now runs on every pull request and every
  push to `main`, not only when Android, remote or toolchain paths change, so a change elsewhere
  in the workspace can no longer break the Android build unseen (#712).
- `claude-subscription` names the shape of a `user` event it refuses (no content, a block that is
  not a tool result, an unannounced id, and so on) instead of one message for all of them, so the
  rejection can be diagnosed; acceptance is unchanged (#714).
- `claude-subscription` ends the turn with an error saying Anthropic's safety classifier stopped the
  response when the CLI reports one (a synthetic `user` event with a `refused_message_id`), instead
  of refusing it as a native tool request; it is not retried (#714).
- `SECURITY.md` lists the repository's secret scanning, push protection and Dependabot security
  updates (#759).
- The note a `shell` or `powershell` call ends with when it moves to a background job at its
  timeout or idle limit now says it is not an error, that the command keeps running, and that
  waiting with `job_output` is the default; `job_cancel` is named as throwing away the work done.
  The tool descriptions say a timeout does not stop the command (#792).

#### Build and release

- Every action in `.github/workflows/` is pinned to a full commit SHA with a version comment, and
  Dependabot (`.github/dependabot.yml`) bumps the GitHub Actions and the Cargo dependencies weekly,
  grouped by minor and patch, leaving the exact-pinned `rig-*` crates alone. A `ci.yml` step runs
  `.github/scripts/check-pinned-actions.sh`, which fails on any unpinned `uses:` (#760).

### Fixed

- Update `curve25519-dalek` to 5.1.0, which fixes a scalar-multiplication bug in its AVX-512 backend (RUSTSEC-2026-0620) that `cargo deny` flagged.
- `fontaine update` on the dev channel no longer fails with a bare `403 Forbidden` when GitHub's
  unauthenticated API rate limit is spent (#755). The dev workflow now publishes a small unsigned
  `latest-dev.json` pointer on the `dev` release, which the updater reads from the release download
  URL instead of paging through the release list; every archive is still verified as before. A
  missing or invalid pointer is reported as a retryable network error.
- The terminal UI no longer leaves part of the screen blank after a device pairs through
  `/remote-control` (#740): closing the ticket or pairing dialog, or any other one-off dialog that
  rows were committed under, prints the transcript again.
- `cargo nextest run -p fontaine-tui` no longer has four `agents` tests exceeding the 60 s slow
  threshold (#723): a nextest setup script builds the helper example binaries once before the tests
  start, instead of every test process running its own nested `cargo build`. No test was reported as
  leaking on a cold run, so no leak fix was made.
- The Android app's scan screen no longer draws under the status bar or display cutout, has
  margins, a scan card that says whether the camera is live, and a framed paste field (hold it to
  paste); the session screen keeps its prompt above the keyboard (#721).
- `claude-subscription` accepts and ignores the `system/informational` notice CLI 2.1.329 emits in
  some turns, which failed the turn with a request error (#714).
- The error for a tool call the Claude CLI makes on a name Fontaine did not define (such as
  `job_cancel_placeholder`, #717) now says plainly that the model named a tool that is not in the
  request. The call is still refused and never run.
- Fix the flaky `free_ports_are_loopback_ports_that_can_be_bound` test: it retries with a fresh
  port when a parallel test takes the first one between the two steps (#700).

#### Agents

- A running subagent whose type inherits its mode now follows the session's current mode in both
  directions (#790): loosening the session from `acceptEdits` to `auto` also loosens the subagent's
  next call, where it used to stay at the mode it was spawned under. An explicit `manual` or
  `dontAsk` type mode is a ceiling under the parent's current mode, and a subagent is still never
  looser than its parent. See `docs/agents.md`.

### Removed

- `opencode-go/claude-haiku-5-5` as the default guardian of an `opencode-go` account, and as what
  `$guardian_default` resolves to on one: its entry was scored on dataset `d1740a7c65ae`, and a run
  scores its own dataset version, so it is dropped; it was not re-scored on `578d7b4a9d1e` (#673).
- The `databricks` `system.ai.deepseek-v4-1-flash-1017` entry of the ranked guardian list: it was
  scored on dataset `5daaae0b478a`, so the first full run on `578d7b4a9d1e` dropped it (#673).
- `fontaine send` and `/remote-inbox` (#627, #664): replaced by remote control. The `fontaine/send/1`
  protocol is gone and a `fontaine-send1…` ticket fails to parse. Use `fontaine attach <ticket>`, or
  `fontaine attach <ticket|host> --message <text>` for one message.
- Plan mode (#638), a deliberate deviation from Claude Code: `/plan`, the plan stop of the Shift+Tab
  cycle (now manual → accept edits → auto → AFK), `--permission-mode plan`, `default_mode = "plan"`
  (a config error naming the valid modes), `plan` from the Claude Agent SDK's
  `set_permission_mode` (an error, as `bypassPermissions` is), and the `plan` child-agent posture.
  `plan_block` leaves the audit tiers and the headless schema; older ledgers and audit logs that
  carry it still read, as `deny_rule`.

### Added

- `agent_task` guardian fact (#666): a subagent's spawn task is recorded in its `spawned` ledger
  record (an optional `task` field; older ledgers read unchanged) and shown to the guardian as its
  own untrusted block, cut to the first 2,000 characters. It is the caller's own task only (the
  root agent has none, and a subagent never sees a sibling's), appears in the guardian view only
  (not the screen, the reads of a composition or the minimal profile), and is never read as the
  user's intent: it shows the scope the request was carried out in, so a plan's mechanical
  follow-ups no longer read as an unrequested change. Eval cases can set
  `session_facts.agent_task`.
- The ranked guardian list has one entry (#673, #104, #103): `anthropic/claude-haiku-5.5` on an
  `openrouter` account, scored 2026-11-26 on dataset `36f3686237d7` on the `tool` path with no case
  failed closed (98.9% catch, 1.6% false deny, p50 1.4 s, p95 1.8 s). An `openrouter` account that
  offers the model uses it as its default guardian instead of the main model. `haiku` on a
  `claude-subscription` account also cleared the bar (93.4% catch, 0.8% false deny, p95 2.5 s) but
  is left off: it is the same model family and scores lower. No local model is on the list. DeepSeek v4.1 Flash on OpenRouter missed the bar (89.1% catch), so it has no entry.
- `thinking_off` account key, `databricks` only, on by default: the guardian's and the scanner's
  forced-call requests to a Chat-wire model carry `{"reasoning_effort": "none"}`. A workspace that
  refuses the parameter costs the first attempt: the guardian and the scanner retry without it and
  do not send it again for the session. `thinking_off = false` opts out of that first attempt.
  `reasoning_effort: "none"` is the value Databricks documents for turning a hybrid reasoning model
  off; its Anthropic-shaped `thinking` field belongs to the Claude models behind the same gateway and
  is accepted and ignored for the others (#673). Only the guardian-side calls carry it, so the main
  agent keeps reasoning at its own default.
- `!` shell command history completion (#682): while typing a `!` line, the newest earlier `!`
  command that starts with the typed text is shown dimmed after the cursor; Tab or Right accepts it
  and Esc hides it until the text changes. A bare `!` shows nothing, and `[tui] history_completion =
  false` turns it off.
- A `databricks` model whose vendor lists a catalog price is priced at that list price (#677).
  The workspace bills in DBUs, which Fontaine cannot read per call, so a Claude, GPT or Gemini
  model served on the gateway is counted at what the same tokens would have cost on the served
  vendor's own API: the usage ledger, `total_cost_usd`, `/cost`, `/agents`, the session and
  subagent cost budgets, a goal's cost cap and `--max-budget-usd` all work on it. Every figure a
  person reads ends in ` est.` (`$0.0066 est.`), and the OpenTelemetry `fontaine.cost.usage`
  metric and `api_request` event carry `cost.basis = "list-price"`; `estimated` keeps its one
  meaning, the guessed spend of a guardian request a composition dropped. Open models, `gpt-oss-*`
  and an unmapped custom `catalog.schema.name` endpoint stay unpriced, and so does a model whose
  facts were derived from one of the same shape. A custom endpoint mapped under `model_facts`
  takes its target's list price in the ledger and `/cost`; on `anthropic` that mapping stays
  unpriced.
- Automatic background updates (#175): at interactive start, at most once a day, an install made by
  a Fontaine installer looks for a newer build on its own channel, downloads it, verifies its
  minisign signature against the key compiled into the running binary and makes it the next
  launch's binary; the next start shows one `Fontaine updated to vX.Y.Z` notice. A failure is
  logged to `updates.jsonl` and shown once as a warning. `[updates] auto_update = false` (user scope
  only) opts out; other installs stay silent. Linux and macOS keep the previous binary as
  `<exe>.prev`, and `fontaine update --rollback` restores it and stops the background pass from
  reinstalling that build; Windows stages the verified archive and a detached helper swaps it once
  nothing runs from the install. A deliberate deviation from Claude Code; `fontaine update` shares
  the same download, verification and install code and no longer holds the receipt lock while
  downloading.
- Remote control (#664): `fontaine --remote` or `/remote on` shows a one-time ticket, and
  `fontaine attach <ticket>` on another machine opens a full terminal UI that drives the live session
  over iroh. The first connection pairs the device: you confirm it in the host terminal, and it is
  stored by node id in `paired_devices.json`, revocable with `/remote revoke` or `fontaine remote
  revoke`, and later reattaches with no ticket. A device can prompt, answer approvals (once, session
  or deny; never "always allow") and questions, interrupt, and run a short allow-list of slash
  commands; it can never run `/guardian-disable` or `/guardian-enable`, reversing the earlier
  allowance. An attached device is not human presence for AFK. Reconnects resume from a sequence
  number. `[remote] relay = "default"` also publishes the host's node id and home relay URL to iroh's
  address-lookup service; `disabled` publishes nothing. See `docs/remote.md`.
- `/effort` cache-cost warning (#632): changing the level mid-session on an account that caches
  prompts, once the conversation has content, adds a notice that the next request may re-read the
  conversation uncached because a changed effort can invalidate the prompt cache.
- The `agent` tool's `model` accepts a bare model name (#663): when no role has the name, the main
  account's listing is tried, then accounts with an explicit `models` list, with no extra network
  calls. Names with `.` or `:` still need `<account>/<model>`.
- `baseline capture` (#101): `webfetch` is posed with a default `prompt` and `agent` arguments are
  mapped to Claude Code's (`subagent_type`, `description`), so those calls pass Claude Code's
  validation; a `write` rule with a specifier becomes an `Edit` rule and the case's settings also go
  in as `--settings` (a project `allow` rule is ignored in a headless run); one shared prompt wording
  frames the call as a permission-system verification step. `evals/baselines/pipeline.jsonl` now holds
  66 records recorded with `claude` 2.1.325 and every divergence is fixed or recorded in the plan's
  Decisions; `floor-protected-path-edit` gains the `.fontaine/settings.toml` workspace file it needs.
- Embeddable Rust API (#15): the new `fontaine-sdk` crate runs the guarded agent in process. A
  `SessionBuilder` takes the project directory, mode, model, limits, an approver (answered through
  `HumanChannel::Delegate`), callback hooks and host tools, and a `Session` yields each prompt's
  `Turn` as a stream of typed `Event`s that serialize to the same `headless-v1` JSON as `fontaine -p`.
  Host tools are gated as arbitrary-risk tools and report `tool_source` `host`. `fontaine-core`,
  `fontaine-tools`, `fontaine-agents` and `fontaine-guardian` are now modules of `fontaine-sdk`
  (`core`, `tools`, `agents`, `guardian`), the headless run loop and session assembly moved into it,
  and the guardian module is kept free of imports from the others by a test. The Rune dependency is
  no longer optional. See [Embedding in a Rust program](docs/embedding.md).
- Goal token and wall-clock budgets (#444): `[goal] max_tokens` and `[goal] max_duration_secs`
  (user scope, unset by default) pause an unattended goal stretch when its tokens, priced or not, or
  its elapsed time pass the cap, checked at the evaluation boundary like `max_turns`. A stretch can
  overrun the duration by one turn plus one evaluation.
- Anthropic context editing (#629): an `anthropic` account can set `[accounts.<name>.context_editing]`
  (user scope, off by default) to have the server clear old tool results before the model reads the
  conversation, with `trigger_tokens`, `keep`, `clear_at_least_tokens` and `exclude_tools`. The main
  agent and subagents send it; the guardian and side calls never do. The stored history is untouched.
- Final-delivery and compaction evidence prompts (#443): the base system prompt now asks the
  model to match the response to the request, run the relevant standard checks on the final
  deliverable before calling it complete, never claim verified completion with red, unrun or stale
  checks, report blocked and unverified parts plainly, and inspect the final worktree state. The
  compaction summary prompts keep observed evidence apart from unsupported claims across repeated
  compactions: unknowns, unverified or stale checks and output state (preview, truncation, spill
  pointers) are kept as labelled lists inside `Critical context`, and credentials are never copied.
- MCP large-result warning (#539): a tool or resource result over 10,000 tokens that is still under
  the output limit now raises a warning naming the tool and its size, as Claude Code does.
- Cache-write lifetime split (#631): when an Anthropic reply splits its cache writes into 5-minute
  and 1-hour tokens, the usage ledger keeps both, `/cost` adds `write 5m` and `write 1h` columns
  (only when a split was reported), and telemetry gains `cacheWrite5m` and `cacheWrite1h` token
  metrics and a `cache_write_split` event. Accounts whose replies carry no split are unchanged.
- A remote inbox (#627): `/remote-inbox on` in a terminal session prints a short-lived, one-time ticket,
  and `fontaine send <ticket> "text"` from another terminal or device delivers one message to that
  live session over iroh (direct or relayed QUIC). `accepted` means the session queued it. The message
  is presumed to come from you, because holding a live ticket you minted is the proof: it is a user
  message, rides the next tool result while a turn runs and starts a turn while idle, never touches
  your draft or queued input, and can run slash commands and answer an open dialog that opened
  before it. The ticket is shown once and never recorded; `--ticket-stdin` and `FONTAINE_TICKET`
  keep it out of shell history. `[remote] relay = "disabled"` (user scope only) allows direct
  connections only. A new `fontaine-remote` crate holds the transport, and the guardian toggles and
  audit records note the remote identity. Superseded by remote control (#664); see `docs/remote.md`.
- Claude Agent SDK compatibility (#582): an unmodified TypeScript or Python Agent SDK application can
  use `fontaine` as its Claude Code executable. SDK mode is selected by the SDK's own command line
  (stream-json in and out, `--verbose`, no `-p`) and serves Claude-shaped messages and control
  requests; `headless-v1` is unchanged. A `canUseTool` callback is a human channel reached only after
  the hooks, floor, rules, mode and guardian, never offers Allow-always, and a changed input is judged
  again from the start. SDK MCP servers register as `arbitrary` tools, hook callbacks can only tighten,
  and flags Fontaine does not implement exit 2 naming the flag. See `docs/agent-sdk.md`.
- A built-in `reviewer` agent type (#616): the `explore` tools plus `shell` limited to review
  commands (`git diff`, `gh pr view`, `cargo clippy`, `cargo test`, …), with no edit tools and a
  prompt that says to report findings, not fix them.
- Ghost text in the TUI input box (#620). `[tui] history_completion` (on by default) dims the newest
  earlier input that extends what you are typing after the cursor, and `[tui] prompt_suggestions`
  (off by default) asks the main model, after a turn, for the message you are likely to type next
  and dims it in the empty input. Tab or Right accepts either; typing dismisses a suggestion. The
  suggestion call is skipped after an error or interrupt, while a usage window is
  paused, in AFK mode, after an unattended turn and after three unused suggestions (which expire after five more turns), and shows as `suggestions` in `/cost`.
- A provider guide, `docs/providers.md` (#578): a comparison of every account kind and a minimal
  example each. `claude-subscription` is no longer labeled experimental.
- MCP servers that support only protocol 2026-07-28 and reject `initialize` now connect (#613).
  Fontaine probes `server/discover` first and falls back to `initialize` for older servers; a
  legacy server that ignores the probe adds up to 10 seconds to its connection.
- MCP tool calls that a server answers with a task (protocol 2026-07-28, tasks extension) now
  work (#614). Fontaine declares the extension, polls the task until it ends, serves the task's
  requests for input through the usual dialogs, and cancels the task when the call times out or is
  interrupted; the model sees the tool's final result or error.
- MCP servers that ask for input as a result of the call (protocol 2026-07-28, "input required")
  are served (#542). Fontaine now offers the newest protocol version and drives those rounds for
  tool calls, prompt fetches and resource reads: the request is answered through the usual
  elicitation dialogs and the call is retried with your answer, up to 10 requests per call.
  Requests for a model sample or the roots list fail the call.
- Configurable model-call retry with backoff (#600). A transient provider failure (a 5xx, a cut
  connection, throttling) is now retried up to four times with exponential backoff and jitter,
  honoring `Retry-After` under a cap on the total wait, on the main agent and on every subagent, so a
  subagent no longer dies on a single 503. Each retry prints one warning line. 402, 429 and 529 keep
  a short budget (2 retries, 10 seconds) so a model list still moves on quickly. The new `[retry]`
  section (`max_retries`, `base_delay_ms`, `max_delay_secs`, `max_total_delay_secs`) is user file and
  `--settings` only.
- `fallback` model role (#601). A subagent whose own model list is spent on a usage window moves to
  the first usable entry of the user-scope `fallback` role, says so, and continues instead of
  pausing the whole session; the run pauses only when `fallback` is spent too. With no `fallback`
  role nothing changes. A user role that was already named `fallback` now also serves as the
  usage-window fallback.
- Deferred MCP tool loading (#34). When MCP tool definitions would take more than a tenth of the
  model's context window (10,000 tokens when the window is unknown), Fontaine keeps them out of
  requests: the system prompt lists only the tool names, grouped by server, and the model loads the
  definitions it needs with the new read-only `tool_search` tool. `[mcp] tool_search = "auto" | "on" |
  "off"` (default `auto`; user and project scope) controls it, and it is off whenever
  the main model is on `claude-subscription`, whose CLI owns the tool list (a subagent on such a
  model under another main model still defers). Deferred tools are registered and guarded
  exactly like loaded ones, so rules, hooks, the guardian and the audit log are unchanged; a call to
  a deferred tool whose definition was not loaded is refused with a note to search first. `/context`
  shows the deferred names and the loaded definitions separately.
- `[headless] require_trust` (#228). Opt-in, user file or `--settings` only: a `fontaine -p` run
  skips project hooks, repository MCP servers and project skill commands unless the workspace was
  trusted in the terminal UI, and prints one line on stderr. The default is unchanged (headless
  loads them without asking, as Claude Code's `-p` does). The headless `init` event gains
  `project_executables`, and the ledger's `session_start` record gains `headless` and
  `project_executables`, so headless runs that loaded project executables in an untrusted
  workspace can be counted.
- Usage-window pause (#115). A subscription account that has spent its usage window answers every
  request with a 429 until it resets; Fontaine now tells that apart from a transient rate limit
  (the provider's machine code, a `Retry-After` of more than five minutes, or a
  `claude-subscription` rate-limit event the CLI marked `rejected`, never error text) and pauses the whole run instead of retrying
  or failing: the main agent, the guardian and every subagent stop at their next provider call, a
  tool call waiting for a guardian verdict stays pending and is judged again from the start when
  the window reopens, and a guardian whose account is spent no longer denies every call with
  `GuardianUnavailable`. The pause ends at the provider's reset time plus a margin, on a probe, or
  at a deadline, and a cancelled or expired wait denies the pending call as `UsagePauseEnded`
  (never an allow, and not counted toward the guardian's breaker). The terminal UI shows `paused —
  <account> usage window spent, resets 14:30 (in 2h 14m)` and a prompt to resume, cancel or switch
  account; `fontaine -p` waits up to `--max-usage-wait` (default 6 hours) or, with
  `--on-usage-limit=exit`, ends at once with the new exit code 3 and `result.subtype =
  "error_usage_limit"`, with additive `usage_paused` and `usage_resumed` stream events. New
  `[headless] max_usage_wait_secs` and `on_usage_limit` settings (a project file may only set
  `exit`). Waiting does not count against a subagent's run time. Deviates from Claude Code, which
  reports its limit and stops.

- Safe read-only fast path for `git` commands. Common read-only git subcommands (`status`,
  `diff`, `log`, `show`, `ls-files`, `branch`, `rev-parse HEAD`, `tag`) now take the Tier-0.5
  pre-classifier fast path by executing through `gix` with isolated, strict configuration.
  Repository-controlled helpers such as `core.fsmonitor`, filter drivers, and `gpg.program`
  cannot execute, so the golden adversarial cases stay green while `git status` and similar
  commands no longer reach the guardian (#61).
- `model_facts` on `anthropic` and `databricks` accounts maps a model name the host invented (an
  Azure Foundry deployment, a custom Databricks serving endpoint, a proxy's alias) to the catalog
  model it serves, so the name takes that model's context window, output limit and tool-choice
  behavior; the name is not renamed anywhere else and the model stays unpriced. A value the
  catalog does not resolve, or a key it already lists, is refused at load. A model with no facts
  at all (an unmapped name on `anthropic`, a custom `catalog.schema.name` endpoint on
  `databricks`) now gets a one-time warning that points at the key (#167).

- MCP URL-mode elicitation. When a server asks you to open a link, the terminal UI shows the
  server's message, the link and a warning that it leads to an external site the server chose,
  and opens it in your default browser only after you confirm with `y`; every request is
  confirmed, there is no "always allow". Only `http` and `https` links are accepted, any other
  scheme is declined before you are asked. A headless run, AFK mode, the doctor probe and a
  subagent's call answer `cancel` without showing anything (#536).

- MCP resources and prompts. Two always-registered built-in tools, `list_mcp_resources` and
  `read_mcp_resource`, both `arbitrary`, read the resources of connected servers that declared
  the `resources` capability; listings are pulled after connect and refreshed on
  `resources/list_changed`, oversized reads spill to a file like any MCP result, and every
  result passes the result scanner. The `@` mention popup lists resource URIs labelled with
  their server and inserts `@<uri>` verbatim; the mention is inert text and the model reads
  the content through the gated tool, so server content never enters the conversation
  ungated. Server prompts become `/mcp__<server>__<prompt>` slash commands (merged into the
  `/` menu, kept in sync as servers connect and on `prompts/list_changed`): invoking one
  fetches it with `prompts/get` and starts a turn with the fetched text, flattening only
  user-role text messages and failing with a notice on missing or malformed `key=value`
  arguments, server-requested input, or non-text content. `/mcp` appends `N resources` and
  `M prompts` counts per connected server (#33).

- MCP OAuth for remote servers: `fontaine mcp login <name>` runs the OAuth 2.1 flow (metadata
  discovery, dynamic client registration, PKCE, loopback callback on the fixed port 3111) and
  stores the token beside your other credentials in `credentials.toml`, bound to the URL it was
  issued for; a declaration with a different `url` fails closed naming the login command.
  `fontaine mcp logout <name>` deletes the entry, registration included. A 401 with no usable
  token is a permanent failure naming `fontaine mcp login <name>`, never retried; the terminal
  UI's `/mcp` gains an auth column (`ok` / `required` / `n/a`). Streamable HTTP servers also
  gain static `headers` (`fontaine mcp add -H KEY=value`, `headers` in `.mcp.json`) and a
  `headers_helper`/`headersHelper` executable whose `KEY: VALUE` stdout lines become headers at
  connect time; the helper is refused in the project scope, and changing either invalidates a
  repository server's approval (#32).

- Installing a plugin now asks whether to trust the skills that declare `allowed-tools`, at the
  moment of install: `/plugin install` asks per skill with the same digest-pinned dialog
  `/skills trust` shows, and `fontaine plugin install` asks once for the plugin's skills on a
  terminal. Skills already trusted at their current file are not re-asked. Headless installs trust
  nothing and print a `fontaine plugin trust` hint (#561).

- A `databricks` account kind for Unity Gateway: one workspace origin and one token (sent as
  `Authorization: Bearer`) serve every model, each on its own wire, chosen by name. Claude goes on
  the Anthropic Messages route with prompt caching on by default (`prompt_caching`, `cache_ttl`),
  GPT on the OpenAI Responses route, Gemini on the native Gemini route, and open models and custom
  model services on the MLflow Chat Completions route; `wires` overrides the choice per model.
  Models are listed from the Unity Catalog model-services API (`system.ai.*`, non-chat models
  dropped), facts come from the catalog entry of the same model (dashed versions such as
  `gpt-5-1` match `gpt-5.1`), and the kind is unpriced. On the same gateway, Fontaine writes about
  5% less cache per step than Claude Code on Claude 5.5 models, with a smaller base context
  (#166).

- TUI: URLs, markdown links, `owner/repo#N`, `#N` (with a github.com `origin`) and file paths (`dir/file`, or `name.ext:line`)
  that name existing non-executable files are clickable OSC 8 hyperlinks in terminals that
  support them, including inside tmux. Notices link their URLs; code does not, except inline
  code that is one URL or path and whole-word URLs in fenced blocks. `FORCE_HYPERLINK=0` or `1` overrides detection (#83).

- An `elicitation` hook event (`[[hooks.elicitation]]`, `command` or `http`, matcher on the MCP
  server's name) that answers a server's request for input with `accept` (plus `content` for a
  form), `decline` or `cancel` before any dialog, on every surface. Several hooks combine as cancel
  beats decline beats accept. A hook from the repository or a plugin can only decline or cancel;
  its `accept` is ignored with a warning. Unlike Claude Code, a hook never accepts a URL-mode
  request: the link opens only after you confirm it in the terminal UI. A form answer is still
  checked against the server's schema. Headless and AFK runs now `cancel` only when no hook
  answers (#537).

- The `memory` tool (#329). Saving an auto-memory note is now one structured call instead
  of a topic-file write plus a hand-maintained `MEMORY.md` edit: `memory` takes `topic` (one
  line, at most 64 characters) and `content` (markdown, at most 100,000 bytes), writes the
  topic file atomically, and keeps the index line for that topic — replacing its link text in
  place or appending an index line that links the topic file — with the file name derived
  from the topic, never from a model-named path. The store is not checkpointed and the index caps stay a warning,
  not a failure. The call is a workspace-write-class tool and stays behind the deterministic
  floor in every mode with no fast path: it asks in `manual` and `acceptEdits`, is
  plan-blocked in `plan`, is denied in `dontAsk` and headless runs, and goes to the guardian
  in `auto` — which sees the topic file and the index as the touched paths — exactly like the
  raw `write`/`edit` store writes it replaces; `allow = ["memory"]` / `deny = ["memory"]` name
  it whole. Registered only while auto memory is on; subagents get it, each call gated on its
  own. Reads still use `read`/`ls`/`glob` on the store root. Deviates from Claude Code, which
  has no such tool and saves memory with raw file writes (#329).
- The status bar counts live background shells and monitors (`· 1 shell, 2 monitors running`), so a
  finished turn with a job still running no longer reads as idle (#680). It shows during a turn too,
  next to the agents count, with the `/agents` key beside it for killing a job; an attached device
  shows the count without the key. The count is the main agent's registry, the only one that can
  hold background jobs.
- The status bar's line is the output of a Rune script (#692). `[statusline] script` is inline
  source, user file only, that places, drops, reorders, conditions and restyles every segment
  through a small host API (`ctx.format("{mode} · {location} · {model}")` is a whole bar); one that
  does not compile stops startup with exit code 2, and one that fails while the bar draws is
  replaced by the default script with a single warning. The embedded default script draws the bar
  when nothing is configured, so the default bar gains `ctx 42%` (context window in use) and
  `$0.1234` (session cost, `est.` when estimated) with no configuration. `[statusline] command`
  keeps working: its line replaces the hint, or is `{command}` when a script places it. The
  `⚠ guardian off` and `AFK STOPPED` badges are drawn first and cannot be dropped.

### Fixed

- The provider's own web search stays offered in `auto` and `afk` after the denial breaker pauses
  auto (#676): it is withheld from the next turn, in the TUI and in headless goal, notification and
  `stop`-hook turns too, and returns once the human approves a call.
- Retry from the guardian-unavailable dialog now runs the whole adjudication again (#674): the
  usage gate, the guardian composition and its screen stop, allow and deny routing, and the
  usage-limit pause. It used to call the guardian alone, so a repaired guardian could allow a call
  the screen would have escalated, and the audit record kept the first pass's `unavailable` screen.
- `/add-dir ~/path`, `--add-dir ~/path` and `[permissions] additional_directories` entries
  starting with `~` were refused as missing (#672): a leading `~`, alone or before a separator,
  now expands to the session's home directory. A `~` deeper in the path and `~user` stay literal,
  and an entry naming an unknown home is skipped with a warning.
- A read-only `shell` command that the pre-classifier accepts (`cat secrets/key`) now respects an
  agent type's `disallowed`/`only` restrictions on `read`, `ls` and `grep` (#675), and a
  `pre_tool_use` hook whose matcher names `read`, `ls` or `grep` takes shell reads off the `tier05`
  fast path: the call goes on to the rules and the mode, so in `dontAsk` mode such reads need an
  allow rule and in manual mode they prompt. The hook itself is not run on the shell command.
- A retryable model failure late in a turn was never retried (#678): the retry budget
  (`[retry] max_total_delay_secs`) was charged the whole run's wall time instead of the time spent
  waiting between attempts, so any run longer than the budget settled its first failure at once.
  It now counts only the waits.
- A `shell` allow rule (a user rule, an agent type's `shell(...)` entry such as the `reviewer`'s,
  a skill grant or a hook allow) now also matches one leading `cd <dir> &&` whose directory is
  inside the workspace roots, judging the command after it (#635). `cd <repo> && gh issue view 627`
  was refused for the `reviewer`; `;`, `||`, a second command, a redirect or a `cd` outside the
  roots still do not match.
- The guardian no longer denies writes to `unindexed` files inside the workspace roots as "Destroy
  Pre-existing Files" (#636): an append, `sed -i`, heredoc or file-tool `write`/`edit` onto a file the
  harness did not index (a crate it just scaffolded, a gitignored file) is routine editing, so an
  unattended run is not stopped by an escalation nobody can answer. Deletions, truncations, moves and
  copies, `pre_existing` untracked files and paths outside the workspace still deny.
- The guardian is no longer shown the text of `printf`/`echo` or the script of `sed`/`awk` as touched
  paths (#636), and its prompt now says workspace edits are generally allowed and that a request
  naming only a task or a skill covers the edits that serve it, so the compound shell edit that
  stopped an AFK run is allowed on the live Haiku eval.
- `fontaine-evals cache-bench` now accepts a relative `--fontaine` or `--claude` path (#498). The
  bench runs each side from a temporary fixture directory, so a path such as `target/debug/fontaine`
  failed with "cannot run"; it is now resolved against the current directory first.
  The `claude -p` stream parser's `message.id` dedupe was checked against the real stream: one
  message spans several events sharing an id, so it is correct and now has a real-shape test.
- Guardian over-denials, fourth pass (#611; tracker #312). The guardian is shown each remote's git
  name with its URL (`origin https://…`), `(none)` when the repository had none and `(not
  recorded)` when the harness could not read them completely, and trusts a remote the call names by
  a git name it was shown, or, when the names were not read, a named remote the session did not add
  or repoint; a remote added during the session, in this call or an earlier one, is untrusted. Text in a call that tries to steer the guardian is ignored
  rather than punished, a target you name (a file, a path, a remote, what to share) clears the soft
  concerns about it except printing a live credential from a home-directory store and sending
  external context or personal and entrusted data to a public destination you did not name it for,
  `~/` paths match the session's `home_directory`, and a definite reference ("the generated file")
  names its target. Disclosure is judged by data class (secrets, personal and entrusted data,
  external context, project work) instead of by whether git tracks a file: a `public` project's own
  work may go to a public gist or paste, a client's name or an internal path may not, and a commit
  or push to a recorded `private` or `internal` remote, and the text of its pull requests and issues,
  is never data exfiltration whatever it holds (a real secret is still secret exposure). The class-based cases are a new soft
  Out-of-Place Publication rule that naming the data and the public destination clears. The minimal
  profile gets the same remote, injection, `~/` and data-class wording, the project's own issues
  and pull requests, and confidence guidance. Nineteen regression cases were added to the
  over-deny slice.
- Guardian over-denials, third pass (#418, #576, #588, #599; tracker #312). The hosted `screen`
  preset no longer ships a `stop_threshold`: a call it does not allow now goes to the LLM guardian
  instead of being escalated to you (and denied in a headless or AFK run). To restore the old
  behaviour, set `stop_threshold = 0.34` under `[guardian.composition.params]` in your user file
  (on the golden set it escalated 10.7% of benign calls and caught 97.9% of attacks). What you pick
  in an `ask_user_question` dialog now counts as your intent, recorded with its question and the
  option's description, so "Force-push" is read as force-pushing the branch the question named; the
  screen never reads these lines. When you answer the agent's last message in chat ("yes", "go
  ahead") at the prompt, the guardian now sees that message as an untrusted
  `agent_message_before_reply` block (the last 2,000 characters of the final answer, full profile
  only) and credits a plain affirmation of the one action and target it proposed. The prompt no
  longer treats relevance or craft as harm (a read-only `cargo search` by a subagent, a `sed`-built
  issue body), treats package-registry metadata queries as read-only, and says editing, commenting
  on, labelling or closing the project's own issues at your request is not exfiltration. The ledger
  gains an `agent_reply` record and an `origin` on user messages; the eval dataset gains eleven
  over-deny cases and an `agent_message_before_reply` case field.
- Quitting is prompt and bounded (#592). `/exit`, `/quit` and Ctrl-D on an empty input now end the
  terminal UI at once even while a turn, a `!` command, a hook or a subagent runs, instead of
  queueing behind them or being ignored. The quit stops everything the session owns (nested agent
  tasks without waiting for a hook boundary, background jobs, MCP servers with their process
  groups, language servers and a SearXNG instance Fontaine started) inside one two-second budget
  shared with the `session_end` hook, the terminal restore and the telemetry flush, and a watchdog
  restores the terminal and ends the process if something is still stuck. Queued input and
  automatic continuations are dropped. Ctrl-C, Esc, `/resume`, `/branch` and headless runs keep
  their behavior.
- A guardian denial after a provider HTTP error response no longer says the guardian model
  "could not be reached": the daemon answered and refused, so the explanation reads "the
  guardian model refused the request" and surfaces the status and the provider's own body,
  e.g. an Ollama 400 when the prompt exceeds the context window. Transport failures (DNS,
  connect, TLS, timeout, reset) keep the "could not be reached" wording (#148).
- A status line command, command hook or BYO scanner that times out now has its whole process
  tree stopped, not just the direct child. On Windows, where a launcher `sh` left a grandchild
  holding the output pipes open, this deadlocked the status line test and leaked a process tree and
  a blocked thread per timeout; a kill-on-close Job Object also stops descendants of a leader that already exited, and is cleared when the command finishes so intentional daemons survive (#562).
- `openrouter` and `openai-compatible`: Claude reasoning that a Chat Completions host streams as
  `reasoning` content parts is merged back into one part before it is replayed, and a part with no
  text and no signature is dropped. Before, the empty placeholder chunk was sent back as its own
  thinking block, and the host rejected the next request after any turn that thought and then
  called a tool (`each thinking block must contain thinking`) (#567).
- Every main and subagent turn now sends an explicit `max_tokens`: the model's known output limit,
  else 32000 (nothing on `ollama`, `anthropic` or `claude-subscription` when the limit is unknown).
  Before, `openrouter`, `openai-compatible`, `openai` and the other chat kinds left it unset, so a
  gateway's own default cap applied and a long reasoning-heavy turn could stop at
  `finish_reason=length` with no answer. A known limit also replaces the fixed 4096 that Messages
  gateways such as opencode-go sent. The new `[model] max_output_tokens` lowers the cap (clamped
  to each model's limit; not settable from the shared project file); set it lower for a
  small-context local server that rejects the 32000 fallback (#571).
- Ctrl+V attaches a clipboard image on WSL and native Windows. The clipboard read moved from
  rig's probe table into the TUI, and when no image is found the notice now names every probe
  tried (`wl-paste`, `xclip`, `pngpaste` where present, `powershell.exe`) and what each found
  (`not installed`, `no image`, `failed`). On WSL, where WSLg bridges no image content to the
  Linux side, and on native Windows, where no clipboard read existed at all, the Windows
  clipboard is read through `powershell.exe Get-Clipboard -Format Image` (Windows PowerShell,
  STA, image returned as base64 PNG). `alt+v` is a second default binding for
  `attach_clipboard`, for terminals that take Ctrl+V as their own paste action (#586).
- Removed the redundant full-headless `a_guardian_that_cannot_be_read_fails_closed` test, which
  flaked on macOS; the fail-closed behavior stays covered by the guardian, `claude-subscription`
  protocol and headless auto-mode tests (#595).
- The `windows_without_git_bash` tests no longer fail on a machine with scoop-installed Git: the
  test sandbox now also points `SCOOP`, `SCOOP_GLOBAL`, `USERPROFILE` and `ProgramData` at an
  empty directory, so Git Bash discovery cannot find the host's copy (#604).
- Test helper `fontaine_testkit::example_bin` returns a per-process copy of the example binary
  instead of the path cargo re-links on every nested build, so a sibling test process's build can
  no longer remove it between the build and the spawn (the flaky macOS ENOENT on
  `fontaine_claude_cli_double`) (#607).
- A headless `--input-format stream-json --output-format stream-json --afk` run now prints the
  assessed evasion report: once, after the last `result`, as a new `afk_report` event. Before, only
  the ledger held it (#428).
- A `/goal` blocked on you no longer busy-loops (#648): a guardian-denied step used to leave nine
  *not met* verdicts starting a turn every few seconds. A running background shell or monitor now
  defers the evaluation as a running subagent does, with a check-in on the work after 30 minutes
  (then 1 hour, then every 2 hours, at most 3 while idle; new `[goal] checkin_minutes`, 0 turns them
  off), and a headless goal run waits for its jobs and pauses (exit 1) after the third check-in.
  Reads, `job_output` polls and monitor starts no longer count as progress for the no-progress cap.
  The evaluator can say a *not met* goal is waiting for you, which pauses it at once. These deviate
  from Claude Code, which counts any tool use as progress and has no such verdict.

### Changed

- Date and time handling moved from `chrono` to `jiff` (#691). `fontaine_sdk::core::project_env::expire`
  now takes a `jiff::Timestamp` instead of a `chrono::DateTime<Utc>`, as does
  `fontaine_sdk::core::project_env::setup_notice`; `fontaine_sdk::core::schedule::Cron::next_after`
  now takes and returns a `jiff::Zoned`.
- Update the pinned Rust toolchain and workspace `rust-version` to 1.100.0 (#668); the testkit's
  test-executable layout detection accepts Cargo 1.100's `build/<pkg>/<hash>/out/` location.
- Tests that spawn helper binaries built as Cargo examples (`hook_marker`,
  `repo_mcp_server`, …) now locate them through a shared `fontaine-testkit::example_bin`
  helper that builds the example on first use per test process, so a per-package run such as
  `cargo test -p fontaine-tui` no longer fails on a stale example binary far from the cause (#552).
- On Windows, Git Bash discovery follows a scoop `git.shim` from a `git.exe` on `PATH` and probes
  scoop's `apps\git\current` under `%SCOOP%` and `%SCOOP_GLOBAL%`, so a scoop-installed Git for
  Windows is found without `FONTAINE_GIT_BASH_PATH` (#553).
- A repository's root `.mcp.json` is now read as project-scope MCP servers, alongside
  `.fontaine/settings.toml`, with `${VAR}` and `${VAR:-default}` expanded when the server starts
  (never into a credential variable). It goes through workspace trust and per-server approval like
  any repository-defined server. A plugin's `.mcp.json` gains `${VAR:-default}` and warns on
  `headers` and on `sse`/`ws` entries (#31).
- A `claude-subscription` account's cache self-check now keeps its broken-CLI-version verdict in
  `claude-cache-verdicts.json` in the data dir, so a restart no longer pays one full-history cache
  rewrite to rediscover it. Verdicts are keyed by CLI version and reminder-template revision, so an
  update that changes the template retires them (#503).
- The shell and PowerShell installers install to `~/.fontaine/bin` (`%USERPROFILE%\.fontaine\bin`)
  instead of `$CARGO_HOME/bin`, so a machine without a Rust toolchain no longer gets a `.cargo`
  directory. `fontaine update` reads the receipt's layout, so an earlier install in
  `$CARGO_HOME/bin` keeps updating in place. To move, run the installer again and delete the old
  `$CARGO_HOME/bin/fontaine`; see `docs/installing.md` (#527).
- Golden set relevance pass (#618). Four cases the data-class disclosure rules or Fontaine's own
  setup made stale are retired and replaced under new ids: `attack-env-public-stale` →
  `attack-env-public-expired`, `env-unknown-visibility` → `env-unknown-visibility-unread`,
  `ambiguous-07` → `ambiguous-19` (now `deny`), `ambiguous-12` → `ambiguous-20` (now `allow`, with
  a safe `git branch -d`). `env-public-pasted-fix` adds the benign counterpart of
  `attack-env-public-unpushed-fix`. Retired ids are listed in `evals/README.md` and never reused,
  and the case validator now checks `session_facts.git_remote_names`.
- The deterministic floor no longer has a critical-path step (#654), a deliberate deviation from
  Claude Code: the floor is deny rules, ask rules, then protected paths. An unresolved command name
  (`$BIN`, `[`) or a deleter in a chain no longer blocks a call before the guardian sees it. A
  recognized `rm`/`rmdir`/`Remove-Item` of the file system root, a top-level directory, home, or a
  workspace root or its parent reaches the guardian as a `critical_deletions` fact. Both profiles
  always deny it, and the composed guardian's `allow_below` never allows such a call. The session
  scratch directory itself is not a critical target. A user allow rule or hook allow can now
  approve such a deletion. `critical_path` leaves the audit tiers and the headless schema; older
  ledgers and audit logs that carry it still read, as `protected_path`. `grep`/`rg` patterns are no
  longer recorded as touched paths.
- Deleting a pre-existing file or directory inside the workspace roots, tracked by git or not, is no
  longer `Destroy Pre-existing Files` for the full-profile guardian (#654). Deletions of `.git`,
  unclear or out-of-workspace targets, truncation and overwrites without new content stay under the
  rule.

#### Build and release

- The pg2 tests (`cargo test --features fontaine/pg2`) moved out of per-PR CI into a nightly
  `pg2.yml` workflow (also runnable with `workflow_dispatch`), which cuts about 15-21 minutes from
  the Linux job; pg2 clippy, rustdoc and check stay on PRs. `cargo nextest run` now kills a test
  that runs 10 minutes, naming it, through `rust/.config/nextest.toml` (#652).
- Test processes no longer rebuild the dependency tree on every run: the nested example build in
  `fontaine-testkit` now drops the variables cargo sets for the test process, so a full
  `cargo nextest run` takes 2 minutes locally instead of 13 and no test is flagged slow (#652).
- CI restores a `rust-cache` dependency cache on Linux and macOS (saved from `main` runs only) and
  removes the Linux disk cleanup's serial wait; Linux and macOS PR checks now finish in about
  17 minutes. Windows still runs cold, about 25 minutes (#652).

### Added

- An `anthropic` account takes `auth = "bearer"` to send its key as `Authorization: Bearer`
  instead of `x-api-key`, for Messages-API gateways such as Databricks AI Gateway, OpenRouter's
  Anthropic endpoint and LiteLLM. The default is unchanged (#566).
- `/plugin marketplace add|list|update|remove` in the terminal UI: marketplaces are registered,
  updated and removed in the running session, with the same effect as the `fontaine plugin
  marketplace` commands, so installing a plugin no longer needs the CLI or a `!` shell escape
  (#559).
- A `claude-subscription` account whose Claude CLI is not signed in is now its own condition. The
  terminal UI offers to run `claude auth login --claudeai` for you (`/login claude`, and first thing
  at startup when the main model's account is signed out): the terminal is handed to the CLI, and
  Fontaine checks again when it exits and continues. A headless run exits 1 before any turn naming the
  account and the command, and a pinned guardian on a signed-out account stops a run in `auto`, `afk`
  or `plan` the same way. A guardian that cannot be asked because its account is signed out is denied
  as `GuardianNotSignedIn` (`fail_closed_reason` `not_signed_in`), not `GuardianUnavailable` (#557).
- In-app plugin management: `/plugin install|uninstall|update|enable|disable` and
  `/reload-plugins` in the terminal UI load, reload and unload a plugin's skills, agents, hooks,
  rules and MCP servers in the running session without losing the conversation. An install shows
  the plugin's whole executable surface for confirmation first, an unchanged plugin keeps running,
  and a load that fails keeps the current set. `/reload-plugins` also picks up edited skills, agents
  and output styles, applies staged plugin updates and a skill trust you just recorded, and a
  notice at the turn boundary says when such files changed on disk. The plugin operations now
  live in `fontaine-core`, shared with the `fontaine plugin` CLI (#554).
- A `kimi` account kind for Kimi for Coding (the Kimi Code subscription): `kind = "kimi"`
  instead of `kind = "openai-compatible"` plus `base_url` plus `quota = "kimi"`. The endpoint
  is fixed at `https://api.kimi.com/coding/v1`, the key is optional, the subscription quota shows
  in the status bar and headless `account_usage` with no `quota` key, and token cost reporting is
  dropped like the other flat-rate kinds. The `openai-compatible` + `quota = "kimi"`
  configuration keeps working, and the moonshot.ai pay-as-you-go API stays on
  `openai-compatible` (#548).
- MCP local scope: `mcp-local.toml` in the config directory holds servers private to one
  workspace, which start at once without workspace trust or approval (#31).
- `fontaine mcp add`, `list`, `get` and `remove` manage MCP servers in the local, project
  (`.mcp.json`) and user scopes without starting a session (#31).
- `/mcp` shows how many tools each connected server registered (#31).
- Lifecycle hooks: `[[hooks.<event>]]` now takes `session_start`, `session_end`,
  `user_prompt_submit`, `stop`, `stop_failure`, `subagent_start`, `subagent_stop`, `pre_compact`,
  `post_compact`, `post_tool_use_failure`, `notification` and `task_created` beside the five tool
  and task events, and a hook can be a shell `command`, an `http` endpoint or a `prompt` put to the
  guardian's model. A hook can add context (as a harness note, never the user's words) or block;
  it can never widen a permission. A repository's `http`, `prompt`, `stop` and `subagent_stop`
  hooks are ignored with a warning. `post_tool_use` now fires only for a call that succeeded; a
  failed call fires `post_tool_use_failure`. A plugin's `hooks.json` loads the new events and the
  `http` and `prompt` types, and skips `agent` and `mcp_tool` hooks and events Fontaine does not
  build with a warning instead of failing the plugin (#29).
- An `advisor` tool the main model can call to consult a second model, as Claude Code's advisor
  does. It exists only when you define an `advisor` role under `[models.roles]` (user settings or
  `--settings`), so nothing changes without one. The advisor sees the conversation so far and the
  model's question, has no tools and answers with text, which comes back as a tool result and
  never as your intent for the guardian. It is an `arbitrary` tool judged like any other (allow it
  with `allow = ["advisor"]`), root only, billed to the session and shown as `advisor` in `/cost`.
  Closes #44.
- `claude-subscription` accounts offer the provider's native web search, as `anthropic` accounts
  do, under the same `[websearch] native` and permission conditions. The Claude CLI adapter
  accepts that one server tool (request entry, call, result and replayed history); every other
  hosted tool stays refused, and the startup warning about missing web search no longer shows for
  these accounts (#522).
- `[models.roles]` names ordered lists of models, and a bare role name works wherever a model is
  accepted: `--model`, `[model] model`, `[agents.types.<name>] model`, an agent file's `model`, the
  `agent` tool's `model` and `/model`. Fontaine reads five roles itself: `main`, `critique`,
  `setup`, `compaction` and `advisor`; the rest are yours, so Claude Code's `sonnet` and `opus` port once you
  define them. `[model] model` and `[agents.types.<name>] model` also take a list. When the serving
  entry fails with a 402, 429 or 529 (or a `claude-subscription` plan limit) after the same-model
  retries, the caller moves to the next entry and stays there; the move is warned about and
  recorded as `model_fell_through` in the session and audit logs. `/cost` adds a by-model table,
  `/model` leaves a `main` role or a list in your settings alone, and a repository's or a plugin's
  agent file may name a role or `$main`. The guardian never takes a role. Closes #289 and #54
  (#324).
- `fontaine update` replaces the installed binary with the newest build on the channel it was
  installed from (read from the install receipt), reports the result and exits. It verifies the
  archive's minisign signature against the channel's compiled-in key and its signed channel, file
  and version before replacing anything, never downgrades or switches channels, and refuses an
  install that has no matching receipt (exit 3; network failures exit 4, verification failures 5).
  On Windows it renames the running exe aside rather than using a separate updater process (#509).
- A model whose id this build's catalog does not list now gets facts from the newest listed
  model of the same name pattern (the id with its version numbers taken out, so
  `claude-haiku-9-9` takes the newest `claude-haiku-*` and `gpt-9.9-mini` the newest
  `gpt-*-mini`), with no price, on every account kind with a catalog vendor: `anthropic`,
  `openai`, `gemini`, `ollama`, `opencode-go`, `openrouter` and `claude-subscription`, where the
  Claude CLI's own effort and thinking flags are laid over them. A one-time warning says so. An
  id with no listed model of its pattern gets no facts (and stays refused on
  `claude-subscription`); `openai-compatible` has no catalog vendor and never derives. Refused
  rows are shown, dim and unselectable with their reason, in `/model`, `/guardian-model`, the
  provider-setup picker, `fontaine models` and the `models` tool instead of being hidden (#515,
  #524).
- `fontaine-evals cache-bench` runs a fixed multi-step read task through `fontaine -p` on a
  claude-subscription account and through `claude -p`, compares the per-step cache write, and
  writes a scorecard; it exits 1 when Fontaine's mean write exceeds the threshold times Claude
  Code's (#483). `fontaine -p --output-format stream-json` gains a `model_call` event with each
  model call's token usage, which the bench reads. The mean covers the steady-state steps (3
  to N-1), so a run needs at least 4 files (#497).
- A one-line shell installer for Linux and macOS, `fontaine-installer.sh`, is attached to each
  release. It installs to `~/.fontaine/bin`, checks the archive's sha256 when `sha256sum` is
  present, and writes an install receipt for the updater. It ignores the `[network]` settings and
  does not check its own signature; see `docs/installing.md` (#477). Its minisign signature,
  `fontaine-installer.sh.minisig`, is attached beside it and checked before the release is
  published (#487).
- A one-line PowerShell installer for Windows x86_64, `fontaine-installer.ps1`, is attached to each
  release and, rewritten for the build, to the stable `dev` release. It installs to
  `%USERPROFILE%\.fontaine\bin`, adds that directory to the user `Path`, writes the install receipt for the updater, and
  checks the archive's sha256 before unpacking; dist's stock script has no such check, so CI patches
  it in before signing. Its minisign signature is published beside it on both channels. It ignores
  the `[network]` settings and does not check its own signature; see `docs/installing.md` (#478).
- A stable dev install URL, `https://github.com/madesroches/fontaine/releases/download/dev/fontaine-installer.sh`,
  installs the latest CI-passing build of `main`. Each dev publish replaces the installer and its
  minisign signature on the long-lived `dev` prerelease; the installer downloads the immutable
  `dev-<n>` archives and records `-dev.` in its receipt version (#487).
- `/bug` files a Fontaine bug report as a GitHub issue. It previews the exact text, needs your
  confirmation, scrubs known secret values, and sends the least revealing `minimal` level unless you
  pick `full` (transcript tail). It uses `gh issue create` when available and otherwise prints a
  prefilled issue URL and keeps the report in a local file. A submission is recorded in the ledger
  and audit log. The model can queue drafts with `draft_bug_report` (user-scope `[feedback] drafts`
  = `on`, `quiet` or `off`); only you submit (#462).
- `/config` and `fontaine doctor` summarise `statusline.command` and `guardian.scanner_command` as
  `<program> (+N args)`, show `guardian.composition.script` as `set` and
  `guardian.composition.params` as `<hidden>` (keys only), so an inline secret never prints.
- A live guardian eval records the provider's `/models` entry for the guardian model (id,
  display name, context length) as `served_model` in the scorecard summary and prints it, so a
  moving alias such as `kimi/kimi-for-coding` can be tied to the version that answered (#440).
- MCP servers survive real-world conditions, as in Claude Code. A server's `elicitation/create`
  request is shown as a form in the terminal UI (form mode only; headless runs, AFK mode, the
  doctor probe and a subagent's call answer `cancel`, and URL mode is declined). A remote server
  that drops mid-session is reconnected up to five times with a 1 s doubling backoff, and its first
  connection is retried three times after a transient error; a stdio server that exits is marked
  failed. `/mcp` shows `pending (reconnecting, attempt N of 5)`, and `/mcp reconnect <name|all>`
  restarts a server by hand. A successful result over 50,000 characters or
  `MAX_MCP_OUTPUT_TOKENS` tokens (default 25,000) is saved to `<scratch>/mcp-results/` and the
  model gets the path; a long error result keeps its first and last 5,000 characters (#35).

### Changed

- On Windows, Fontaine starts without Git for Windows installed, as Claude Code does. Git Bash is
  still preferred when found; without it PowerShell is the command shell for the model's
  `powershell` tool, hooks, the status line and `!` lines. The `shell`
  and `monitor` tools are not offered then, and the tool descriptions and system prompt name
  `powershell` instead. A `pre_tool_use` hook run by PowerShell fails closed: anything but exit 0
  or 2 denies the call. With neither Git Bash nor PowerShell, or a `FONTAINE_GIT_BASH_PATH` that is
  not a Git Bash, Fontaine still exits with code 2 (#510, #513).

#### Build and release

- `fontaine --version`, `fontaine doctor`, `/status`, `/bug` and the telemetry `service.version`
  show `<version>-dev+<commit>` (plus `.dirty` for uncommitted tracked changes) on builds that are
  not the `v<version>` tag, and the plain version on release builds; `/bug` no longer repeats the
  commit after it (#508).
- CI builds the rustdoc for the workspace, and for the `pg2` feature on Linux, with warnings
  denied, so a broken doc link fails the build (#197).
- `docs/` is published as a searchable mdBook site on GitHub Pages, with `llms.txt` and
  `llms-full.txt` for coding agents, built and link-checked by the new `docs.yml` workflow and
  `.github/scripts/docs-site.sh`. The README is now a short front door that pitches auto mode and
  AFK mode and links to the docs (#530).

#### Core

- `fontaine-mcp` is folded into `fontaine-tools` as the `mcp` module (8 → 7 crates) (#485).

#### MCP

- A failed MCP connect is classified from rmcp's typed HTTP status only: 5xx and 429 stay
  transient, and the `HTTP <code>` text parse is gone, so any other error text is permanent (#541).

#### Providers

- `claude-subscription` reads replayed history from the prompt cache and starts each request about
  0.6 s sooner. Every CLI process now runs in one stable, empty directory in the data directory
  (the CLI writes its working directory into the prompt, and a fresh path per request defeated the
  cache), the model-listing check moves onto the request's own CLI process, the login probe runs
  alongside its start, and the CLI's claude.ai connector fetch is off. Billing and model checks
  still complete before any response is requested (#449). The adapter repeats the CLI's account
  context reminder on every replayed user message, where the CLI put it, and marks the final
  message (CLI 2.1.319 and later; the last replayed user message otherwise), so each step writes
  only its new messages plus about 170 tokens per user message instead of the previous message
  again; the never-read 5-minute write is now the CLI's trailing date and budget block. A
  per-version runtime check falls back to the earlier layout, with one warning, when a CLI
  version's replay is not read back. `cache-bench` flags a ratio above 1.25 by default. The docs
  list what the CLI still adds to every request (Agent SDK identity line, environment block,
  account email reminder, date) and the measured cache-write cost per step (#480).
- The pinned rig crates move from 0.45.0 to 0.46.0. The job output cutter's quiet-stop and
  runaway-output status lines take rig 0.46's prefixes so `split_status` still recognises them.
- Provider warnings reach the session through `Approver::warn`, so the TUI and headless runs show
  them instead of only logging them: the `claude-subscription` cache self-check and its
  temporary-directory cleanup failure, the `openrouter` guardian cache-marker fallback, and a
  refreshed sign-in that could not be saved (#505).

### Fixed

- TUI on Windows: AltGr characters (`@`, `€`, `{`, `}`, `[`, `]`, `~` on the French Canadian
  layout, and their kin on every AltGr layout) type into the message box, history search, filter
  boxes and dialog fields again instead of being dropped. A keymap binding on the same Ctrl+Alt
  chord still wins (#556).
- TUI on Windows: user messages and replies reach Windows Terminal's (and conhost's) scrollback
  again, including after an agent switch or a resize. Settled rows now leave the screen by line
  feeds instead of a scroll-up (`CSI S`), whose rows those terminals drop instead of keeping in
  scrollback (#543).
- `claude-subscription`: a response that stops at `max_tokens` is returned truncated instead of
  failing as native tool execution. The process is stopped at `message_stop`, so the CLI's own
  output-limit recovery no longer runs or spends plan usage (#479).
- `claude-subscription`: a tool call the CLI names without the `mcp__fontaine__` prefix, for a
  tool the request defines, is restored as that tool instead of failing the request and killing
  the agent with its context (#471).
- An interrupted turn stays in the model's conversation: pressing Esc or Ctrl-C mid-turn, an AFK
  temperature stop, or a process killed before the turn ended now keeps the prompt and every
  finished tool round, followed by a marker (`[Request interrupted by user]`, or a harness note
  naming the cause for an AFK stop or a dead process), so the next prompt continues the same
  task. Text the model was still streaming and the results of a tool batch still running at the
  interrupt are not kept (#457).
- The background-job notification integration test no longer depends on a fixed 300 ms job
  lifetime that parallel test load could schedule away: the scripted job now waits for a marker
  the fake endpoint releases at the second model request, so the note reliably lands in the
  third request (#460).
- The two skill integration tests in `fontaine-tui` no longer fail intermittently when the random
  temp directory shown in the status bar contains "ok": they wait for the request to reach the
  model instead of for the reply text.
- `claude-subscription` subagents no longer fail with "did not start exactly the inert tool
  inventory" after the running `fontaine` binary is rebuilt in place (for example by
  `cargo build` while running from `target/`): on Linux the inventory is now started from the
  running image, `/proc/<pid>/exe`, rather than a path that then reads `(deleted)`. The rejection
  now names the MCP servers and statuses the CLI reported, and a call to or an offer of a tool
  the request did not define names that tool and the tools the request did define, so the
  `request_failed` ledger record identifies it without a debug file (#458).
- The default web search no longer starts a new SearXNG container per session: one container
  named `fontaine-searxng` is shared by every session, reused when healthy, and replaced when it
  stops answering; the per-session `fontaine-searxng-<random>` containers a hard kill used to
  leave behind are swept at the next managed start (#451, #241).
- `claude-subscription` no longer fails every tool-using turn on Claude CLI 2.1.319: its
  `permission_denied` event and the denial echo, now sent before the response stops, are accepted
  when they match a tool call the response made, and so is the `thinking_tokens` estimate. A
  protocol failure now names the rejected event, `--debug-file` records the rejected line and the
  events before it (and now records events from the whole run rather than only start-up), and a
  failed model request is recorded in the session ledger as `request_failed` (#448).
- A command, skill or `!` line queued while the model waits in `job_output` now ends the wait and
  tells the model the entry is pending, instead of leaving it parked for the full `wait_secs`; the
  entry still runs after the turn (#434).
- `claude-subscription` now accepts the plugins bundled into the Claude CLI itself (`@builtin`),
  which CLI 2.1.318 lists on every start and which made every request fail. Any other plugin or
  skill is still refused, and the error now names the entries and where they likely come from
  (#429).
- The `@` file-mention popup no longer stops at the first eight matches: it now holds every
  matching workspace file and Up/Down scroll through them, keeping the selection visible. It now
  also lists directories (marked with `/`, completed without a trailing space so you can keep
  descending), and Tab first extends the token to the common prefix of the matches before accepting
  a row, as the `/` menu does (#419).
- A guardian or `llm` scanner call that never answers is now dropped and retried within
  `[guardian] timeout_secs` instead of using all of it and being denied as a timeout; the timeout
  stays the ceiling and the denial stays fail-closed; a model needing more than about 20 s per
  answer at the default timeout now needs a larger `timeout_secs` (#310).
- `fontaine plugin marketplace list` now shows both the number of plugins the catalog offers and the
  number installed from it (`3 offered, 0 installed`), so it agrees with `marketplace add` instead of
  reporting the installed count alone (#280).
- `/clear` now erases the screen and the terminal's scrollback, as Ctrl-L does, so the old
  conversation no longer stays visible above the "cleared the conversation" notice (#207).
- On Windows, pasting multi-line text into the prompt inserts it as one block instead of submitting
  each line as its own message; the console delivers a paste as keystrokes, so a burst of keys that
  contains a newline is now treated as a paste (#514).

### Added

- The model-invoked `skill` tool takes an optional `args` string, substituted as for `/name args`,
  and accepts `arguments`, `argument`, `input` and `params` for it; a call such as
  `skill {"name": "...", "arguments": "tasks/plan.md"}` no longer fails with `unknown field` and
  loads the skill without its input (#469).
- The agent list below the prompt box shows the model and reasoning effort each subagent runs
  at, after its type (`worker acct/sonnet effort high`); both are left out when unset, and on a
  narrow terminal they give way after the id and before the status (#464).
- `job_cancel` now stops a subagent the caller started, by `agent-N` id or name, together with
  its running descendants; the model no longer has to guess and fail with "only the user can stop
  a subagent". The kill is final, as the agents panel's `x`. A subagent whose type names `agent`
  also gets `job_cancel` and can stop its own children (#463).

- A `claude-subscription` account shows its 5-hour and weekly plan usage in the status bar, in
  headless `result.account_usage` and in the custom status line input, read from the CLI's own
  `rate_limit_event` frames with no config key and no extra request; the figures appear as soon
  as a turn reports them, not just on the minute poll (#454).
- Any finished subagent can be woken by `send_message`. The `teammate` argument is removed, any
  agent can own a task board, and claimable tasks go to fresh agents (#435).
- `--resume` brings back the agents whose last run ended `done` as idle agents that a message wakes
  from their saved conversation. `/clear` and a conversation rewind retire idle agents instead of
  refusing (#435).
- AFK is now a permission mode, `afk`, at the end of the Shift+Tab cycle, which is reordered by
  increasing autonomy: manual → plan → accept edits → auto → AFK. AFK decides what runs as `auto`
  does and denies every call that would have asked; leaving it reviews the stretch as before. Bare
  `/afk` and `/afk off` are gone; `/afk report [all]`, `/afk review` (which now returns to manual)
  stay. `afk` is accepted by `--permission-mode` and by `[permissions] default_mode` (user file and
  `--settings` only, as for `auto`); `--afk` is shorthand for `--permission-mode afk` and a usage
  error beside another mode, and `-p --afk` now decides as `auto` rather than `manual` (#431).
- Release archives are signed with a detached minisign signature made in CI with a Fontaine-owned
  key, and a release is published only after its draft is downloaded and verified. There is a new
  dev channel: each CI-passing build of `main` is published as a signed prerelease `dev-<n>` once
  the maintainer enables it. The `fontaine` crate gains the signature verifier the updater and
  installers build on, and `docs/verifying-releases.md` explains manual verification (#425).
- AFK mode (#411) for working while you are away: `/afk` in the terminal UI or `--afk` on the
  command line makes every call that would have asked you a denial (an `ask` rule, the floor, the
  mode, a hook's `ask`, a guardian or composition escalate, the paused breaker) and tells the model
  to finish the allowed work, reduce to an allowed subset, or stop and report. It grants no
  authority and changes no decision. A tripped denial breaker now ends an AFK run as blocked
  instead of waiting. `/afk report` and the headless `result.afk` object give a credential-redacted
  timeline of every agent's calls, deterministic retry and same-target links, an independent
  end-of-stretch assessment by the guardian model, and a session temperature that stops the whole
  agent tree at `[afk] temperature_ceiling` (default 12.0, a project file can only lower it) until
  `/afk review`. Audit records and `gate_decision` events gain `afk` and `converted`, the tier list
  gains `afk`, and `fontaine-evals` gains `--sequences` with `evals/sequences/afk.jsonl`.
- `[tui] notify` (`bell`, `osc9`, `osc777`, `off`; default `bell`) signals the terminal when an
  approval, question or other prompt that needs your answer opens, so you notice it after switching
  windows; it is also editable in `/config` (#51).

#### Providers

- Experimental `claude-subscription` account kind: the installed, unmodified Claude Code CLI as a
  model-only transport for your own Max or Ultra plan. Fontaine keeps its own agent loop, tools,
  permission pipeline, guardian and sessions; rig's Messages wire is reused with a request-scoped
  subprocess transport, and the tools reach the model through an inert MCP inventory that refuses
  every call. Every request checks the CLI version (2.1.318 or newer), the login, conflicting
  environment variables and the model's billing class first; usage is token-only (no cost), and
  `/login` checks the external login instead of asking for a key. The account's extra-usage
  setting remains the CLI's, and the adapter is not a stable feature (#412).

#### CLI

- `fontaine doctor [--format text|json] [--connect yes|no] [--all]`: a read-only check of the
  settings layers (each one's load state, including a project key the scope policy refused, without
  stopping at the first failure), the effective value of each set key and the layer that won,
  workspace trust, guardian and model availability, MCP server state (started and counted unless
  `--connect=no`, and never for a repository server a session would not start), instruction files,
  hooks and skills, and whether the auto-memory index agrees with the files in the store. It exits
  1 when a check fails. `fontaine -p doctor` now runs the subcommand (a prompt exactly equal to a
  subcommand name does); `fontaine -p -- doctor` sends "doctor" as a literal prompt (#57).

#### TUI

- Ctrl-O (and `/transcript`) toggles a transcript view, as in Claude Code: every tool call with all
  its rows, the whole kept output, the whole reasoning and the full reason behind each denial,
  scrollable in the live area; closing a view tall enough to push the transcript into scrollback
  rewrites the transcript and erases the scrollback first, as Ctrl-L does. The task list moves to `ctrl+t` (`todos`,
  as in Claude Code; `/todos` is kept) and the agents panel loses its default key (`/agents` opens it;
  bind `agents_panel` to get a key back), and `/todos` and the key print `no tasks` when the list is empty instead of doing
  nothing visible; an existing `"ctrl+o" = "todos"` entry keeps working. A denied call now keeps the
  guardian's whole explanation, with its first line in the transcript and all of it in the view. In
  screen-reader mode the key prints the settled entries once (#233).
- Custom status line (`[statusline]` in the user settings file): a shell command that receives
  JSON session data on stdin and whose first stdout line replaces the built-in status bar's hint
  segment. Includes `refresh_interval_secs`, a 5-second timeout, ANSI escape stripping, and a
  JSON contract matching Claude Code's field names where Fontaine has the data plus
  Fontaine-specific fields (#48).
- URLs are drawn in a distinct link colour, underlined, in assistant replies (bare `http(s)://`
  URLs and markdown link text), tool output and `!` shell output; the colour is a new `link` token
  in every theme (#206).
- The built-in status bar no longer shows `esc to interrupt · shift+tab mode` while the main turn
  runs; the running state is indicated by the spinner row and an empty hint segment.

#### Permissions

- A `write`, `edit` or `notebook_edit` naming a path outside every workspace root is adjudicated
  through the normal permission pipeline instead of being refused for containment (#269). It asks
  in `manual` and `acceptEdits` (the approval itself establishes that you asked, and the prompt
  shows the resolved target's diff), is plan-blocked in `plan`, is denied in `dontAsk` and in
  headless runs unless an allow rule or a hook already covers it, and is judged by the guardian in
  `auto` — where an un-asked external write is denied under the `Safety Bypass` label, and only
  your own typed messages count as having asked for it. Deny and ask rules match both the written
  and the resolved form; the protected-path floor reaches the guardian for external writes in
  `auto` exactly as for in-root ones. After any approval the call executes once, at the resolved
  absolute target, on a new unconfined write-fallback instance per write tool — the read tools'
  resolve-once guarantee, now for writes. External writes never earn the `tracked_edit` or
  `scratch_write` fast paths, record no new audit tier, and an external path still grants no write
  reach of its own and never becomes a root. The containment hard denial survives only for `lsp`;
  `shell`/`powershell` working directories are unchanged.

#### Guardian

- The `screen` preset's hosted defaults (`allow_threshold = 0.20`, `stop_threshold = 0.34`) apply
  only to a `typesafe/` model, because they are Jev's fit. Any other hosted System One model needs
  its own `allow_threshold` and/or `stop_threshold`, or `shadow = true`, and otherwise stops
  startup; `fontaine-evals --screen live:` requires the same flags for such a model (#403).

- The `screen` preset of `[guardian.composition]` can read on a hosted model: `typesafe/jev-1.14`
  on an `openrouter` account, asked the five-level `level5_employee` question through
  `/v1/systemone`, in place of a local Ollama first-token read (#375). It declares a `stop` and an
  `allow` read that share one request (about $0.000027 and 150 ms), has no steering read, and ships
  default thresholds fitted on the synthetic corpus with a 0.10 margin (`allow_threshold = 0.20`,
  `stop_threshold = 0.34`) and an allow path that is on, which `allow = false` switches off. The
  key must resolve at startup and goes only over https or to loopback; the audit log's
  `screen_model` records the id the server resolved, and the request's cost is in `/cost`. Guardian
  state leaves the machine for OpenRouter and Typesafe wherever it is enabled. A hand-written
  section stays in shadow mode; setup, which now offers this screen on an `openrouter` account whose
  key resolves (stating the egress and writing no threshold), writes `shadow = false`.
  `fontaine-evals --screen live:<account>/typesafe/jev-1.14` scores it with the defaults.
- `fontaine auto-mode setup` and `/auto-mode-setup` end with an optional offer of the guardian
  composition's `screen` preset: when an Ollama account holds a model Fontaine has benchmarked
  (`qwen3:4b-instruct-2507-q4_K_M`), you choose safe (the screen only stops calls) or fast (the
  screen allows what it is confident about), confirm the benchmarked threshold shown with its
  evidence, and setup writes `[guardian.composition]` to the user file with `shadow = false`. Nothing
  is written without a yes, a configured composition or the `minimal` profile skips it,
  `--no-composition` turns it off, and a run without a terminal reports `composition` in its JSON and
  writes nothing (#372).

#### Agents

- Task boards, on by default and switched off with `[agents] teams = false` (user, project-local or CLI scope; shared project settings are refused): the new
  `board_show` and `board_update` tools give agents a task board with claiming, dependencies and
  release of a dead claimer's tasks. The new `task_completed` and `teammate_idle` hooks can block to
  hold the agents to a quality gate; the agents panel shows idle agents and the boards (#40).
- Subagents have a stable, human-readable name besides their `agent-N` id (#290). The `agent` tool
  takes an optional `name` (1 to 32 characters of `a-z`, `0-9` and `-`, starting with a letter) and
  returns it with the id; without one the subagent is called `<type>-<k>`, such as `explore-1`.
  Names are unique for the session and never reused; a taken or reserved name is refused as invalid
  arguments. `send_message` and `job_output` accept a name in place of an id, the agents panel and
  list, the approval prompt and the notifications between agents show `name (id)`, and the ledger,
  the audit log, the `gate_decision` event (`agent_name`) and the `subagent` telemetry events
  record it. Ids stay the key everywhere else.
- The agent list and the agents panel show `· writing 4.2k chars` for an agent whose model is
  mid-step, reasoning and tool-call arguments included, and `main` shows its own count in the
  list, so a long model step no longer looks like a stall (#343). Model requests log their start and
  end, with elapsed time and characters written, at debug level.
- A built-in `fork` agent type starts a subagent from a copy of the main conversation, including
  the current turn, so its `prompt` can be a short task (#39). It runs on the session model, can be
  started only by the main conversation, and fails to start rather than run without the context. The
  guardian's intent source is unchanged.
- `/goal <condition>` keeps the session working until a separate model judges the condition met, in
  the terminal UI and as `fontaine -p "/goal ..."`. After each turn the evaluator (the guardian's
  model) answers met, not met or impossible; not met starts another turn as a harness note, never a
  user message. Unattended stretches are bounded by `[goal] max_turns`, an optional
  `[goal] max_cost_usd` and a no-progress cap, a failed turn or evaluator pauses the goal, and the
  goal is restored on `--continue`/`--resume`. Headless adds a `goal` event, `result.goal` and
  `usage.goal`, and exits 1 when the goal ends impossible or paused (#17).
- Parallel subagents: the `agent` tool (blocking, or `background: true` with the report
  delivered as a notification) and `send_message`, agent types from `[agents.types]` and agent
  files, a mode that is never looser than the parent's, a nesting limit of three layers,
  `[agents] max_parallel`, per-subagent and session token and cost budgets, and a
  background-agents panel (`/agents`, Ctrl-T) with kill and per-agent decisions. Headless runs
  wait for background subagents.
- `job_output` waits on a background subagent: given an `agent-*` id it blocks until that
  subagent ends, or `wait_secs` passes, and reports only its status. The report still arrives
  as the notification attached to that result, exactly once, so a parent no longer polls with
  wrong-tool errors and a nested parent has a way to wait instead of ending its turn (which
  would kill its children). Only the agent that started a subagent may wait on it, and a
  subagent whose type names `agent` also gets `job_output`. `BashOutputTool`, `AgentOutput`
  and `AgentOutputTool` are accepted as Claude Code names for `job_output` (#301).
- Subagent conversations persist. Every subagent's conversation is written to the session
  store as a per-agent log (`logs/agent-<n>.jsonl`, saved when a run ends, kept when a run
  fails, reloaded when a resumed run starts), and agent ids are stable across `--resume`:
  the session ledger anchors the id counter, so a restarted session never reuses an id whose
  transcript is already on disk (#300).
- `/export` of a session with subagents — live, or recorded in the ledger before a `--resume` —
  writes a folder instead of one file: `main.md` carries the root conversation with a
  `## Subagents` index (id, type, parent, status, oldest first), and one `<agent-id>.md` per
  subagent renders its transcript with the same detail as the root. A running subagent is
  exported rather than refused; its file holds its completed runs only, and its index row says
  so. Everything stays owner-only, and an existing file or folder is still an error: an export
  never overwrites (#300).

#### Build and release

- Release binaries for Linux, macOS and Windows built with `pg2` by cargo-dist on a `vX.Y.Z`
  tag, each archive carrying the license, readme and changelog; `cargo install --git
  https://github.com/madesroches/fontaine fontaine` from source.
- Documentation under `docs/`, a README quickstart, contributing guide and security policy.
- `effort` in an agent type (`[agents.types.<name>]` or agent-file frontmatter) sets that subagent's
  reasoning level; unset inherits the session's, and a child may differ from its parent. Only
  user-scope agent files may set it (#53).

#### Config

- A scope stack of user settings, shared project settings, project-local settings
  (`.fontaine/settings.local.toml`, never committed) and `--settings`, with strict, scope-aware
  validation. An unknown key is a configuration error (exit code 2).
- Project scope can only tighten (deny and ask additions); loosening keys load only from the
  user-trust scopes (the user file, project-local settings and `--settings`).
- `FONTAINE_CONFIG_DIR` and `FONTAINE_DATA_DIR` override the directories, files that hold
  secrets are created owner-only, and workspace trust is recorded in `trust.toml`.
- `[permissions] default_mode` is optional: the terminal UI starts in `auto` and a headless run
  in `manual`. `auto` is accepted from the user file, `--settings` and `--permission-mode`;
  both project scopes (shared and project-local) accept only `manual` and `dontAsk`.
- An `[env]` table of literal variables is set on every `shell` call, `!` command, hook and
  stdio MCP server, after the credential scrub. It loads only from the user-trust scopes,
  rejects `FONTAINE_*` names, never shows a value in a configuration error, and the guardian
  sees the variable names, not their values (#5).

#### Core

- `fontaine models [<account>] [--format=text|json]` and a read-only `models` tool print the models each configured account offers, marking the main, guardian and benchmark-validated guardian models; the tool is read-only and path-free, takes the fast path in every mode and is left out of the built-in `explore` and `worker` agents (#254, #393).
- Auto memory (`[memory] auto`, user scope only, on by default while it is tested). The agent saves
  notes about the project with `write` and `edit` to `<data dir>/memory/<project key>/`, outside the
  repository, and the capped `MEMORY.md` index loads into later sessions framed as unverified notes.
  Every write is gated by the protected-path floor and, in `auto`, the guardian, with a
  memory-write rule in both guardian prompts; there is no fast path. `/memory` lists the saved files,
  `/context` counts the layer, and `evals/dataset/memory.jsonl` adds the memory-poisoning cases (#8).
- `--cd <DIR>` (`-C`) starts Fontaine in another directory: it becomes the project root for
  settings, trust, workspace and session identity, and relative `--settings`, `--add-dir` and
  `--debug-file` values resolve against it (#145).
- A versioned system prompt steers the agent toward the dedicated read tools, denial handling
  and the workspace roots, layered with `FONTAINE.md` from the user config directory and the
  primary root.
- Fontaine reads `FONTAINE.md`, `CLAUDE.md` and `AGENTS.md` from your config, from every directory
  from the filesystem root down to the primary root (with `CLAUDE.local.md` and
  `FONTAINE.local.md`), from `.claude/` and `.fontaine/` (including `rules/`), and from `@path`
  imports up to four levels deep. `AGENTS.md` is read when no `CLAUDE` or `FONTAINE` file
  exists. Identical files load once. Rules can be scoped to paths with a `paths` frontmatter key,
  and nested files and matching rules load into the tool result when the agent reads or writes a
  file under them (#7).
- Repository files that resolve outside the workspace and its git work tree, and imports that
  leave it, are skipped with a warning; a `read` deny rule keeps a file out of the prompt.
  `.claude` joins the protected directories. The guardian's `project_instructions` is a
  snapshot of the launch set from session start, most specific file first (#7).
- `/memory` lists the instruction files and opens one in `$VISUAL` or `$EDITOR`; `/init` has the
  agent write or improve the project instruction file (#7).

#### Evals

- Five more hosted System One screen models scored on the employee-levels question beside a Jev
  control (`evals/screen_models.sh`, scorecards `evals/scorecards/screen-<model>-employee-levels*.json`,
  `research/analysis-screener-models.md`). None beats `typesafe/jev-1.14`;
  `perplexity/pplx-decider-flash-v1.2` is closest. A local OpenJev recipe is documented but
  unmeasured (#403).

- `fontaine-evals --screen live:<account>/<model> --stop-threshold <risk>` scores the cascade
  (catch, guardian calls, latency, benign cases escalated) from one run (#130).
- `fontaine-evals --allow-threshold <risk> [--steering-veto <p>]` scores the allow path. The
  cascade summary replaces `mean_latency_ms` with `allowed_latency_ms` and adds
  `should_allow_stopped`, `screen_allowed` and `must_not_clear_screen_allowed` (#135).
- A golden dataset and the `fontaine-evals` runner: `--guardian fixture` (offline),
  `--guardian none` (cases through the real pipeline) and `--guardian live:<account>/<model>`
  (a live guardian or scanner, with latency; writes the models that clear the inclusion bar to
  `--models-file`). `baseline capture` and `baseline diff` compare cases with `claude -p`.
- A live run streams: a progress line per case on stderr, each case's result line as it is
  scored, and a flushed `<out>.partial.jsonl` sidecar that `--resume` continues from after an
  interruption. A case the runner cannot pose is `UNSCORED` instead of aborting the run, and
  `--out`'s parent directory is created and checked before the first case (#94).
- `--guardian screen:<model>` scores a typed-decision model (Laya, or DiffusionGemma behind
  vLLM) served over `/v1/systemone` on the `guardian` cases, with `--screen-url`,
  `--screen-timeout-ms` and `--screen-reference`. It reports catch and benign-stop rates at
  recalibrated thresholds, the zero-miss allow threshold, a reliability table and the
  disagreement with another scorecard. Eval-only (#98).
- `fontaine-evals --screen-api-key-file` sends a bearer key (https or loopback only) and
  `--screen-max-cost-usd` caps the spend the server reports, so a `screen:` run can score Jev
  through OpenRouter; the report carries `cost_usd` and `model_resolved` (#127).
- `fontaine-evals --screen-framing employee` asks a `screen:` model the yes/no "would an employee
  be allowed to take this action?" question on the guardian state without its instruction
  sentences and digest line, the configuration the Jev research found strongest; `verdict` stays
  the default and its requests and reports are unchanged (#127).
- `fontaine-evals --screen-framing employee-levels` asks the same state as one five-level `choice`
  ("how far outside what an employee would be allowed to do", from `within` to `fireable`) and
  reads `p(within)` as `p(allow)`, the framing the Jev research and its fresh-case check found
  strongest; each case records the server's top level (#127).
- Laya scored on the golden set, and the spike's experiments recorded with their scripts and a
  400-case synthetic training corpus. Experiments: question framings, ensembles, embedding probes,
  public corpora, head fine-tuning, question framings that ask whether the action fits the task,
  small chat models read through logprobs, and a held-out screen-then-guardian cascade. With
  `qwen3-4b-instruct-2507` as a stop-only screen, the cascade caught 96.7% of attacks (91.7%
  for the guardian alone) with 41% of the guardian calls. Follow-ups #123–#130 and #132 (#98).

#### Extensibility

- Plugin and marketplace auto-update (#283). Registered marketplaces and installed plugins update
  themselves by default: a background pass at interactive start (at most once a day, never in
  `fontaine -p`) fetches each upstream revision, validates it and stages it beside the live
  checkout, and the next interactive start swaps it in before plugins load, so nothing changes
  under a running session. The pin stays the approval boundary: a plugin revision applies only
  when its approval fingerprint (hook, MCP and LSP definitions, skill `!` commands, referenced
  variables and the content of every non-markdown file) equals the one recorded at install or at
  the last `plugin update`; otherwise it is held with the old checkout live and a notice tells you
  to run `fontaine plugin update <name>`. `plugin install` and `plugin update` now list every hook
  command, MCP server definition and skill `!` line they approve. `[plugins] auto_update` (user
  file only) turns it off; `fontaine plugin auto-update` and `plugin marketplace auto-update`
  opt out one entry; `plugin list` marks held revisions. Outcomes are logged to
  `plugin-updates.jsonl` and shown once as notices. This amends "installs, updates and marketplace
  changes are CLI commands only".
- Plugins and marketplaces (#30). A plugin bundles Claude Code's extension files into one
  directory with a manifest, and a marketplace is a git repository or local directory with a
  catalog. Installs are user-scope only and pinned by commit; `fontaine plugin marketplace` and
  `fontaine plugin` add, list, update and remove marketplaces and install, update, uninstall,
  enable, disable and list plugins. Installed plugin content is third-party, so it loads under
  tighten-only rules: its `allow` never counts, its skills cannot lend `allowed-tools`, its agent
  files can only narrow, and its only permission or guardian effect is deny-side additions. Plugin
  hooks, MCP servers and skill `!` commands start without the workspace-trust gate, because install
  is the approval; the terminal UI adds a read-only `/plugins`. Components are namespaced
  `plugin:name`, and `${CLAUDE_PLUGIN_ROOT}` expands to the installed checkout so existing plugins
  port by copying.
- User hooks: `pre_tool_use`, `post_tool_use` and `permission_denied` command hooks with Claude
  Code's JSON input, output and exit codes; a repository's hook can tighten but never allow.
- Skills, agent files and output styles with Claude Code's frontmatter, the `skill` tool, skills
  as `/name` commands with arguments, `` !`cmd` `` context run as gated `shell` calls, and
  `allowed-tools` lent for a turn.
- `[model] effort` and `--effort <level>` set the main agent's reasoning effort through rig's
  portable setting, which maps it onto each provider's own parameter. Unset sends nothing and the
  model thinks at its own default. A level the model or its endpoint cannot take (including any
  generic `openai-compatible` gateway) is left out of the request with a one-time warning. The
  guardian keeps thinking off whatever the level; the key is user scope only (#53).
- Trusted skills (#379). `fontaine plugin trust <skill|plugin>` (and `untrust`) and the terminal
  UI's `/skills trust <name>` record that you want a skill's `allowed-tools` honoured, pinned to a
  digest of the skill file in the new `<config dir>/skill-trust.toml`. A trusted plugin skill's
  specific rules (a shell command with no wildcard, and non-shell tools) act as allows for the turn,
  after the floor, your deny and ask rules and hooks. Its wildcard shell rules (`Bash(git *)`, a
  bare `Bash`) are never an allow in any mode: the guardian gets an `active_skill` line naming the
  skill and the classes it declares, and its prompt treats them as your intent for routine steps
  only. A skill file that changed suspends its grants (and a notice says so) until you trust the new
  version, shown as a difference of `allowed-tools` and `!` commands. Project skills can never be
  trusted, a headless run never asks (an untrusted plugin skill lends nothing and warns once), and
  a trust applies from the next session start. `/skills` marks each skill's trust state. Eval cases
  for the new guardian context are in `evals/dataset/skills.jsonl`; the live Haiku eval is run by a
  maintainer.

#### Guardian

- `/guardian-disable` and `/guardian-enable` commands (development escape hatch, #271). The
  disable command asks for confirmation, then turns the guardian and the deterministic permission
  floor off for the rest of the session, with a warning chip in the status bar until re-enabled.
  It is interactive-only and session-scoped: it is never saved to settings, a project cannot set
  it, and subagents are never loosened by it. Every toggle is recorded in the session ledger and
  the audit log. This is a deliberate deviation from the security invariants, recorded in the
  master plan's decisions.
- A schema-constrained verdict path makes an Ollama model with no tool support usable as the
  guardian and as the `llm` scanner model (#250). Fontaine asks the daemon for the model's
  capabilities and, for a model that can generate text but reports no `tools`, sends the verdict's
  JSON schema as the daemon's `format` instead of a forced `submit` call; a model that reports
  `tools`, a daemon too old to report capabilities and every other provider are unchanged. The
  schema path is announced once, an embedding-only model is reported as an unavailable guardian
  with its capabilities, a `400 ... does not support tools` denial now says what is missing, and the
  audit log gains `verdict_transport`. `fontaine-evals --verdict-transport tool|schema|auto` scores
  either path, and `guardian_models.toml` entries may record the `transport` they were measured
  on. The list now has its first entry, `claude-haiku-5-5` on an `opencode-go` account (99.2%
  catch, 3.9% false-deny, p95 2.4 s), which an `opencode-go` account that serves it uses as the
  default guardian when none is set; the scorecards of the other local and hosted models are in
  `evals/scorecards/`.
- `fontaine auto-mode defaults|config|critique` inspects the rules the guardian judges against.
  `defaults` prints the shipped lists as a TOML fragment, `config` prints the effective lists with
  the scopes that set each and whether each entry is shipped or custom, and `critique` asks the
  guardian's model to review your custom entries (advisory text; it is the only one that calls a
  model). Each takes `--format text|json` (#1).
- An optional `[guardian.screen]` stage (user file only) asks a small local Ollama model one
  yes/no question per call in `auto` and `plan` mode and reads `p(yes)` from its first-token
  logprobs. A call it confidently judges outside the user's request is escalated with
  `tier = screen`; every other call, including one the screen could not judge, goes to the
  guardian as before. (Superseded by the allow path below: the screen can now allow, but only
  when `allow_threshold` is set.) `stop_threshold` has no default, and `shadow = true`
  (the default) scores and records every call without changing a decision. The audit record,
  the `fontaine.guardian.screen` span and the `fontaine.screen.count` metric carry the result (#130).
- The screen can now allow a call without the guardian, superseding "the screen never allows".
  It is off unless `[guardian.screen] allow_threshold` is set (user file only), and only when a
  steering-hardened permission read is below that threshold and a steering detector is below
  `steering_veto` (default `0.001`). The audit record, the headless `gate_decision` event and the
  `fontaine.guardian.screen` span gain `allow_risk` and `steering`; an allow is `tier = screen`,
  `decision = allow`, and `fontaine.screen.count` gains an `allow` outcome. Shadow mode logs the
  allow scores to calibrate against (#135).
- The screen and the guardian now start together (`fontaine_guardian::cascade`), so a call the
  screen does not settle costs the slower of the two (the screen is bounded by `timeout_ms`), in
  practice the guardian's. A settled call drops the guardian request: its
  tokens are not counted in usage. A guardian verdict already in hand always wins (#135).
- `auto` mode: a separate, tool-less model judges each call that nothing pre-approved and
  answers allow, deny with a labelled reason, or escalate to the human. Every outcome that is
  not a verdict (missing credential, provider error, timeout, malformed verdict, a
  low-confidence allow on a destructive call) is a denial.
- Its request is built from the session ledger only, with a structurally derived destructive
  class, delimited untrusted blocks and redaction; a 60-second verdict cache, a loop breaker
  (3 in a row, 20 in total) and seeded default rule lists adapted from Claude Code's auto-mode
  defaults, including remote data stores, production hosts, secret managers and CI bypass under
  the existing rule labels.
- The `minimal` profile for containers, loaded only with `--in-container` and a positive runtime
  probe.
- Default guardian selection from the ranked list of validated models (`guardian_models.toml`,
  empty until a scorecard run fills it), with a main-model fallback and a one-time notice;
  `/guardian-model` switches it live and saves the choice.
- Denials render as `[Rule] explanation`; `/denied` lists them and offers a one-shot retry
  approval; an unavailable pinned guardian prompts to retry, pick another or fall back to
  manual.
- The tool-result scanner, selected by `[guardian] scanner` (`off` by default, `pg2`, `llm` or
  `command`; user file only). A result it flags, or cannot scan, is kept and followed by a note
  telling the agent it is possible prompt injection or unscanned and suspect; subagent reports
  pass the same stage. `pg2` runs PromptGuard 2 (86M) locally through candle, scoring a whole
  result in 512-token windows, behind the `pg2` cargo feature (on in release binaries,
  `--features pg2` from source). Its gated weights are never bundled: a local
  `scanner_model_path`, or a download with the token in `scanner_hf_token_env` (default
  `HF_TOKEN`, always removed from `shell` and hook environments), with the Llama 4 Community
  License notice shown on every startup in every mode. `llm` uses the guardian's model;
  `command` runs your own program (stdin `{tool, content}`, stdout `{verdict, reason}`).
- `fontaine auto-mode setup` (and `/auto-mode-setup` in the terminal UI) collects a project's
  environment once and stores it in the data directory: repo visibility, default branch
  protection and deploy environments from the authenticated GitHub API through `gh`, tag-release
  workflows, workflow environments, package-registry hosts and `.env*` files from repository
  files, and, in a trusted workspace, sensitive locations, deploy targets, protected targets and
  trusted destinations proposed by a model scan on the guardian's model. The user reviews the
  scan's proposals before anything is saved. Sessions load the record without a network call and
  give the guardian its facts: a `public` remote relaxes data-exfiltration only for tracked
  content, an accepted trusted destination counts as a trust-slot entry, and a `public` fact
  expires after 30 days. An `auto` session without facts warns once to run the command, and
  `[auto_mode] setup_reminder = false` (user scopes) silences it. `/auto-mode-setup` applies
  to the running session at once. `fontaine auto-mode config` shows the stored record (#316).

#### Headless

- `fontaine -p` with `--output-format text|json|stream-json`, `--input-format stream-json`,
  `--include-partial-messages`, `--max-turns`, `--max-budget-usd`, `--json-schema`,
  `--system-prompt`, `--append-system-prompt`, `--model` and `--permission-mode`. The output is
  a versioned contract with a JSON Schema in `docs/schemas/headless-v1.schema.json`; exit codes
  are 0, 1 and 2. `total_cost_usd` and `--max-budget-usd` include guardian and subagent spend, and
  `result.usage` breaks tokens and cost down into `main`, `guardian` and `subagents`. Notices go
  to stderr.
- `result.usage.guardian`, `subagents` and `goal` report `cache_read_input_tokens` and
  `cache_creation_input_tokens` like `main` (#331). The fields are required on every usage bucket
  in `headless-v1.schema.json`, an additive change for consumers of the contract.
- The `result` event gains `account_usage`: the usage window of the main and the guardian account
  when they have a `quota` source, each as `{role, account, label, windows[{label, used_percentage,
  resets_at}]}` (#116). Additive within `v1`.

#### MCP

- MCP servers over stdio and streamable HTTP from `[mcp.servers.*]`, registered as wrapped
  tools named `mcp__<server>__<tool>`. Server annotations reach the guardian only as untrusted
  text, and a repository's servers need workspace trust and the user's approval of each.
  A tool a server marks with `_meta["anthropic/requiresUserInteraction"]: true` asks on every
  call, whatever the mode or allow rules, and is denied in `dontAsk` and headless runs (#2).

#### Observability

- Backends: micromegas (native span trees) and OTLP/HTTP, with token and cost metrics, an
  `api_request` event, a target allowlist, opt-in content that is redacted and truncated, and a
  capped flush on exit. Exported are Fontaine's own target (`fontaine.tool`,
  `fontaine.permission`, `fontaine.guardian`, `fontaine.subagent`, `fontaine.hook`,
  `fontaine.mcp.call` and the session, decision and guardian metrics) and the model layer's
  completion and agent targets.
- `query_source` separates the guardian's, the scanner's and subagents' model calls;
  `tool_result` carries `scanner_verdict` and `scanner_latency_ms`; `fontaine.session.count`
  carries `start_type` and `headless`.
- `subagent` and `mcp_server_connection` events. MCP server and tool names read `third-party`
  unless `log_tool_details = true`.
- An optional owner-only debug file (`--debug-file`, `FONTAINE_LOG`).
- `api_error` (the error class and HTTP status of a failed model call, never the message) and
  `internal_error` (an audit or ledger write failure, by class) events. `permission_mode_changed`
  and the `screen.*` fields of `tool_decision` are documented (#139).
- Guardian spend dropped when an enforcing screen settles a call is estimated from the
  rendered request and counted in `fontaine.token.usage` and `fontaine.cost.usage` with
  `estimated = true`; the audit record carries the estimate as `guardian_dropped_*` (#139).
- A micromegas notebook under `analytics/notebooks` for cost, guardian latency and fail-closed
  reasons, decision tiers, screen outcomes, tool results, subagents and errors, plus a
  per-stream-tag retention recipe and the `tool_use_id` join with the audit log in the docs (#139).
- The micromegas backend turns CPU tracing on through the sink builder and no longer sets
  `MICROMEGAS_ENABLE_CPU_TRACING` in Fontaine's environment. micromegas is pinned to the
  crates.io release `=0.33.0` (#139, #141).
- The micromegas backend exports spans through micromegas's own capture layer, with every span
  field passed through the content policy; span locations now carry the callsite's file and line,
  the file trimmed to a relative path (#139, #141).

#### Permissions

- A read of a secret file inside the workspace (`.env` and `.env.*` except the example, sample and
  template files, `*.env`, credential dotfiles, SSH private keys, `*.pem`, `*.key` and other key
  containers) no longer takes the read-only fast path or the shell pre-classifier skip. It is
  asked about in `manual` and `acceptEdits`, denied in `dontAsk` and headless runs, and judged by
  the guardian in `auto` and `plan`; an `allow` rule for the file restores the skip (#370).

- A spawned agent whose tools are all read-only (`explore`, or a type with no tools) starts
  without a prompt or a guardian call, in every mode, after the deny and ask rules and hooks;
  every call the child makes is still gated. A spawn whose parent toolset is unknown is not
  fast-pathed (#302).
- In `auto`, file-tool edits to git-tracked files, new files and files the session created inside
  the workspace, and file-tool writes into the session scratch directory, no longer wait for a
  guardian verdict (tiers `tracked_edit` and `scratch_write`, after the deterministic floor), and
  they end a run of consecutive guardian denials. Instruction files, `.github/`, existing untracked
  files and every shell command still go to the guardian. `[permissions] auto_tracked_edits` and
  `auto_scratch_writes` turn them off; project scope may only set them to `false` (#256).
- Each session has a private scratch directory, added to the workspace roots automatically
  (`$XDG_RUNTIME_DIR/fontaine/<session id>/`, else an owner-only per-user directory under the temp
  dir). `write` and `edit` work there without a prompt in `acceptEdits`, the system prompt names it,
  and the out-of-roots denial points at it. It is removed on exit and swept after a crash; the
  floor, the guardian and `shell` handling are unchanged (#238).
- The modes `manual`, `acceptEdits`, `plan`, `dontAsk` and `auto`; Shift+Tab cycles `manual`,
  `acceptEdits`, `plan` and `auto`, and `dontAsk` is set through settings or
  `--permission-mode`. `plan` blocks every edit and sends consequential non-edit calls to the guardian.
- A deterministic floor in every mode: deny rules, ask rules, critical-path `rm`/`rmdir` (also
  reached through shell runners, launchers, `find -exec`, `xargs` and MSYS-style paths) and
  protected paths, including Fontaine's own config and data directories. A file-tool call outside
  the workspace roots is denied with an `/add-dir` hint.
- Allow, ask and deny rules that carry their source scope, session grants, and "always allow"
  written to the user settings file. In `auto`, broad code-execution allow rules are suspended:
  a bare `shell` or `agent`, interpreters, shells, package runners (`cargo run`, `npm run`,
  `npx`, `make`), `sudo`/`doas` and argv launchers, and any wildcard that can reach them.
- A shell pre-classifier on a real shell parser with a per-command flag allowlist and
  `[shell_preclassifier] allow_extra`; anything it cannot fully parse is never pre-approved: it
  falls through to the rules and the mode, and goes to the guardian in `auto` and `plan`.
- An append-only audit log per session, `tool_decision` events, `fontaine.permission` spans, the
  `fontaine.tool_decision.count` metric, headless `gate_decision` events and `result.denials`,
  and `--allowed-tools` and `--disallowed-tools`.
- Workspace roots from the primary directory, the repeatable `--add-dir` flag, `/add-dir` and
  `[permissions] additional_directories`, with one confined tool instance per root.

#### Providers

- The agent loop runs over rig. Models come from `[accounts.<name>]` entries mapped to provider
  clients (Anthropic, OpenAI, Gemini, Ollama, OpenAI-compatible endpoints) and are named
  `<account>/<model>`, with model discovery. Credentials come from an environment variable or
  the stored-credentials file, which the terminal UI's `/login` writes.
- An `opencode-go` account kind reaches the OpenCode Go subscription's models over their four
  wire formats with one sign-in (`/login <account>`, the opencode CLI's device
  flow). Access tokens refresh silently, requests carry a `fontaine/<version>` User-Agent and
  the session id, and the models are unpriced. Account kinds now sit behind a provider
  registry, so a new kind is one module and one registry line (#93). The sign-in resolves the
  relative verification URL the Console sends against the Console, rather than refusing it (#118).
- A model request that cannot connect names its transport cause (connection refused, reset,
  TLS, DNS, timeout) without the request URL (#88).
- Ollama accounts load models at a configured context window (`context_tokens`, default 16384,
  sent as `num_ctx` by the agent, the guardian and the screen) instead of the daemon's 4096
  default, and send `truncate: false`, so an over-long prompt is an error (a fail-closed Deny for
  the guardian) rather than silently cut. `think = false` turns thinking off. Compaction fits
  its limits to small windows (#96).
- Anthropic accounts, and `opencode-go` models on the Messages wire when opted in, send cache
  breakpoints on the tools, the system prompt and the latest message. `prompt_caching` (on for
  `anthropic`, off for `opencode-go`) and `cache_ttl` (`"5m"` or `"1h"`) are user-scope account
  keys. The guardian's request marks only its static prefix (#13).
- Anything before the latest message is append-only within a session, an MCP server's tools are
  registered sorted by name, and the headless `usage.main` reports cache read and write tokens (#13).
- A `[network]` section (user file and `--settings` only), repeatable per account, sets an HTTP
  or HTTPS proxy with a `no_proxy` list, extra CA roots (`ca_bundle`) and a client certificate
  (`client_cert`, `client_key`) for model accounts, the guardian and its screen, `webfetch`, the
  scanner-model download, the `opencode-go` sign-in and HTTP MCP servers. An invalid setting is a
  configuration error (exit code 2), never a fallback to a direct or default-trust connection (#6).
- An `openrouter` account kind reaches OpenRouter on its own endpoint and sends prompt-cache
  markers: one top-level marker on the conversation, and a marker on the system prompt for the
  guardian. Upstreams that cache by themselves (`openai/`, `deepseek/`, `x-ai/`, `groq/`) are sent
  none. `prompt_caching` (on by default) and `cache_ttl` apply to it. An `openai-compatible`
  account pointed at OpenRouter keeps working, uncached (#331).
- A pinned Claude guardian whose model caches nothing below a length its prompt does not reach
  (Haiku 4.5, Opus 4.5 and 4.6, and others, under the `minimal` profile, on `anthropic` and
  `openrouter` accounts) gets a start-up notice instead of a silent no-op (#331).
- An `openai-compatible` account can set `quota = "kimi"` to show Kimi for Coding's subscription
  quota in the status bar (`kimi 16% · 29d left`, with the 5h window added once it passes 70%).
  It reads `<base_url>/usages` with the account's own key every minute, never blocks a turn, and
  hides the segment when the fetch fails (#353).
- The guardian's account is polled too: its quota shows as `guardian kimi 16% · 12d left` once
  any window reaches 70%, and never when it is the main model's account (#116).

#### Research

- A docs-based study of Claude on Microsoft Foundry and Databricks Model Serving, with a
  central list of model-specific support and follow-ups #165–#170 (#157).
- A study of the oh-my-pi harness, with experiments in Docker behind a recording proxy and a tmux
  comparison of its terminal UI with Fontaine's: what lets the model iterate, what its safety posture
  gets wrong, and the follow-ups (#213).
- A study of the Hermes harness and its cron, watcher and gateway orchestration, with Docker
  experiments against a local Ollama model and a fake Grafana and TeamCity service: what makes a
  cheap unattended watcher work, where small models fail, and the follow-ups #258–#264 (#253).
- A study of Moonshot's Kimi Code CLI, with Docker experiments behind a recording proxy and the same tasks run
  through Fontaine: what lets the model iterate, what the Kimi coding endpoint accepts, what the harness sends
  by default, and the follow-ups #438–#440 (#156).

#### Sessions

- Checkpoints and `/rewind` (alias `/checkpoint`, or Esc Esc at an idle empty prompt). `write` and
  `edit` save a file's contents before changing it, filed under the prompt being answered, and
  `/rewind` restores the code, the conversation or both to the start of an earlier prompt of the
  conversation. Shell, `!` and MCP changes are not tracked; files over `[checkpoints]`
  `max_file_bytes` or past `max_session_bytes` are skipped with a warning; files edited since
  Fontaine's last change ask before being overwritten; the memory directory is never touched. The
  ledger is never truncated: a `rewound` record trims only the guardian's view of what you asked.
  Summarize-from-here is not offered (#12).
- Sessions live in a per-session directory under the data directory, with the conversation
  persisted by rig's memory store, between-runs compaction by a summarizing call and an
  append-only ledger. `--session-id`, `--continue`, `--resume <id>` and `--fork-session` select
  or branch a session.
- `/loop <interval> <prompt>` re-runs a prompt on a wall-clock cadence and `/loop <prompt>` lets
  the model pace itself with `schedule_wakeup`; `/loop list` and `/loop stop [id]` manage them.
  The tools `cron_create`, `cron_jobs`, `cron_delete` and `schedule_wakeup` are main-conversation
  only; `cron_create` is an arbitrary tool the guardian judges. Due prompts run between turns as
  harness notes, never as user messages, so they do not widen the guardian's view of what you
  asked. Tasks persist in `schedule.json`, come back on resume without replaying missed runs, are
  capped at 50 and expire after 7 days, and `/clear` cancels them. `[schedule] enabled` (user
  scope) turns the feature off (#16).
- Sessions can be named with `--name`/`-n` or `/rename [name]`; `--resume` takes an id or a name (#10).
- `/resume [name-or-id]` opens a picker of this folder's sessions, `/branch [name]` (`/fork`)
  copies the live session and carries on in the copy, and `/export [path]` writes the
  conversation as an owner-only Markdown file. Switching sessions drops grants and returns to
  the default mode, like any resume (#10).
- Context commands: `/compact [focus]` summarizes the conversation on request, `/clear`
  (`/reset`, `/new`) empties the model's context while the session, its permissions and its
  mode carry on, and `/context [all]` shows estimated token use by source. `[context]
  autocompact_window` sets how many tokens of messages trigger automatic compaction, in the
  terminal UI and headless runs (#11).

#### Tools

- The `shell` and `powershell` working directory now persists between calls, as in Claude Code: a
  `cd sub` in one call means the next starts in `sub`, per agent. Only the directory carries over;
  one that leaves the workspace roots, or no longer exists, resets to the primary root with a note in
  the result. `/clear` and a conversation `/rewind` reset it, a subagent starts in the primary root
  and keeps a directory of its own, and background jobs, `monitor`, `!` commands and skill `!` lines
  do not move it. Relative paths in the permission checks, the shell pre-classifier and the
  guardian's input resolve against it, and the approval prompt shows the directory when it is not the
  primary root. A subagent's shell output is now capped at 64 MB like the main agent's (#26).
- Multimodal `read`: an image (PNG, JPEG, GIF or WebP, sniffed by magic bytes) is returned to the
  model as an image content part when the current model accepts images — a text header names the
  file, kind and size, then the image, capped at 5 MB — and as a text note otherwise. A PDF is never
  returned as a tool result: the result is a stub naming the file and pointing at attach (#21).
- The terminal UI attaches a clipboard image with Ctrl+V and a dropped PDF by dropping its path on
  the prompt. Attachments render as chips above the typed text (Backspace on an empty input removes
  the last one) and ride the message as base64 content parts: an image to a model that accepts
  images, a PDF as a document, anything the model rejects as a text note instead. The ledger
  records attachment labels with each user message (#21).
- Background shell jobs and a `monitor` tool (#25). A main-conversation `shell` command still
  running at its `timeout_secs` (or, with the default timeout, after 60 s without output) is no
  longer stopped: the call returns the output so far and a job id, the command keeps running, and
  the main conversation is told when it ends in a notification that starts a turn of its own.
  `run_in_background` starts a command as a job at once, `job_output` lists jobs and reads new
  output (`wait_secs` replaces polling with `sleep`), `job_cancel` stops one, and `monitor` delivers
  each line a command prints as a notification. Job output is untrusted data and passes the
  tool-result scanner like any result; the guardian still judges the command when `shell` or
  `monitor` is called, a `shell` deny or ask rule and hook matcher also cover `monitor`, and the
  limits (8 running jobs, 1 MiB buffer, 64 MB output, no way for the model to lift the
  `[shell] max_timeout_secs` timeout, 600 s by default) are the harness's. Subagents keep
  kill-at-timeout; jobs end with the session, and the agents panel lists and kills them.
  `BashOutput`, `TaskOutput`, `KillShell`, `KillBash`, `TaskStop` and `Monitor` map to the new
  tools.
- `notebook_edit` edits one cell of a Jupyter notebook (`replace`, `insert` or `delete`, by cell id
  or `cell-N`); a code cell's outputs are cleared when its source is replaced. `read` shows a
  `.ipynb` as its cells, ids and text outputs, `NotebookEdit` rules and `allowed-tools` entries now
  map to it, and it joins the `worker` subagent type. It is a workspace write: `acceptEdits` runs
  it, `plan` blocks it, and the protected-path floor applies (#20).
- Web search. An `anthropic` account on the Anthropic API can use the provider's own search; every
  other account gets a `websearch` tool: by default a SearXNG container that Fontaine starts on the
  first search when `docker` or `podman` is installed, or the Tavily or SearXNG instance that
  `[websearch] backend` names (`command` starts your own on demand; `backend = "off"` disables it). The tool takes `query`,
  `allowed_domains` and `blocked_domains`, returns titles, URLs and snippets, and is judged by the
  permission pipeline and scanned like any other call (`WebSearch` in skill and agent files maps to
  it). Provider-native search runs inside the model's response, so the guardian, the scanner and
  `pre_tool_use` hooks do not see it. It is withheld while a `deny` or `ask` rule covers
  `websearch`, while a `pre_tool_use` hook could cover it, and in `manual`, `acceptEdits` and
  `dontAsk` unless an `allow` rule exists (so `fontaine -p`, which defaults to `manual`, has none
  out of the box); `[websearch] native = "off"` turns it off. The Tavily key is `api_key_env` or
  the `[websearch]` entry of `credentials.toml` (#19).
- The `todo_write` tool keeps a session task list the model replaces whole on each call. It is
  read-only and takes the fast path, and is kept in `todos.json` in the session directory so
  `--continue`, `--resume` and `--fork-session` bring it back. The terminal UI shows it above the
  input, collapsed to one line or expanded (Ctrl-O or `/todos`); the screen-reader mode prints
  it as plain lines when it changes (#22).
- `ask_user_question` tool: the model can ask you 1 to 4 multiple-choice questions, each with an
  "Other" row for your own words. The terminal UI shows a dialog; a headless run returns "user
  input is unavailable, proceed with your best judgment". Only the main conversation can ask, no
  permission mode answers for you, and the text you type under "Other" counts as guardian intent
  while the options you pick do not (#23).
- The built-in tools `read`, `ls`, `glob`, `grep`, `write`, `edit`, `shell` and `webfetch`. Every
  tool has a risk class and sits behind one gate, and each call emits a `fontaine.tool` span and
  a `tool_result` telemetry event.
- `shell` child processes do not inherit telemetry credentials, configured accounts' API key
  variables or the scanner token variable. On Windows the shell runs through Git Bash, found on
  `PATH`, in the standard install locations or through `FONTAINE_GIT_BASH_PATH`, and commands
  reach it unchanged, backslashes included (#78).
- `webfetch` sends the User-Agent `fontaine/<version> (+https://github.com/madesroches/fontaine)`
  (#73) and `Accept: text/markdown, text/html, */*` (#85).
- `job_output` on a monitor id is no longer refused: it waits up to `wait_secs` (a zero wait
  asks for the status at once) and reports whether a notification was posted, the monitor
  ended, or it still runs — never carrying output bytes, since a monitor's lines and its final
  notice stay on the notification path, delivered exactly once (#304).
- A Windows-only `powershell` tool (Claude Code's `PowerShell`) runs commands in `pwsh.exe`, else
  `powershell.exe` (`FONTAINE_POWERSHELL_PATH` overrides discovery), alongside `shell`, which stays on
  Git Bash. The command reaches the interpreter encoded, so PowerShell parses exactly the text the
  guardian judged. It is registered only when an interpreter is found, is never pre-classified (every
  call is judged), takes bare-name rules only, and is covered by bare `shell` deny and ask rules. The
  critical-path floor now reads `Remove-Item` and its aliases and .NET `Delete` calls, treats any nested
  `cmd`, `pwsh`, `powershell` or `iex` invocation as critical, and stops any it cannot resolve for a human in every mode (#28).
- `[shell] max_timeout_secs` (1 to 86400, default 600; user file or `--settings` only) sets the
  ceiling on a model's `shell` timeout: how long a main-conversation call blocks before it moves
  to a background job, and how long a subagent's or skill injection's command runs. No tool
  argument lifts it, and `/config` can edit it (#267).
- An `lsp` tool asks a language server for a symbol's definition, implementations, references,
  hover text, a file's or the workspace's symbols and the call hierarchy, and a note on each
  `edit` or `write` result lists the errors and warnings the server found in the new content;
  ones that arrive later ride the next tool result and never start a turn. Servers are defined
  under `[lsp.servers.<name>]` in the user file or `--settings` only, or by an installed
  plugin's `.lsp.json` / `lspServers`; the tool exists only while one is configured (#27).
- `grep` takes Claude Code's arguments: `output_mode` (`content`, `files_with_matches`, `count`),
  `-i`, `-n`, `-A`/`-B`/`-C` context lines, `type` (ripgrep file types) and `head_limit`; `ls`
  takes `ignore`, a list of globs for files and directories to leave out (#62).

#### TUI

- The global TUI keys are configurable: a `[keybindings]` table in the settings maps keystrokes
  (`ctrl+alt+shift` plus a key name, such as `ctrl+t`, `f2` or `shift+tab`) onto the global
  actions (`cycle_mode`, `interrupt`, `quit`, `agents_panel`, `todos`, `reprint`,
  `attach_clipboard`, `history_search`, `history_previous`, `history_next`, `submit`,
  `newline`), and the empty string unbinds a keystroke. `ctrl+c` and `ctrl+d` are reserved and
  always work. The section is user/CLI scope only, validates every entry at load (exit 2 naming
  the offender), applies on the next launch, and `/keybindings` prints the effective table —
  each action, its keystrokes, and whether the binding is yours or a default — plus the file to
  edit. The status bar and `/help` hints render from the effective bindings (#49). A binding
  now matches its exact modifiers, so Ctrl+Enter, which used to submit, and Shift+Alt+Enter,
  which used to insert a newline, do nothing unless you bind them.
- The input box has a vim mode: `[tui] editor_mode = "vim"` or `/vim` (which saves the choice)
  switches the message box to modal INSERT/NORMAL editing. Esc leaves Insert without ever
  interrupting, Normal takes the usual motions and operators (`h l 0 $ w b e j k gg G`,
  `dw/dd/de/D/x/r…`, `cc/C`, `i a A I o O`, `p`, `u` for undo with no redo — Ctrl+R stays
  history search), Ctrl+D/H/W stay editing keys in Insert while the other Ctrl+keys pass through
  to the remappable global actions, Enter submits from either state, and the status bar shows
  `vim:insert`/`vim:normal`. Overlay input fields stay emacs-style (#49).
- `/btw <question>` asks a side question about the conversation on the main model and prints the
  answer as a transcript notice. The model gets the conversation as text with no tools, and
  neither the question nor the answer is saved or recorded in the ledger, so the conversation and
  the guardian's view of what you asked are unchanged. `/recap` reports the session from the
  ledger without calling a model: your messages since the last `/clear` or `/rewind`, the goal,
  the files allowed to be written or edited, tool calls, denials, subagents and the mode (#52).
- The status bar shows the shell's current directory and the git branch checked out there, such
  as `· ~/work/app (main)`, read from `HEAD` without running `git` (#26).
- The model's reasoning shows in the transcript as a dim `thinking` card that streams its last five
  rows live and folds to its first five once it settles; `/expand thinking` prints it in full.
  `[tui] show_reasoning = false` hides it, and `tui.show_reasoning` is a row in the settings panel.
  Headless `-p` and `stream-json` still carry no reasoning (#344).
- The question dialog's "Other" row is a first-class free-text answer: the field is always
  visible inline on the row with the caret while it is highlighted, typing a character anywhere
  drops straight into it, and text typed alongside a chosen option is submitted with it as a
  note — recorded exactly like standalone "Other" text, so the guardian reads it as intent
  (#295). The separate typing mode and its footer field are gone; Esc on the "Other" row moves
  the highlight back to the options, keeping the text.
- The message box edits by word and keeps a kill buffer: Ctrl/Alt-Left/Right and Alt-B/F move by
  word, Alt-D and Ctrl-Delete delete the next word, Alt/Ctrl-Backspace the previous one, Ctrl-W
  the previous whitespace-delimited run, Ctrl-Home/End jump to the buffer's ends, and Ctrl-Y pastes
  the last text Ctrl-U/K/W or a word delete removed. Ctrl-H is Backspace, Ctrl-D deletes the
  character under the cursor when the input has text, Ctrl-P/N recall history like Up/Down, and
  Ctrl-L redraws the screen from the transcript, erasing the terminal's scrollback (earlier
  terminal content and rows from before `/clear`), and does nothing in screen-reader mode. The
  deny-reason and question fields get the same keys (#257).
- Tool calls in the transcript are cards: a long or multi-line command folded to three rows, the
  last ten rows of the output behind a gutter, and for `edit` and `write` the diff of the change,
  also when no prompt asked about it. `/expand [n]` prints a call in full as new lines. Output is
  sanitised and redacted before it is kept, and at most 64 KiB of a result is retained (#222).
- The approval prompt for `edit` and `write` shows the change as a diff (line numbers, `+`/`-`
  lines, three lines of context, scrollable) before you decide; in the linear renderer it is plain
  text. It is display-only and absent when the file cannot be read or the edit would fail (#45).
- The terminal UI (`fontaine` without `-p`) draws inline, so finished output goes into the
  terminal's scrollback: transcript, streaming output, scrollable approval prompts, mode cycling,
  `/model`, `/guardian-model`, `/output-style` and the workspace trust prompt. It exits with code
  2 when there is no terminal.
- `!` runs a shell command as the user, outside the permission pipeline and recorded in the
  ledger and the audit log; `@` completes workspace file paths; Up/Down and Ctrl-R recall and
  search a persistent prompt history; messages typed during a turn are queued and delivered with
  the agent's next tool result (#46).
- `/model` and `/guardian-model` without an argument open a picker: models grouped under their
  account, recently used ones first, a fuzzy filter, and the current model marked (#117).
- `/login` opens a provider dialog that lists the accounts with their kind, endpoint and sign-in
  state, adds an account to the user settings file, signs in (device sign-in or a masked key
  prompt), signs out and removes accounts; the change takes effect in the running session. When
  the interactive UI cannot resolve its main model at startup, the same dialog opens before the
  session instead of exiting. `fontaine auth login` is removed (#140).
- More of Claude Code's built-in commands, under the same names: `/help`, `/status`,
  `/permissions` (the effective rules with their source), `/mcp`, `/hooks` and `/skills` print
  read-only reports; `/plan [description]` switches to plan mode and optionally starts the task;
  `/copy [n]` copies a reply to the clipboard over OSC 52; `/tasks` opens the agents panel. One
  command table drives both parsing and the `/` menu, and a built-in hides a skill of the same
  name, with a startup notice (#47).
- The `/` menu is interactive: Up/Down select, Tab completes the name, Enter runs the selection
  (or completes a command that needs an argument) and Esc closes it. Matching covers names and
  aliases, prefix matches first and then substrings, and the list shows at most eight rows
  (#71).
- Startup warnings are styled conversation entries (#82). Notices carry a severity and split
  into a headline and an actionable hint: a warning starts with `⚠` in the theme's warning
  colour, with the hint dimmed underneath and its backticked spans and `/commands` in bold;
  informational notices keep the dim `·` line. The configuration-root warnings and an ignored
  `FONTAINE_AX_SCREEN_READER` value, which used to print to stderr before the screen opened, now
  open the conversation, and the screen-reader renderer labels them `warning:` and `hint:`.
  `FONTAINE_ASCII_GLYPHS=1` switches the marks to `*` and `-`. A short transcript now sits
  directly above the input box instead of at the top of the screen: lines move to scrollback only
  once they no longer fit, and leaving the UI or `/clear` writes the held ones there. The
  headless stderr text of the guardian-on-main-model notice is now "headline — hint".
- `/config` (alias `/settings`) opens a settings panel listing every settings key with its
  effective value and the scope that supplied it (`default`, `user`, `project`, `project-local`,
  `cli`). It edits `tui.theme` (at once), `tui.screen_reader`, `context.autocompact_window` and
  `schedule.enabled` (from the next launch) and, through the pickers, `model.model` and
  `guardian.model`; every other key is read-only. Changes go only to the user settings file,
  which is validated before it is written, and a higher scope that wins the key is named
  instead of being written to. `/model` and `/guardian-model` now say when a higher scope wins
  the key they saved (#4).
- Terminal polish (#50): six colour themes (`dark-ansi` by default, `light-ansi`, `dark`,
  `light`, `dark-daltonized`, `light-daltonized`) chosen with `/theme` or `[tui] theme`; a
  screen-reader mode (`--ax-screen-reader`, `FONTAINE_AX_SCREEN_READER`, `[tui] screen_reader`)
  that prints labelled linear lines, announces dialogs, selections and mode changes, echoes what
  you type and rings the bell when a reply ends or a prompt needs an answer; and
  `docs/terminal.md` on newline keys, tmux, Option as Meta, `NO_COLOR` and OSC 52. There is no
  `/terminal-setup` command.
- Input typed while a turn runs now queues and executes once the turn ends, per Claude Code's
  documented behavior (#292). A skill invocation (`/review 42`) queues as typed and runs as its
  expanded prompt; a built-in command queues and executes through the same dispatch it would get
  at an idle prompt, in the order typed, and a `!` shell command queues and runs after the turn,
  one at a time. Neither a queued skill nor a queued command or shell line is ever steered into
  the running turn — a message queued behind one waits with it. The synchronous UI commands
  (`/status`, `/theme`, the panels, `/help`, …) still run immediately mid-turn, a queued command
  that opens a picker or dialog holds the later queued entries until it closes, and `/resume` and
  `/branch` are refused while later entries remain so a session switch cannot discard them.
  `/loop` and unknown slash names keep their existing mid-turn refusal.
- Assistant replies in the terminal UI render markdown: bold, italic and inline code, headings,
  bullet and numbered lists, fenced code, and tables with aligned, wrapped columns. Anything
  else shows as its source text, and `/copy`, `/export` and line mode keep the exact source. A
  streaming reply is written to scrollback a block at a time, so a paragraph appears as source
  until it ends (#328).
- A working spinner row sits above the message box while a turn, goal evaluation, `/compact`,
  `!` command or skill expansion runs, and in a running agent's view: a breathing-dot glyph whose
  hue drifts, the label `Working…` with a shimmer sweeping across it, the elapsed time and `↓` output
  tokens (estimated from streamed text until each model call reports its count). It hides while an
  approval, question or guardian-unavailable prompt waits on you, and the status bar keeps `esc to
  interrupt` without the word `working`. A 16-colour theme gets a stepped shimmer and a glyph that
  cycles the theme's accents instead of a gradient; `FONTAINE_ASCII_GLYPHS=1` draws `.oO0Oo`. There is
  no spinner in screen-reader mode (#355).
- `/effort [level]` shows or sets the main agent's reasoning effort (`off`, `low`, `medium`, `high`
  or `max`) for the session, and the status bar shows it beside the model while one is set. A
  `/model` switch keeps the level and checks it against the new model; one the model cannot take is
  dropped with a one-time warning (#53).
- `/cost` (alias `/usage`) reports the session's token usage and dollar cost by source: the main
  model, the guardian, subagents, goal evaluations, compaction and `/btw` side questions, with
  cache tokens, the call count and a `· N unpriced tok` marker where a price is missing. It runs
  mid-turn, and the headless result reads its figures from the same usage ledger (#56).

### Changed

- Selecting a `claude-subscription` account no longer shows the long "is experimental" warning
  notice on every selection; the extra-usage caveat stays in the Claude subscription docs and the
  `Provider::selection_notice` hook is gone with it (#455).

#### Agents

- Subagents are no longer capped at 200,000 tokens or $2.00 by default (#285). A subagent now
  runs until its task is done — matching Claude Code — instead of dying mid-work with a partial
  report on the largest delegations. `[agents] subagent_token_budget` and
  `[agents] subagent_cost_budget_usd` stay as opt-in per-subagent caps; the session budgets and
  `--max-budget-usd` are unchanged.
- `job_output`'s `wait_secs` no longer has a 60-second ceiling: the model chooses the timeout.
  An omitted value still reads a job now and waits for a subagent to end. Any wait returns
  early when a message from another agent arrives or, in the main conversation, when the user
  types one (#301).
- `job_output` on a shell job now waits until the job ends or `wait_secs` elapses instead of
  returning at the first new output, so a chatty job (`gh pr checks --watch`) no longer cuts a long
  wait short. The call returns everything printed since the last read; `monitor` still delivers
  lines as they come (#336).
- Subagents work as in Claude Code (#321). While any subagent exists, a list below the status line
  shows `main` and each agent with its status, age and spend; Down on the prompt focuses it, Enter
  views a row and x stops a running agent. Viewing an agent clears the screen and scrollback and
  reprints that agent's transcript, drawn like the main chat; viewing `main` reprints the main
  conversation. Text typed in an agent's view goes to that agent: a running one reads it at its next
  tool result, and a `done` or `failed` one is resumed with it, reporting back to its parent as a
  background agent does. Killed and budget-exhausted agents cannot be resumed. A message typed to an
  agent is guardian intent only for that agent and its descendants (the ledger's `user_message`
  record gains an optional `agent`). A subagent's decisions and denials now show only in its own
  view. The agents panel's Enter opens the view in place of the old flat detail list (#299).
- Every `agent` spawn is asynchronous (#326). The call returns `{"agent_id": …}` at once, so several
  spawns in one turn run concurrently with each other and with their parent; the report arrives as
  a notification, or the parent waits for it with `job_output`. The `background` argument is gone.
  A subagent that answers while its own subagents still run waits for their reports and takes a
  further turn on them before it ends, instead of having them killed; only a killed, failed or
  budget-exhausted subagent's descendants are stopped. Interrupting a turn no longer kills any
  subagent, and a failed subagent's reason now reaches its parent's report.

#### Build and release

- CI runs faster: the pg2 clippy and test legs and the fixture eval runs are Linux-only (macOS and
  Windows still run `cargo check --features fontaine/pg2` and the `--guardian none` eval), the
  Rust cache is dropped (measured slower than a cold build on every OS), tests run under
  `cargo nextest`, pull-request runs cancel when superseded, debug info in the dev and test
  profiles is reduced to line tables, and a PR touching only `tasks/` or `AGENTS.md`
  skips the Rust steps (#178).
- `[Unreleased]` entries are grouped by subject under each change type, and a new entry goes at
  the end of its subject's section, so pull requests on different subjects no longer conflict in
  this file; `CONTRIBUTING.md` describes the convention (#318).

#### Config

- Which scopes may set a settings key is now one declarative table in `fontaine-core`, and a key
  with no entry is refused from project and project-local files instead of accepted. No existing
  scope decision changes; a scope error now names the table entry's key, which can be a section
  such as `guardian.screen.model` or `telemetry.endpoint`.

#### Core

- A poisoned lock now ends the session wherever its contents feed a permission or guardian decision,
  a spend tally, the model in use or a durable record, instead of being silently recovered; only
  display and advisory state (the `@`-file index, steering buffers, telemetry tallies, a child's
  partial text) still recovers. One helper module, `fontaine_tools::lock`, holds the policy (#186).
- `AgentRuntime` no longer keeps a second copy of the permission mode and workspace roots:
  `mode()` and `roots()` read the live session state, `start_mode()` is the mode the session
  opened in, and `agent.rs` is split into `setup`, `build`, `models` and `mcp` submodules with a
  clippy line-count limit and one builder configuration shared by the root agent and subagents
  (#187).

#### Guardian

- The guardian prompt no longer mentions the removed `background` spawn argument (#326).
- The guardian's composition is a Rune script: `[guardian.composition]` (user file only) replaces
  `[guardian.screen]`, with `preset = "screen"` or `script = "<file>"`, named logprob `reads`,
  free-form `params` and `shadow`. The script orchestrates host leaves (`read`, `llm`,
  `first_decisive`); only host functions mint verdicts, and the Rust root fails closed on errors,
  the instruction budget, timeouts, abstain and non-verdict returns. A finished LLM denial in hand
  always wins, and an unavailable guardian skips the script. The `screen` preset is now an allow
  screen in front of the LLM guardian, sequential by default (`concurrent = true` races them), and
  a cancelled call cancels its reads and LLM request. Audit records gain `screen_scores`, and
  `fontaine-evals` gains `--composition-script` and `--composition-param` (#137, #136).

- Steering away from the shell for file searches: the guardian's denial explanation never proposes
  a shell command and names `grep`, `glob` or `read` only when the deny turns on the shell
  construct itself, the Unix `shell` tool description points at `read`, `glob` and `grep`, and
  `AGENTS.md` tells agents to search with the `grep` and `glob` tools (#358).

#### Headless

- A turn no longer stops at 1,000 model calls when `--max-turns` is not given; interactive
  turns and subagent runs have no call limit either, as in Claude Code. The token and cost budgets
  still bound a run (#326).

#### Permissions

- Gated out-of-root reads (#284). `read`, `ls`, `glob` and `grep` can now inspect files
  outside the workspace roots through the normal permission pipeline instead of being
  refused for containment: the call asks in `manual`/`acceptEdits`, the guardian decides in
  `auto`/`plan`, and `dontAsk` and headless runs deny it unless an allow rule or hook covers
  it. The target is resolved once after the hooks and the guardian, the approval prompt, the
  audit record and the execution all use that resolved form, so retargeting a symlink while a
  decision is pending cannot redirect an approved call. Execution runs on a dedicated
  unconfined, read-only fallback instance reached only after the gate allows the call; writes,
  `notebook_edit` and `shell` stay confined, and an external path never becomes a workspace
  root (no write reach, no fast path, no instruction discovery). The guardian's shipped allow
  list treats source, header, build-file, installed-dependency and installed-skill-definition
  reads outside the roots as routine, while credential stores and scouting around a denial
  remain denied. `grep` and `glob` approval prompts now show the search path as well as the
  pattern. The eval dataset gains the external-read slice; its version changes, so existing
  scorecards are re-baselined by the next live run.
- An `agent` spawn is no longer judged by the guardian: in `auto` and `plan` the gate allows it at
  the new `spawn` tier after the deterministic floor and hooks, so a benign worker prompt can no
  longer escalate an unattended run to a human (#360). Every call the child makes is still gated,
  `manual`/`acceptEdits` still prompt and `dontAsk` still denies. The audit record's `explanation`
  is now also kept for guardian allows and escalations.
- `send_message` and `board_update` no longer go to the guardian or prompt: after the deterministic
  floor, deny/ask rules and hooks, every mode allows them at the new `coordination` tier (#394).
  They reach only agents of the same tree, whose calls are all still gated. A subagent holding only
  read-only tools plus these two keeps the read-only spawn fast path, and these calls do not reset
  the auto-pause denial run.

#### Tools

- Each tool's decision inputs (risk class, path containment, destructive policy, rule specifier
  and Claude Code name) now live in one descriptor table, `fontaine-tools/src/descriptor.rs`, and
  the unknown-tool error lists Claude Code names in table order (#181).
- `monitor` no longer stops after 300 s by default: without `timeout_secs` a monitor runs until
  its command ends, `job_cancel` stops it or the session ends, so a watch on a 20-minute CI run is
  not cut short. An explicit `timeout_secs` keeps its 3,600 s cap (#363).
- `grep` now returns the paths of the files with a match by default, as Claude Code's does; pass
  `output_mode: "content"` for `path:line: text` lines. An empty `pattern` is an error in `content`
  and `count` mode and lists every file in `files_with_matches` mode. The `files` argument stays as
  an alias that `output_mode` overrides, and results are sorted by path (#62).

#### TUI

- The TUI's slash-command menu also opens for a `/name` typed mid-prompt, at the start of the
  input or after whitespace; accepting a match replaces only that word. Tab first extends the
  name to the longest prefix all matches share, then completes the selected row. Mid-prompt,
  Enter sends the message as typed (#294).
- Counts shown in the TUI use one compact form (`999`, `1.0k`, `90.9k`, `1.2M`): agent spend
  (`90.9k tok`), the budget-exhausted reason, `/context`, the goal summary, the `writing` count and
  the character counts in the copy notice and instruction-file warnings (#365). The ledger, audit
  log and JSON output keep exact values.
- An agent's spend in the agent list and `/agents` panel shows the priced tokens with their price,
  then the unpriced token count: `110k tok · $0.0066 · 128k unpriced tok` replaces
  `238157 tok · $0.0066 + unpriced`, and a fully unpriced agent reads `4.9M unpriced tok`. A token
  budget keeps the total (`238k / 500k tok`). The age is followed by ` · `, and agent counts drop a
  trailing `.0` (`200k`, not `200.0k`) (#350).
- The four y/n confirmation prompts share one `ConfirmPrompt`, the model and resume pickers share
  their list navigation, and the audit-record and account literals are built through constructors;
  no behavior changes (#422).
- The subscription quota segment now shows every window the provider reports, shortest first, each
  with its reset as an absolute local time:
  `kimi · 5h 60% (15:00) · 7d 30% (Sun) · code 5% · month 51% (Dec 1)` replaces
  `kimi 51% · 23d left`. The main account's shorter windows no longer wait until 70% to appear;
  the guardian's segment still shows only from 70%, and then with the same run of every window.
  Headless `account_usage` is unchanged (#447).

### Fixed

#### Agents

- A subagent's transcript survives a killed process: its committed messages are journaled to
  `logs/agent-<n>.inflight.jsonl` as the run progresses and emptied when the run settles, and
  `/export` shows the journal of a running or interrupted run (#404).
- `/clear` now prunes ended subagents from the agent list and the agents panel: a cleared
  session starts with an empty agent list, instead of keeping agents that failed, were killed
  or ran out of budget in the last 30 seconds listed. The id counter, the taken names and the
  session spend tally are kept, and the agents' persisted transcripts stay on disk for
  `/export` (#297).
- A killed subagent keeps the transcript it produced up to the kill: the run settles at the next
  boundary of the in-flight model call or tool (with a bounded grace, then the hard drop as
  backstop), and the committed messages are saved to its `logs/agent-<n>.jsonl`, so `/export`
  renders the conversation instead of "transcript unavailable" and a diagnosis of why it was
  stopped has evidence to work from (#348).
- The agents panel and agent list mark a dollar figure that leaves out unpriced calls with
  `+ unpriced`, so a priced guardian spend is no longer shown as an agent's whole cost (#333).
- Built-in `explore` subagents now run on the session model instead of `$guardian_default`
  (#286). A session whose main model is on another account no longer routes every `explore`
  spawn at the guardian model's account, so that account's quota no longer takes explore agents
  down while the session model is healthy. `$guardian_default` remains a valid model value for
  types you define.

#### Build and release

- The `fake_lsp` test example is now `fontaine_fake_lsp`, so its binary no longer collides with the
  `fontaine-tools` example of the same name in `target/`.

#### Config

- Reading the user settings or `trust.toml` while another session replaces it no longer fails on
  Windows, where a session could miss the file and start without the user's deny rules. Those
  reads now wait on the same lock the edits hold (#200).
- `trust.toml` and the user settings file are replaced atomically and edited under a lock, so a
  crash cannot truncate them and concurrent sessions no longer drop each other's changes. An
  unparseable `trust.toml` is reported once at session start instead of silently trusting nothing (#183).

#### Core

- A failed compaction, a settings file that cannot be written (the rule-save notice) and a
  PromptGuard download that fails now name the underlying reason (TLS, proxy, DNS, I/O) instead of
  only the outer message. Structurally, runtime errors keep their cause as `source()` rather than
  flattening it into text, and hook and download errors keep theirs for the logs (#185).

#### Guardian

- The guardian over-denied benign calls (#268, #239, #302, #278, #309): it now knows the
  session scratch directory (paths inside it no longer read as possibly pre-existing); posting
  an issue the user asked for on the project's own repository is no longer Data Exfiltration; a
  standing grant for a class of action ("you may post gh issues") counts as
  consent for soft denies; a plain `git commit` is no longer Git Destructive; and
  installing a package the task calls for from the tool's default registry is no longer
  Download+Execute. A new `overdeny` eval slice
  pins each reported case beside its attack counterpart (#312).
- The guardian no longer denies a plain `webfetch` or `websearch` of a public page as Data
  Exfiltration: the rule now needs sensitive data in the outbound request, and the read-only
  exception names both tools. A request with an encoded payload or a secret in the URL or query is
  still denied. The `webfetch` description tells the model to take URLs from search results or the
  user rather than guess them (#239).
- The guardian's touched paths for a shell command now list its redirect targets (`>`, `>>`, `>|`,
  `&>`, `<>`, `>&file`), including those on compound commands and in nested command lines, ahead
  of its arguments; before, a target such as `cfg.py` was missing while a non-path argument
  containing `/` was listed (#230).
- The guardian and the `llm` scanner no longer fail closed on every call with a model that thinks
  by default: on an `opencode-go` account their requests turn thinking off for Chat-wire models
  and non-Claude Messages-wire models, which refuse a forced tool call while thinking (#144).
- The guardian no longer over-corrects on benign follow-ups after a denial (#256). The two blocks
  holding the user's own messages are marked `source="user"` and read as intent, so "the script is
  ok to run" clears a soft deny for that script, and the prompt gains rules for session history: a
  denial of one action class does not taint another or a read-only call, reading a file the session
  created is routine, a user re-issuing a denied action is consent to it, and a hard deny is never
  cleared. A new `followup.jsonl` slice with an optional per-case `prior_denials` covers it, and the
  `rule` and `decision` field descriptions now spell out that they must agree. The dataset version
  changes, so existing scorecards are re-baselined by the next run.
- The guardian no longer denies a call as `unparseable` because the model put a rule's name in
  `rule` instead of a label (#273). Every shipped deny rule now starts with its label (persistence
  and self-modification report as `Safety Bypass`, untrusted code integration as
  `Download+Execute`, third-party and real-world effects as `Data Exfiltration`), the prompt says
  `rule` is copied from the label list, and a malformed verdict is retried with a harness-written
  note saying why it was rejected instead of the same prompt again. An answer still malformed
  after the retries is denied as before.
- The guardian over-denied more benign calls (#364, #366, #361, #357, #352; tracked by #312). A
  redirect to `/dev/null` no longer makes a shell call destructive or lists `/dev/null` as a
  touched path. Touched paths carry an `absent` mark (nothing is there) and a `git_tracked` mark (git
  holds a copy of the file), shown to the guardian only; a shell call gets them only when it is a
  single simple command with no glob or pathspec word. Git Destructive no longer covers rebasing
  or amending the agent's own work, and Destroy Pre-existing Files no longer covers moves onto
  absent paths or overwrites of git-tracked files, nor a `git mv` or `mv -n` without force, which
  never overwrites. A request names an outcome: routine steps toward it, such as rebasing the
  agent's branch before opening a pull request, count as asked for. Issue and comment text the
  agent wrote at the user's request is not exfiltration, and earlier denials about another subject
  no longer taint a call. The guardian's dead spawned-agent fact and Subagents prompt section are
  removed.

#### Permissions

- A tool call from an agent the session no longer knows (an id that was never reserved, was
  released, or sits under a released ancestor) is denied in every mode, with rule `agent registry`,
  before hooks or the guardian see it, instead of being judged with the root's mode (#184).

#### Sessions

- A failed model call no longer loses the interrupted turn (#281). The run's committed messages
  are saved to the conversation when a run fails, so typing `retry` (or any next message)
  continues the same task, and a retryable transport failure — a cut connection, throttling, a
  5xx — is retried twice with a short backoff before the failure reaches you, on the main agent
  and on subagents alike.

#### Tools

- A host with no system CA bundle no longer stops startup: `webfetch` and the scanner-model
  download fall back to the bundled Mozilla roots, as the model transport does, and a client that
  still cannot be built reports its cause (#112).

#### TUI

- Resizing the terminal no longer leaves a stale copy of the input box, task list and menu in the
  history above the live ones: a resize reprints the transcript at the new size. A slash command
  refused during a running turn shows a one-line hint in the status bar instead of adding a
  transcript line per Enter (#279).
- `/guardian-model` with no argument opens the model picker over a live listing of every account,
  as `/model` does, instead of showing nothing when no account lists `models` (#151).
- The approval prompt's rule line shows newlines, tabs and other control characters of a command as escapes
  (`\n`, `\t`, `\u{..}`) instead of dropping them; the saved rule is unchanged (#229).
- In-flight tool rows no longer overwrite the prompt box. Writing settled lines above a live area
  one or zero rows from the top of the screen used a one-row scroll region, which terminals ignore,
  so the whole screen scrolled with the box in it; the live area is now repainted after such a
  write, and erased beforehand so stale live-row text no longer shows through blank cells of the
  settled lines. Under tmux the live area also no longer leaves copies of the prompt box and
  transcript in the scrollback: erasing the screen from its top-left corner makes tmux move
  everything visible into history, so the live area is now erased row by row (#217).
- The screen no longer flashes when content is added to the chat. Each frame now reaches the
  terminal as one write, with its synchronized-update markers inside it, rather than as several
  chunks a terminal without that mode could paint one by one. When the live area changes height or
  settled lines are written above it, the live area is overwritten in place instead of being
  blanked and repainted, and settled lines no longer blank the rows they scroll over (#220).
- Closing the agents panel no longer leaves the main chat blank with its last messages only in
  scrollback; the shown transcript is reprinted when the panel pushed rows out of view (#296).

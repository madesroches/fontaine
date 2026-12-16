# SDK Helper Deduplication Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/943

## Overview

`fontaine-sdk` has several small helpers written out more than once, and some copies have
already drifted apart. This plan replaces each group with one shared helper, or makes a
deliberate difference explicit:

- isolated, strict `gix` discovery
- SHA-256 to hex
- canonical JSON for digests
- the pre-classifier's two flag parsers
- the three hand-drained `take_warning()` slots
- two `parse_version`s
- provider connect boilerplate
- twelve file-tool constructors
- `#[allow(dead_code)]` on RAII guards
- the hand-copied descriptor table test
- the copied rig list in `cache_wire.rs`

Every persisted digest stays byte-identical, so no stored approval, checkpoint, memory key or
audit record changes. Nothing user-visible changes except one improvement: scheduler warnings
now reach the TUI as warnings, through `Approver::warn`, so they are also kept for bug reports.

## Current State

Every item from the issue was checked against the current tree (branch
`943-sdk-deduplicate-gix-discovery-digests-canonical-json`). None is fixed yet. Line numbers
below are current.

### 1. Isolated, strict gix discovery (security-relevant)

`gix::open::Options::isolated().strict_config(true)` followed by
`gix::discover_opts(dir, upwards::Options::default(), options)` is open-coded at:

- `core/git_fast_path.rs:74-79` (`open_repo`)
- `core/ledger.rs:1036-1039` (`open_repo`)
- `core/project_env/sample.rs:44-45` (`tracked_paths`)
- `core/trust.rs:226-237` (`open_options()` + `discover`). This is the only copy that says why.

Sites that differ:

- `core/git_head.rs:25`: `isolated()` without `strict_config`. It is used only by the TUI
  status line (`fontaine-tui/src/app.rs:954`) to find `HEAD` for the branch label. There is no
  comment explaining why.
- `core/trust.rs:495` (`hooks_path`): `Options::default().strict_config(true)`, which is not
  isolated. This is deliberate and documented in the doc comment: git reads `core.hooksPath`
  from system and user config, so Fontaine must too.
- `core/trust.rs:536` (`hooks_installed`): the same non-isolated options, used to find
  `common_dir()/hooks`. There is no comment. It must agree with `hooks_path`, which it falls
  back from.

### 2. Two canonical-JSON rules feed digests (security-relevant)

- `core/plugins.rs:2033` `canonical_json`: object keys are sorted by Rust `String` order
  (UTF-8 bytes), and every scalar is rendered with `serde_json`'s `Value::to_string`. It feeds
  `approval_fingerprint` (`plugins.rs:2126`) three times: definition files, manifest
  `hooks`/`mcpServers`/`lspServers` values, and every `.json` file in the tree.
- `core/audit.rs:240` (`args_digest`, audit records) and `core/agent/mcp.rs:201`
  (`server_digest`, the MCP server approval digest) use `serde_jcs::to_vec`. Each falls back
  to `Value::to_string` on the impossible error.

**Where the plugin fingerprint is stored.** `approval_fingerprint` is written to the plugin
registry as `PluginRecord::approved` (`plugins.rs:212`; shown in `docs/plugins.md:97` as
`approved = "9f2c..."`):

- written at install: `plugin_ops.rs:834`
- written at `plugin update`: `plugin_ops.rs:1035`

It is compared:

- in `fontaine/src/plugin_auto_update.rs:368`: a revision whose fingerprint differs is *held*
  rather than auto-applied
- in `plugin_ops.rs:922-925`: `plugin update` asks again

So a change of rule does not open a hole: it fails safe. But it would silently hold every
installed plugin's auto-updates, and re-prompt at every `plugin update`.

**Measured: `serde_jcs` is not byte-identical to the plugin rule.** I checked with a scratch
crate on the workspace's pinned `serde_json` 1.0.157 (`preserve_order`, `float_roundtrip`) and
`serde_jcs` 0.2.0.

Identical for:
- objects, arrays, strings (all escapes, control characters, `/`, non-ASCII), booleans, null
- integers up to 2^53
- a realistic `hooks.json`

Different for:
- floats: `1.0` → `1`, `-0.0` → `0`, `1e16` → `10000000000000000`,
  `1.2345678901234568e+20` → `123456789012345680000`
- integers above 2^53: `9007199254740993` → `9007199254740992`. JCS goes through `f64`, so two
  different values produce the same output.
- key order when keys mix characters above U+FFFF with high-BMP characters: JCS sorts by UTF-16
  code units, the plugin rule by UTF-8 bytes. `{"\uE000":1,"😀":2}` orders differently.

### 3. SHA-256 → lowercase hex

Every site's output is persisted or compared, so it must stay byte-identical:

| Site | What it does |
|---|---|
| `core/audit.rs:241-242` | `args_digest` |
| `core/agent/mcp.rs:203-206` | `server_digest` (its test at `:1322` recomputes it by hand) |
| `core/agent/reload.rs:49-52` | `digest_of` |
| `core/agent/reload.rs:169-172` | the extension-files stamp |
| `core/plugins.rs:2023` | private `fn hex(Sha256)` |
| `core/memory.rs:56-60` | the first `DIGEST_CHARS/2` bytes, part of the memory directory name |
| `core/checkpoint.rs:36` | `ContentHash::of`, which calls `hex(&Sha256::digest(bytes))` (a `sha256_hex` site). |
| `core/checkpoint.rs:49` | `pub(crate) fn hex(&[u8])`. Also used by `core/skill_trust.rs:258` and `core/providers/claude_subscription/reminder.rs:25,93,293`, whose wording hash is persisted. |
| `core/providers/claude_subscription/protocol.rs:217-218` | the first 4 bytes, the tool alias suffix. Not listed in the issue. |

`fontaine-evals/src/report.rs:145-150` (a dataset id) and `fontaine-android/src/app.rs:852` (a
4-byte display tag) are out of scope: `fontaine-android` depends only on `fontaine-remote`, the
new helpers are `pub(crate)`, and neither copy feeds a persisted SDK digest. Leave them.

### 4. Two flag parsers in `tools/preclassify.rs`

| | General pre-classifier | Git fast path |
|---|---|---|
| Value kind | `Val` (`:702`): None/Int/Path/Word | `GitVal` (`:745`): None/Int/Rev/Path/RevPath |
| Spec | `Spec` (`:709`) | `GitSpec` (`:754`), which adds `subcommand`, `positional_kind`, `max_positionals` |
| Value check | `value_ok` (`:1085`) | `git_value_ok` (`:1196`) |
| Walker | `curated` (`:1112`) | `parse_git_args` (`:1233`) |

The long-flag, `--name=value`, short-cluster and attached-value logic is the same line for
line. The walkers differ in three ways:

- `curated` treats each positional as an in-scope path.
- `parse_git_args` checks each positional against `positional_kind` and collects it.
- `parse_git_args` records each flag in `seen_flags`.

`Val::Int`/`GitVal::Int` and `Val::Path`/`GitVal::Path` are identical. The positional-limit
fix (#928) is merged: `:1314` compares `positionals.len()`. So this item is unblocked.

### 5. `take_warning()` drained by hand

The slot is implemented three times:

- `core/todos.rs:80`: set only by `load`.
- `core/goal.rs:551`: set by `load` and by a failed `remove_file` (`:600`). It keeps only the
  first message.
- `core/schedule.rs:608`: set by `load`, `settle_expired`, a failed save in `due()` (`:761`)
  and a failed ledger append in `record()` (`:629`). It joins messages with `\n`.

It is drained in three places:

- `core/agent/build.rs:159-170`, inside `build_agent`. The scheduler is drained only when
  `scheduling(p)` is true.
- `core/agent/goal.rs:419` `forward_goal_warning`, called after `clear_goal` and
  `evaluate_goal` (`agent/goal.rs:448`, `:591`).
- `fontaine-tui/src/ui/schedule.rs:51` `show_scheduler_warning`, called from
  `ui/mod.rs:953,963`. It shows the text as a plain `transcript.notice`, not a warning.

Any later scheduler warning that no surface drains is lost. Scheduling is off in headless and
ACP runs (`assemble.rs:680`), so their goal and todo warnings already reach the approver; the
lost ones are the scheduler's in the TUI path outside `show_scheduler_warning`'s two calls.

**The approver is not reachable at construction.** All three types are built inside
`Session::create`/`open`/`fork_named` (`core/session.rs:261-265, 301-305`). These are called
from `assemble::open_session` (`assemble.rs:271`), which takes no approver. In the TUI the
approver is not chosen until later: `fontaine-tui/src/lib.rs:530` replaces
`setup.approver` with `ChannelApprover` in `drive`, after the session exists. The first place
that holds both the session and the final approver is `build_agent`. There is already a
precedent for this shape: `CheckpointStore` buffers `open_warnings` and delivers them in
`configure(…, approver)` (`checkpoint.rs:262, 404-433`), and `build_agent` calls it
(`build.rs:280`).

### 6. `parse_version` twice

- `providers/claude_subscription/cli.rs:801` (pub) parses the first whitespace token of
  `claude --version` output. Its callers are `check_version` at `:431` and `cli_context`
  (`cli.rs:838`), which calls it on a bare version. Today that is the first-token parse, so unifying makes
  `cli_context` strict (see Decisions).
- `providers/claude_subscription/context.rs:622` (private) parses the whole string, an
  `entry["cli"]` value from the verdicts file.

### 7. Provider connect boilerplate

Two snippets repeat:

- `if let Some(url) = ctx.base_url() { config = config.with_base_url(url) }` in
  `openai.rs:27`, `gemini.rs:27`, `openrouter.rs:56`, `openai_compatible.rs:45`,
  `ollama.rs:56` and `anthropic.rs:102` (the `base_url` blocks).
- `caused_client(ctx.network).map_err(|e| chain(&e))?` in those six (`openai.rs:30`,
  `gemini.rs:30`, `openrouter.rs:60`, `openai_compatible.rs:48`, `ollama.rs:68`,
  `anthropic.rs:121`), plus `databricks.rs:141`, `kimi.rs:54` and `opencode_go.rs:122`.

rig 0.46 gives the four config types (`OpenAIConfig`, `GeminiConfig`, `OllamaConfig`,
`AnthropicConfig`) no shared trait. Their `with_base_url` signatures also differ
(`impl Into<String>` vs `impl AsRef<str>`). `ConnectContext` lives in `providers/mod.rs:456`.

### 8. Constructor pairs in `tools/builtins.rs`

Six pairs, `:1019-1129`: `read`, `write`, `edit`, `notebook_edit`, `list`, `search`, each with
a `_for` and an `_external` form. Each pair differs only in `confine: true/false`.

Callers:
- registration, `builtins.rs:1474-1548`
- `tools/notebook.rs` (tests)
- `tests/grep_ls.rs`
- `tests/tools_choke_point.rs:196-253`

### 9. `#[allow(dead_code)]` on RAII fields

- `core/activity.rs:312` `TurnScope(Hold)`
- `core/activity.rs:317` `TurnClaim(Hold)`
- `core/credentials.rs:200` `Lock(FileLock)`

### 10. Descriptor table copied in a test

`tools/descriptor.rs:551-877` `rows_are_pinned` holds a 33-row literal of `TOOLS`. The
`insta` crate is already a dev-dependency of `fontaine-sdk`, and the guardian uses it
(`guardian/prompt_builder.rs:669`, snapshots in `guardian/snapshots/`).

### 11. Copied rig list

`providers/cache_wire.rs:15-17` copies `AUTOMATIC_UPSTREAMS` from rig's private
`providers/openai/options.rs:634`. The lists are identical in rig 0.46.0.
`an_automatic_upstream_never_gets_a_long_retention` (`:212`) exercises `CacheWire` only.
`CacheWire` downgrades `OneHour` to `Short` itself for those prefixes, so rig never sees
`Long`, and the test cannot notice rig's list changing. #920 (dependency upgrades) is open.

## Design

### `core::git::discover_isolated`

Add a new module `core/git.rs`:

```rust
/// The repository enclosing `dir`, opened isolated (only the repository's own config) and strict
/// (a config with an invalid value is an error). Isolation keeps attacker-controlled global, system and
/// include config out; strictness makes a malformed config "cannot vouch", never "empty".
pub(crate) fn discover_isolated(dir: &Path) -> Result<gix::Repository, gix::Error>
```

- It returns `gix::Error` (what `gix::discover_opts` returns in the pinned gix 0.90.0, and what
  `GitFastPathError::Open` holds), so `trust.rs`'s `downcast_any_ref::<Up>()` classification
  is unchanged.
- `git_fast_path::open_repo`, `ledger::open_repo`, `project_env/sample::tracked_paths` and
  `trust::discover` call it. `trust::open_options` is deleted.
- `git_head::discover` keeps `isolated()` without strict, with a one-line reason: it only
  reads `HEAD` for a display label and trusts and runs nothing from the config, so a config
  with an invalid value should not hide the branch.
- `trust.rs`: `hooks_path` and `hooks_installed` share one private
  `discover_as_git(root)` (`Options::default().strict_config(true)`). Its one-line reason:
  git reads `core.hooksPath` and the hooks directory from system and user config too, so this
  view must match git's. This removes the uncommented second copy at `:536`.

### `core::digest`

Add a new module `core/digest.rs`:

```rust
pub(crate) fn hex(bytes: &[u8]) -> String;            // lowercase, two digits per byte
pub(crate) fn sha256_hex(bytes: impl AsRef<[u8]>) -> String;
/// RFC 8785 JCS bytes: the rule for audit argument digests and MCP server approval digests.
pub(crate) fn jcs(value: &Value) -> Vec<u8>;           // keeps the to_string fallback
/// The plugin approval-fingerprint rule: keys sorted by UTF-8 bytes, scalars as serde_json
/// writes them. Frozen: changing a byte of its output holds every installed plugin's
/// auto-updates. Deliberately not JCS (JCS folds integers above 2^53 together).
pub(crate) fn plugin_canonical_json(value: &Value) -> String;
```

- `checkpoint::hex` and `plugins::hex` are deleted.
- The prefix sites become `hex(&digest[..n])` (`memory.rs`, `protocol.rs`).
- Streaming hashers keep their `Sha256` and call `hex(&hasher.finalize())` (`plugins.rs`,
  `reload.rs:169`, `checkpoint.rs:860`).
- The module sits in `core`, and none of its callers are in `guardian` or `tools`, so the
  dependency rules hold.

**Canonical JSON: keep two rules, consolidated and pinned. Do not switch plugins to JCS.**

- Both rules live side by side in `core::digest`, under names that say which digest each one
  feeds. Each has a doc line saying it is frozen.
- Keep both rules; a future switch goes through the version-tagged migration in Trade-offs.
- Golden-vector unit tests pin the exact output bytes of both rules over the inputs that
  separate them: floats, `-0.0`, integers above 2^53, astral vs high-BMP keys, and escapes.
  Any future "unification" then fails a test instead of silently changing fingerprints.
- A golden test pins one fixture plugin's full `approval_fingerprint` hex. It catches a change
  anywhere in the fingerprint pipeline, not only in the JSON rule.

### One flag walker in `preclassify.rs`

- Merge `Val` and `GitVal` into one `Val { None, Int, Path, Word, Rev, RevPath }`, and
  `value_ok` and `git_value_ok` into one `value_ok`. The arms are identical where both exist.
- `Spec` and `GitSpec` both embed `Flags { short: &[(char, Val)], long: &[(&str, Val)] }`.
- One walker:

```rust
/// Walks `args` against `flags`. Each positional goes to `positional`, which returns whether it
/// is allowed. Returns the flags seen, as (name, value), or `None` for anything not modelled.
fn walk(
    flags: &Flags,
    args: &[String],
    env: &Environment<'_>,
    base: &Path,
    paths: &mut Vec<String>,
    positional: impl FnMut(&str, &mut Vec<String>) -> bool,
) -> Option<Vec<(String, Option<String>)>>
```

- `curated` becomes `walk(...)` with a positional closure that does the in-scope path check
  and push, ignoring the returned flags.
- `parse_git_args` becomes `walk(...)` with the `positional_kind` / `value_ok` / collect
  closure, followed by the existing `max_positionals` check and `build_git_command`.
- The `&mut Vec<String>` the positional closure receives is `paths`; the git closure also
  captures its own `positionals`. Each closure copies its walker's current positional code
  exactly.
- Soundness is unchanged: every branch that returned `false`/`None` before still returns
  `None`.

### Warnings reach the approver: `core::warn_slot::WarnSlot`

The approver does not exist when the three types are constructed (see Current State 5), so
"pass the approver in at construction" cannot be done literally without moving session
opening behind the surface's approver choice. Instead, use the existing `CheckpointStore`
shape: buffer the warnings until an approver is attached, then deliver directly.

```rust
/// Warnings from a session-owned store: held until a surface attaches its approver, then
/// delivered at once and every later one sent straight through. Advisory state.
pub(crate) struct WarnSlot { state: Mutex<Slot> }
enum Slot { Pending(Vec<String>), Attached(Arc<dyn Approver>) }
impl WarnSlot {
    pub(crate) fn warn(&self, message: String);
    /// Delivers what is pending; later calls replace the approver (an agent rebuild).
    pub(crate) fn attach(&self, approver: Arc<dyn Approver>);
}
impl Drop for WarnSlot { /* pending messages go to tracing::warn!, never dropped silently */ }
```

- `SessionTodos`, `SessionGoal` and `Scheduler` replace their `warning` field with a
  `WarnSlot` and `take_warning` with `attach_approver(approver)`.
  - Messages are delivered one per `warn` call. The scheduler's `\n`-join and the goal's
    keep-the-first rule both go away.
  - The lock is `lock_recovering`, with the existing "advisory" reason.
  - The approver is called after the lock is released.
  - Each store calls `WarnSlot::warn` only after dropping its own state lock (collect the
    message, warn after the guard drops) in `Scheduler::due()`, `SessionGoal::clear` and `SessionGoal::apply` (through `remove_file`); today
    `due()` and `SessionGoal::remove_file()` warn while holding it.
  - `warn_slot`, `WarnSlot` and `attach` are `pub(crate)`; the stores' `attach_approver` stays
    `pub` because `tests/goal.rs` and `tests/sessions.rs` are external crates.
- `build_agent` (`build.rs:159-170`) attaches the approver to todos and goal, and to the
  scheduler inside `if scheduling(p)` after `settle_expired`. With scheduling off, the
  scheduler slot stays unattached (documented: a saved schedule "is left on disk and never
  runs", `docs/configuration.md:1195`), and its load warning goes to `tracing` on drop.
- `build_agent` also runs on `build_candidate` rebuilds (`agent.rs:500`). Re-attaching the
  same approver is harmless.
- Delete `agent/goal.rs` `forward_goal_warning` and its two calls. Delete
  `fontaine-tui/src/ui/schedule.rs` `show_scheduler_warning` and its two calls in
  `ui/mod.rs`. `ChannelApprover::warn` already shows a `Severity::Warning` notice and keeps it
  in the bug-report ring buffer.

### `parse_version`

- Keep `cli::parse_version`, with context.rs's strict whole-string meaning
  (`"2.1.318"` → `Some`, anything else → `None`).
- `context.rs` calls `super::cli::parse_version` and deletes its copy.
- `check_version` calls a small `fn reported_version(stdout: &str)`, which takes the first
  whitespace token and passes it to `parse_version`. The `--version` line format is
  documented in one place.

### Provider connect helpers

In `providers/mod.rs`:

```rust
impl ConnectContext<'_> {
    /// The HTTP client every provider sends through, with the network settings applied.
    pub(crate) fn http(&self) -> Result<CausedClient, String>;
}
```

- All nine `caused_client` sites use `ctx.http()?`.
- The six `if let Some(url) = ctx.base_url()` blocks stay as they are.

### `Confine` in `builtins.rs`

```rust
/// Whether a file tool refuses paths outside its base. `External` backs the fallback the gate
/// has already adjudicated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confine { Root, External }
pub fn read_for(base: &Path, seen: &Seen, confine: Confine) -> Read; // likewise write/edit/
                                                                       // notebook_edit
```

`list_for(base, confine)` and `search_for(base, confine)` take no `seen`.

- The six `_external` functions are deleted.
- Each call site names `Confine::Root` or `Confine::External`. An enum rather than a `bool`
  keeps that explicit where a mistake would widen confinement.
- The `_external` doc comment moves to `Confine::External`.

### Small items

- **RAII fields.** Use `#[expect(dead_code, reason = "held for Drop")]` on the three fields.
  `expect` fails the build if the lint ever stops firing, so the attribute cannot go stale.
- **Descriptor snapshot.** `rows_are_pinned` renders one line per `TOOLS` row (name, risk,
  `path_free`, destructive, specifier, Claude aliases, kind) and calls
  `insta::assert_snapshot!`. One line per row keeps a diff to the changed tool.
  - The snapshot goes in `tools/snapshots/`.
  - The 33-entry literal is deleted.
  - A new tool is accepted with `cargo insta review`, or `INSTA_UPDATE=always`.
- **rig list drift test.** Keep the copy (rig's list is `const` and private). Add
  `rig_refuses_a_long_retention_on_exactly_the_copied_upstreams`. It encodes straight
  through rig's own OpenRouter `Chat` wire (not `CacheWire`) with
  `options.cache = Some(CacheRetention::Long)`:
  - `prepare` (rig's `options::check`, not encode) must return rig's unsupported-option `Err`
    for each `AUTOMATIC_UPSTREAMS` prefix.
  - A sample of non-automatic prefixes (`anthropic/`, `google/`, `meta-llama/`, `mistralai/`,
    `moonshotai/`, `qwen/`) must encode with `ttl: "1h"`.

  This catches rig dropping a prefix, or adding one from the sample. Fix the "must track rig"
  comment to point at the test. At implementation time, comment on #920 to add "re-check
  `cache_wire::AUTOMATIC_UPSTREAMS`" to its checklist, and to ask rig to export the list or a
  `caches_automatically(model)` predicate.

## Implementation Steps

Each step is independent and leaves the tree green. Run the step's tests before moving on.

1. **gix.**
   - Add `core/git.rs` and register it in `core.rs`.
   - Switch the four sites over and delete `trust::open_options`.
   - Add `trust::discover_as_git` with its reason and use it at `:495` and `:536`.
   - Add the one-line reason in `git_head.rs`.
2. **digest + canonical JSON.**
   - Add `core/digest.rs` with `hex`, `sha256_hex`, `jcs` and `plugin_canonical_json` (the
     body moves from `plugins.rs`).
   - Write the golden tests first, against the current functions, so they pass before the
     move.
   - Replace every site in Current State 3. `checkpoint::hex` users (`skill_trust.rs`,
     `reminder.rs`) move to `digest::hex`.
   - `mcp.rs:1322`'s test uses `digest::sha256_hex(digest::jcs(..))`.
3. **Flag walker.**
   - First, add characterization tests to `preclassify.rs` covering both walkers, and run
     them on the old code:
     (the rest is already covered by `tests/preclassify.rs`):
     - `-` as a positional, in both walkers
     - a `Word` value starting with `-`
     - an empty `--flag=` on a `None` flag
     - git attached and cluster forms: `git log -n5`, `git tag -ln2`
   - Then merge `Val`/`GitVal` and the two `value_ok`s, introduce `Flags` and `walk`, and
     rewrite `curated` and `parse_git_args` on top of them.
4. **WarnSlot.**
   - Add `core/warn_slot.rs`.
   - Convert `todos.rs`, `goal.rs` and `schedule.rs`.
   - Update `build_agent`, `agent/goal.rs` and the TUI (`ui/schedule.rs`, `ui/mod.rs`).
   - Rewrite the `take_warning` call sites onto a recording approver: `tests/goal.rs`,
     `tests/sessions.rs` (both assert on `common::pipeline::Scripted::warnings` rather than a
     new recorder), and the in-crate asserts at `schedule.rs:1519,1544,1549,1569,1574,
     1592,1594,1602,1752` and `todos.rs:153,179,188,190`. The test approvers already in
     `todos.rs:210` and `schedule.rs:1637` are local to one test function; move each to its
     test module's scope before reusing it.
   - Add a public wrapper in `tests/core_common/runtime.rs` around the private
     `build_with_env_session`, taking an existing `Session`, an approver and the scheduling
     flag. The corrupt-`goal.json` test uses it: the other public helpers that take an approver
     use `Session::create`, which never loads `goal.json`, and the reopen helpers hard-code
     `DenyAll`.
5. **parse_version.** Unify as described, move the `"2.1.318 (Claude Code)\n"` assertion to
   `reported_version` (re-point or rename `versions_parse_from_the_first_token`, `cli.rs:1263`), and add a whole-string assertion for the verdicts form.
6. **Provider helpers.** Add `ConnectContext::http` and convert the nine providers.
7. **Confine.** Collapse the six pairs, then update registration, `notebook.rs` tests,
   `tests/grep_ls.rs` and `tests/tools_choke_point.rs`.
8. **Small items.**
   - The three `#[expect]`s.
   - The descriptor snapshot: generate it, and check that it holds the same 33 rows as the
     literal before deleting the literal.
   - The rig drift test and the `cache_wire.rs` comment.
9. **CHANGELOG.** Under `[Unreleased]`, add two bullets referencing #943:
   - One **Breaking:** bullet for the public API changes: `tools::builtins` file-tool
     constructors take a `Confine` and the `_external` forms are gone;
     `SessionTodos`/`SessionGoal`/`Scheduler::take_warning` are replaced by `attach_approver`;
     `cli::parse_version` parses a bare version.
   - One bullet saying scheduler warnings now surface as TUI warnings and are no longer lost
     when no surface drains them. Goal and todo warnings in headless runs already reach the
     approver.
10. Run the full CI step set from `rust/` (see Testing Strategy).

## Files to Modify

**SDK, `fontaine-sdk/src/core/`:**
- `core.rs`
- new: `git.rs`, `digest.rs`, `warn_slot.rs`
- `git_fast_path.rs`, `git_head.rs`, `ledger.rs`, `project_env/sample.rs`, `trust.rs`
- `audit.rs`, `agent/mcp.rs`, `agent/reload.rs`, `plugins.rs`, `memory.rs`, `checkpoint.rs`,
  `skill_trust.rs`
- `todos.rs`, `goal.rs`, `schedule.rs`, `agent/build.rs`, `agent/goal.rs`
- `providers/mod.rs`, `providers/{openai,gemini,openrouter,openai_compatible,ollama,anthropic,databricks,kimi,opencode_go,cache_wire}.rs`
- `providers/claude_subscription/{cli,context,protocol,reminder}.rs`,
  `providers/claude_subscription/context/tests.rs`
- `activity.rs`, `credentials.rs`

**SDK, `fontaine-sdk/src/tools/`:**
- `preclassify.rs`, `builtins.rs`, `notebook.rs`, `descriptor.rs`
- new: `snapshots/…rows_are_pinned.snap`

**SDK tests:** `fontaine-sdk/tests/{tools_choke_point,grep_ls,goal,sessions,plugins}.rs`,
`fontaine-sdk/tests/core_common/runtime.rs`

**TUI:** `fontaine-tui/src/ui/{schedule,mod}.rs`

**Other:** `CHANGELOG.md`

## Trade-offs

- **Canonical JSON: JCS for plugins vs. keep both rules.** Moving plugins to JCS would give
  one rule. But it changes some existing fingerprints, so those plugins' auto-updates are held
  until a manual `plugin update`. It also merges distinct integers above 2^53 into one
  fingerprint. A version-tagged migration (store `v2:<hex>`, accept a `v1` match computed with
  the old rule, rewrite on the next approval) avoids the held updates, but adds a second
  fingerprint path that lives forever. Keeping both rules, named and pinned by golden vectors,
  removes the *silent* risk the issue is about, at zero migration cost. The version-tag scheme
  is the way to change the plugin rule if that is ever wanted.
- **WarnSlot vs. injecting the approver at construction.** Constructor injection would force
  every surface to pick its final approver before opening the session; see Current State 5.
- **One `Val` enum vs. a generic walker over two value kinds.** A trait-generic walker would
  keep `Rev`/`RevPath` unusable in non-git specs at the type level. But it adds a trait,
  generics and two impls for a guarantee that a reviewer of the two static spec tables already
  gives. One enum removes the most code. Every new kind still fails closed in specs that do
  not list it.

## Documentation

- No `docs/` page changes. `docs/plugins.md` already describes the fingerprint as hashing
  "JSON as its parsed value", which stays true.
- `CHANGELOG.md`: one line (step 9).
- No master-plan Decisions entry. These are internal refactors with no Claude Code
  counterpart and no change to its documented semantics.

## Testing Strategy

All of these are unit or in-crate integration tests. Nothing needs a live service.

- **Digests.**
  - `digest::hex` / `sha256_hex` against the known SHA-256 of `""` and `"abc"`.
  - `plugin_canonical_json` and `jcs` golden outputs over the separating inputs in Current
    State 2, so both rules are pinned byte for byte.
  - A golden `approval_fingerprint` hex for the existing `approved_plugin` fixture in
    `tests/plugins.rs`. Compute it on the pre-change code, so it proves byte-identity across
    the refactor. This is the silent-failure check the tier rule calls for: a drift here holds
    users' plugin updates with no error.
  - The existing `server_digest` tests (`mcp.rs:1307-1340`), reminder wording tests
    (`reminder/tests.rs:64`) and checkpoint tests must pass unchanged. The known-vector
    `sha256_hex` test (`""` / `"abc"`) pins the bytes.
- **gix.**
  - The existing `trust`, `ledger`, `git_fast_path` and `project_env` tests.
  - A new `discover_isolated` test: a repo whose `.git/config` holds an `include.path`
    pointing to a file that sets `core.hooksPath` sees no `hooksPath`, and a repo whose
    `.git/config` holds `[core]\n\tbare = notabool` returns `Err` (a syntax error fails in lenient
    mode too; only an invalid value separates strict from lenient). This pins both flags,
    whose loss would be silent.
- **Flag walker.**
  - The characterization tests from step 3, written green on the old code.
  - The existing preclassify tests, including `git_fast_path_rejects_unsupported_invocations`.
  - The golden adversarial shell set (`tasks/design/testing.md`).
- **WarnSlot.**
  - Unit tests: a warning before `attach` arrives at attach, in order. A warning after
    `attach` arrives at once. A second `attach` redirects. Drop with pending messages does not
    panic.
  - The per-type tests (`todos.rs`, `schedule.rs`, `tests/goal.rs`) are rewritten to assert on
    a recording approver.
  - New: a failed save in `Scheduler::due()` after attach reaches the approver with no drain
    call. This is the dropped-warning bug the issue names. Setup: build the `Scheduler` with
    its ledger in a directory separate from the rig's, create a job, delete the scheduler's
    directory, advance the `ManualClock`, then call `due()`. Only the save fails this way; a
    `Scheduler::new(&dir.join("gone"), …)` would fail the create too.
  - New: a runtime opened over a corrupt `goal.json` (or `schedule.json` with scheduling on)
    delivers the load warning to its approver.
- **parse_version.** Strict whole-string cases. `reported_version("2.1.318 (Claude Code)\n")`.
  Verdict parsing in `context/tests.rs`.
- **Providers.** The existing provider wiremock tests cover `base_url` and the client for
  every provider.
- **Confine.** `tests/tools_choke_point.rs` rewritten on `Confine::Root`/`External`, so each
  tool's `confine` flag is still asserted both ways.
- **Snapshot.** The new `rows_are_pinned` snapshot.
- **rig drift.** The new test.
- **CI gates**, from `rust/` (the full set is AGENTS.md "Essential Commands" and
  `.github/workflows/ci.yml`, which also include the pg2 rustdoc, the Windows pg2 check and the
  `--guardian none` eval):
  - `cargo fmt --check`
  - `cargo clippy --all-targets -- -D warnings`
  - `cargo clippy --all-targets --features fontaine/pg2 -- -D warnings` (Linux)
  - `cargo test`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`
  - `cargo deny check`
  - the two `fixture` evals
  - the Windows cross clippy (`IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`)

## Decisions

- 2026-12-16: `cli_context` (`cli.rs:838`) now parses strictly (whole string), where it used the
  first-token parse before; a minor accepted behaviour change.
- 2026-12-16: Implementation: the in-crate warning tests share one `Recorder` approver in `warn_slot::tests` instead of moving each local approver to its test module, and `discover_isolated` returns `gix::Error` (the plan's stated type, not `gix::discover::Error`).

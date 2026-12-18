# Shared Test Helpers, No Wall-Clock Waits, No `set_var` Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/945

## Overview

`fontaine-testkit` exports only `example_bin`. The other test helpers are copied across the
`fontaine`, `fontaine-sdk`, `fontaine-tui` and `fontaine-evals` test suites, and some copies have
drifted apart. The TUI tests also wait on the wall clock (about 46 real `sleep`s, a 450 ms grace on
every approval), and three tests call `std::env::set_var`, which is undefined behaviour under
plain `cargo test` (threads) on glibc. This plan moves the SDK-free helpers into the testkit,
consolidates the SDK-typed approver doubles into the SDK's shared test module, gives the TUI two
test seams (an injectable answer grace and an idle-pass hook) that replace the fixed waits, and
removes every `set_var` by passing the environment explicitly.

## Current State

- **Testkit.** `rust/fontaine-testkit/src/lib.rs` exports `example_bin` only; `Cargo.toml` depends
  on `serde_json` only. It is a dev-dependency of `fontaine`, `fontaine-sdk` and `fontaine-tui`, not
  of `fontaine-evals`. `docs/architecture.md:35` says it depends on no other Fontaine crate.
- **Guardian verdict builders.** All produce `{decision, rule, explanation, confidence}` (plus
  `hard_deny: true`), with three explanation formats:
  - `"{decision} because of {rule}"`, confidence a parameter: `fontaine-sdk/tests/guardian_common/mod.rs:45`
    (with `allow(c)`, `deny(rule)` = 0.97), `fontaine-tui/tests/common/mod.rs:114` (with
    `hard_deny_verdict`), `fontaine/tests/auto_headless.rs:10`, `fontaine/tests/headless_tools.rs:113`,
    `fontaine/tests/windows_without_git_bash.rs:70` ("allow because of allow");
    `fontaine/tests/afk.rs:36` (fixed 0.95, wrapped in a `Turn`).
  - `"{decision}: {rule}"`: `fontaine-sdk/tests/core_common/pipeline.rs:425-443` (`allow_verdict`,
    `verdict_json`, `hard_deny_json`), ~160 call sites in SDK tests; `permissions_auto.rs:34/38`
    wraps it (`deny_verdict`, `soft_deny_verdict`). Five assertions read this text:
    `agent_pipeline.rs:719`, `permissions_auto.rs:629, 835, 1760, 1780`.
  - Fixed allow with `"ordinary"`/`"fine"`: `fontaine-sdk/tests/opencode_go.rs:447`,
    `fontaine-sdk/tests/claude_subscription.rs:1198`, `fontaine-sdk/tests/ollama_schema.rs:124`
    ("ordinary fetch", 0.95), `fontaine/tests/parallel_agents.rs:984`; inline
    in `fontaine/tests/telemetry_otlp.rs:239`, `fontaine/tests/claude_subscription.rs:325`,
    `fontaine/tests/embed.rs:205` ("harmless", 0.95).
  - Inline verdicts with their own text: `fontaine/tests/acp.rs:716` (deny, 0.99) and `:765` (the same
    with `hard_deny`), which assert only on the rule `Download+Execute`; `fontaine/tests/parallel_agents.rs:1537`
    (deny "Git Destructive", explanation "no", 0.95).
  - Explanation a parameter, fixed 0.95: `fontaine-evals/tests/common/mod.rs:13` (~46 uses).
  - `fontaine/tests/background_jobs.rs:148` is a goal-evaluator answer, not a verdict: out of scope.
- **OpenAI chat-completion bodies.** `"object": "chat.completion"` is hand-written in 17 places:
  `guardian_common/mod.rs:65`, `fontaine/tests/common/mod.rs:271` (`chat_json`),
  `fontaine-evals/tests/common/mod.rs:66`, `fontaine-tui/tests/common/mod.rs:761`
  (`verdict_endpoint`), `fontaine-tui/tests/common/routed.rs:109`, `core_common/pipeline.rs:485`,
  `fontaine/tests/auto_headless.rs:139`, `fontaine-sdk/tests/{priced.rs:20, opencode_go.rs:135,463,652,
  account_session.rs:39, databricks.rs:99, model_roles_runtime.rs:385,464, models.rs:328,365}`. All
  share `created: 1`, `index: 0`, `role: "assistant"`, `content: null` with tool calls, and the
  tool-call shape `{id, type: "function", function: {name, arguments: <JSON string>}}`; they vary
  in id, model, finish reason, usage (one has none, two add `cost`). Two of them
  (`fontaine/tests/common/mod.rs:~274`, `routed.rs:~110`) send finish reason `"stop"` together with tool
  calls; they build via `completion(message, "stop")`, not `tool_calls()`, so their wire output is unchanged.
- **Scripted endpoints.** Four, with different semantics: sequential guardian replies with failure
  modes (`guardian_common`), a two-wire streaming driver with routing and serve hooks
  (`fontaine/tests/common`), content-matched rules with stalls (`fontaine-evals/tests/common`), and a
  reduced routed copy (`fontaine-tui/tests/common/routed.rs`).
- **Claude CLI double harness.** `fontaine-sdk/tests/core_common/claude_cli.rs` (`Claude` over the
  in-process `World`) and `fontaine/tests/claude_subscription.rs:22-104` (`Claude` over the
  subprocess `Sandbox`) both keep a profile directory, write `double.json`, read `log.jsonl`, and
  define the same `toml_path`. Only the bin version drops a trailing half-written log line.
- **Small helpers.**
  - `no_env` is redefined in `fontaine-sdk/tests/{core_lsp.rs:19, opencode_go.rs:29, plugins.rs:32,
    trusted_skills.rs:24}`; each already includes `core_common` as `common`, which exports it (:166).
  - A mkdir-p `write(path, text)`: `core_common/mod.rs:170`, `fontaine/tests/common/mod.rs:828`,
    `fontaine-evals/tests/live.rs:28`, `fontaine/tests/plugin.rs:537` (`write_text`),
    `fontaine/src/plugin_auto_update/tests.rs:18`, `fontaine-sdk/src/core/plugin_ops/tests.rs:11`;
    root-joined variants in `fontaine-sdk/tests/containment.rs:9` and `grep_ls.rs:12`.
  - Shared-buffer `io::Write`: `fontaine-sdk/tests/mcp_telemetry.rs:15-33` and `telemetry.rs:47-65`
    and `fontaine-sdk/src/core/providers/claude_subscription/context/tests.rs:1120`
    (`Captured`, `Arc<Mutex<Vec<u8>>>` + tracing `MakeWriter`; the SDK's dev-dependency enables `tracing`), `fontaine-tui/tests/common/mod.rs:620`
    (`SharedWriter`, `Rc<RefCell>`), `fontaine-tui/tests/setup.rs:226` (`Bytes`).
  - Test-only `Approver` impls that deny every prompt and record warnings and/or notices, all in
    SDK tests that already include `core_common`: `effort.rs:94`, `lifecycle_hooks.rs:74`,
    `native_tool_search.rs:137`, `trusted_skills.rs:35`, `project_environment.rs:25`,
    `turn_recovery.rs:637`, `ledger.rs:625`, `websearch_runtime.rs:121`, `plugin_reload.rs:27`,
    `ollama_schema.rs:297`, `guardian_cache_notice.rs:22`, `instructions.rs:532` (`Quiet`). The
    others (`afk.rs`, `remote_answers.rs`, `elicitation_hooks.rs`, `permissions.rs`,
    `pipeline.rs`'s `Scripted`, `fontaine/tests/embed.rs`) have bespoke behaviour.
- **Answer grace.** `fontaine-tui/src/confirm_prompt.rs:14` `ANSWER_GRACE = 400 ms`. Every prompt
  stores `opened: std::time::Instant` and drops answer keys while
  `now - opened < ANSWER_GRACE` in `handle_key_at(key, now)`; `handle_key(key)` passes
  `Instant::now()`. `App::handle_key` (`app.rs:1541-1834`, plus `:2232, 2247, 2275`) dispatches to
  each prompt's `handle_key`. Because the clock is `std::time::Instant`, tokio's `start_paused`
  cannot shorten it. Integration tests wait it out in `wait_for_prompt`/`wait_for_live_prompt`
  (`fontaine-tui/tests/common/mod.rs:711-736`, 450 ms literal) and `bug.rs:73,101`; unit tests in
  `app.rs:3476, 3529, 6092` and `remote/client_ui.rs:1041-1135` call `std::thread::sleep(ANSWER_GRACE)`.
  `question.rs:130`, `elicitation.rs:214` and `url_elicitation.rs` have a `#[cfg(test)] settle()`
  that back-dates `opened`.
- **Fixed waits.** Every TUI integration test drives `fontaine_tui::drive` in-process
  (`tests/common/mod.rs` `World::run`). Of the 46 `tokio::time::sleep`s, 13 are polls inside
  `wait_until*`/`wait_for*`/`quit.rs`/`remote.rs:292`/`tui.rs:1142`; the rest are fixed windows:
  "nothing more happened" (`schedule.rs:162,196,268,296` at 1.5 s, `goal.rs:133,205,268`,
  `afk.rs:257,292`, `rewind.rs:107`, `accounts.rs:358`, `hooks.rs:45,53,79`, `agents.rs:209,306,338,406`,
  `remote.rs:386,417,468,828`, `tui.rs:1562`, `remote_binding.rs:431`) and "let something start"
  (`tui.rs:1251,1287,1786,1843,1870,1906`, `agents.rs:291`, `extensions.rs:589`, `sessions.rs:220`).
  The schedule tests advance a `ManualClock`, but the idle loop only re-reads it when its
  `IDLE_POLL` (1 s) tick fires (`ui/mod.rs:869`); each idle pass of the loop
  (`ui/mod.rs:~840-982`) checks notifications, `scheduler.due()` and `goal_step` before parking in
  its `select!`.
- **`set_var`.**
  - `fontaine-sdk/tests/user_hooks.rs:409` sets five variables so a hook child inherits them, to
    prove `HookProcess` (`core/user_hooks.rs:94-111`, which inherits the process environment and
    `env_remove`s `scrub_env`) and `tools::scrubbed_env` (`core/tools.rs:32`, which takes the
    process's variable names as a parameter) remove them.
  - `fontaine-sdk/tests/websearch.rs:654` sets a secret to prove the launched child does not see it;
    the launch already uses `.env_clear().envs(env)` with `env` from
    `child_env::base_env(lookup)`, and the test's `launching()` (:390) passes the real
    `std::env::var_os`.
  - `fontaine-tui/tests/bug.rs:45` sets `PATH` so `gh` is absent, then present. Production reads
    `std::env::var_os("PATH")` at `fontaine-tui/src/ui/commands/bug.rs:66` and runs
    `bug_submit::gh_ready("gh")` / `file_with_gh("gh", …)` (`fontaine-sdk/src/core/bug_submit.rs:121,132`),
    which resolve `gh` through the process `PATH`. The `Ui` already holds an injected
    `self.env: EnvLookup` (used at `bug.rs:58, 264`), and the TUI test `World` injects it from
    `World.env`.

## Design

### 1. Testkit stays free of Fontaine crates

`fontaine-sdk` dev-depends on the testkit. A testkit that depended on `fontaine-sdk` would compile
(Cargo allows a cycle through a dev-dependency), but the SDK's own `#[cfg(test)]` unit tests build a
second copy of the crate, so testkit impls of SDK traits would not match there, and every testkit
build would compile the whole SDK. So the testkit gains only helpers over `std`, `serde_json` and
optional third-party crates; helpers that need SDK types (the `Approver` doubles, the SDK-typed half
of the Claude harness) are consolidated in the SDK's existing shared test module
`fontaine-sdk/tests/core_common/`, which every one of their users already includes.

New testkit modules (`rust/fontaine-testkit/src/`; `lib.rs` keeps `example_bin` and declares them):

```rust
// guardian.rs — guardian `submit` arguments.
pub fn verdict(decision: &str, rule: &str, confidence: f64) -> Value;      // "{decision} because of {rule}"
pub fn explained(decision: &str, rule: &str, explanation: &str, confidence: f64) -> Value;
pub fn allow(confidence: f64) -> Value;                                    // verdict("allow", "allow", c)
pub fn deny(rule: &str) -> Value;                                          // verdict("deny", rule, 0.97)
pub fn hard_deny(rule: &str, confidence: f64) -> Value;                    // deny + "hard_deny": true

// openai.rs — non-streaming chat-completion bodies.
pub fn tool_call(id: &str, name: &str, arguments: &Value) -> Value;        // {id, type, function{name, arguments: string}}
pub fn completion(message: Value, finish_reason: &str) -> Value;           // id "chatcmpl-scripted", model "scripted", usage 100/20/120
pub fn text(content: &str) -> Value;                                       // completion(assistant text, "stop")
pub fn tool_calls(calls: Vec<Value>) -> Value;                             // completion(content null + calls, "tool_calls")
pub fn submit(verdict: &Value) -> Value;                                   // tool_calls([tool_call("call_1", "submit", verdict)])

// fs.rs
pub fn write(path: &Path, contents: impl AsRef<[u8]>);                     // mkdir -p the parent, then write; panics on error

// io.rs
#[derive(Clone, Default)] pub struct SharedBuf(Arc<Mutex<Vec<u8>>>);       // io::Write; .text() -> String
#[cfg(feature = "tracing")] impl MakeWriter<'_> for SharedBuf;             // optional `tracing` feature

// claude_cli.rs — the profile directory the Claude CLI double reads and logs to.
pub struct Profile { pub dir: PathBuf }
impl Profile {
    pub fn new(dir: PathBuf) -> Profile;                                   // create_dir_all
    pub fn scenario(&self, scenario: &Value);                              // writes dir/double.json
    pub fn log(&self) -> Vec<Value>;                                       // dir/log.jsonl, a trailing line without '\n' dropped
    pub fn model_runs(&self) -> Vec<Value>;                                // invocations whose argv holds "--model"
}
pub fn toml_path(path: &Path) -> String;
pub fn argv(entry: &Value) -> Vec<String>;
```

Callers that need a different id, model or usage (`opencode_go.rs`, `databricks.rs`, `models.rs`,
`priced.rs` cost, the streaming chunks) take the body from `completion`/`text`/`tool_calls` and
overwrite those fields with `body["model"] = …` (a two-line adjustment), so the shape is written
once. The callers that overwrite fields include `routed.rs` (usage 1000/500, asserted by
`agents.rs`), `model_roles_runtime.rs` (700/30, asserted), `fontaine/tests/common/mod.rs` `chat_json`
(usage is a parameter) and the TUI `verdict_endpoint` (10/5). Streaming (`chat.completion.chunk`) and Responses-API bodies stay where they are: each has a
single owner.

`fontaine-testkit/Cargo.toml` adds `[features] tracing = ["dep:tracing-subscriber"]` with
`tracing-subscriber = { workspace = true, optional = true }`; `fontaine-sdk`'s dev-dependency
enables it. `fontaine-evals` gains `fontaine-testkit.workspace = true` as a dev-dependency.

### 2. One verdict explanation format

All builders use `"{decision} because of {rule}"`. `core_common/pipeline.rs` drops
`allow_verdict`/`verdict_json`/`hard_deny_json`; its callers use `fontaine_testkit::guardian`
(`allow_verdict()` → `allow(0.95)`, `verdict_json` → `verdict`, `hard_deny_json` → `hard_deny`),
and the five assertions that read `"deny: Download+Execute"` / `"escalate: Download+Execute"` are
updated to the `because of` text. The `"ordinary"`/`"fine"` fixed allows become `allow(0.95)` (no
assertion reads them); `telemetry_otlp.rs:239` (0.9) and `fontaine/tests/claude_subscription.rs:325`
(0.97) are unified to 0.95 too (nothing asserts them). The evals' `verdict(decision, rule, explanation)` becomes
`explained(…, 0.95)`. Test-local wrappers that only add a `Turn`/`MockTurn` stay as one-line
wrappers over the testkit builder.

### 3. Approver doubles in `core_common`

`fontaine-sdk/tests/core_common/mod.rs` gains:

```rust
/// Denies every prompt and records what the session told the user.
#[derive(Default)]
pub struct Recording { notices: Mutex<Vec<String>>, warnings: Mutex<Vec<String>> }
impl Recording {
    pub fn notices(&self) -> Vec<String>;
    pub fn warnings(&self) -> Vec<String>;
    pub fn take_notices(&self) -> Vec<String>;
}
impl Approver for Recording { approve → Answer::Deny { feedback: None }; notice/warn → push }
```

The twelve deny-and-record copies listed in Current State are replaced by it; per-file filters such
as `about_effort()` become local free functions over `warnings()`; `instructions.rs`'s `Quiet` becomes
`Recording::default()`. Bespoke approvers stay.

### 4. Claude harness

Both `Claude` structs hold a `fontaine_testkit::claude_cli::Profile` instead of a bare `dir`, and
delegate `scenario`, `log`, `model_runs` and `toml_path` to it (`argv` delegation is SDK-only: only the
SDK harness has one, `core_common/claude_cli.rs:~150`); both `Claude::scenario` wrappers (SDK `core_common/claude_cli.rs`
and bin `fontaine/tests/claude_subscription.rs`) keep taking `Value` and pass `&scenario` to
`Profile::scenario`, so no caller changes; `claude.dir` reads become `claude.profile.dir`
(the bin's `claude_subscription.rs:~369, 375`; the SDK's `claude_subscription.rs:~626, ~1853`). What remains in each file is
what its world needs (the SDK's env closure and `resolve`; the bin's `Sandbox` env removal and
`headless`/`auto`). The SDK side picks up the truncated-tail fix in `log`.

### 5. Injectable answer grace

`fontaine-tui` gets one setting that tests set to zero, with one small change outside the prompts
(`ElicitDialog` in `elicitation.rs`, an enum wrapper that has only `handle_key`, gains
`handle_key_at(key, now)` forwarding `now` to the form/URL panel's existing `handle_key_at`; every
other dispatch target already has one):

- `DriveOptions` (`shutdown.rs:16`) gains `pub answer_grace: Duration`, default `ANSWER_GRACE`;
  `drive` copies it into a new `App` field `answer_grace` (default `ANSWER_GRACE` in `App::new`).
- `App` gets `fn key_now(&self) -> Instant` = `Instant::now() + ANSWER_GRACE.saturating_sub(self.answer_grace)`,
  and every prompt that has an answer grace (the `Dialog::*` arms, and `:2232, 2247, 2275`) calls
  `handle_key_at(key, self.key_now())` instead of `handle_key(key)`; the other dispatch targets have no grace and keep `handle_key`. A zero grace thus presents
  every prompt with a time already past its grace; every `now` in the prompts is used only for that
  comparison, so nothing else moves. `answer_grace` above `ANSWER_GRACE` is not supported (the
  setting only shortens it); `key_now` documents that.
- The TUI test `World` sets `answer_grace = Duration::ZERO` by default, in both `World::run_with` and
  `World::run_linear` (`tests/common/mod.rs:561`, which builds its own `DriveOptions`; one shared
  options builder installs `answer_grace` and `on_park` for both), with
  `World::with_answer_grace()` restoring the real value for a test that exercises the grace
  itself. `wait_for_prompt`/`wait_for_live_prompt` lose their sleep and become plain
  `wait_for`/`wait_for_live` (kept as names so call sites read the same; their doc says the grace
  is off in tests). `bug.rs` presses `f` once.
- Unit tests in `app.rs` and `remote/client_ui.rs` set `app.answer_grace = Duration::ZERO` (or the
  client's app's) instead of sleeping; `src/ui/tests.rs:~1722` builds `Ui`/`App` directly through its
  `ui()` helper (not `drive`), so it sets `ui.app.answer_grace = Duration::ZERO` and sends the `y`
  directly instead of the spawned 600 ms delayed send; `app.rs:6060-6107` keeps the real grace for its
  "inside the grace" half, then sets it to zero for the second half.

### 6. Idle-pass barrier for "nothing more happened"

`DriveOptions` gains `pub on_park: Option<Box<dyn FnMut()>>`, called right before the idle loop's
`tokio::select!`, in the branch with no buffered input and after the `finish_statusline()` `continue`
(`ui/mod.rs:~891-895`), so a pass that continues is not counted; i.e. after it has checked
notifications, `scheduler.due()` and the goal step. Production leaves it `None`.

The TUI test `Ui` counts parks in an `Rc<Cell<usize>>` and offers:

```rust
/// Returns once the idle loop has made a full pass that started after this call: anything a
/// pass would start on its own (a due task, a goal step, a notification turn) has run.
pub async fn quiesce(&self)   // twice: read the count, send Input::Resize, poll until it grows
```

`scheduled_turn`, `notification_turn` and `goal_step` await the whole turn before the idle loop continues,
so "has run" is the guarantee. Two round trips are needed because the first park may belong to a pass already under way (or end a
turn that consumed the `Resize`); the second `Resize` wakes a parked loop, so the second count
increase is a whole pass after the first. `Input::Resize` redraws and also clears `refusal` and
`attach_notice` (`App::handle_input`, `app.rs:1380-1386`), so a test asserting on those does so
before calling `quiesce()`.

Every fixed sleep is then handled by this rule:
- "nothing more happened" windows whose trigger is the idle loop (`schedule.rs` ×4 after
  `clock.advance`, `goal.rs` ×3, `afk.rs` ×2, `remote.rs:468`) → `ui.quiesce().await`. In `schedule.rs` this also replaces the 1 s
  `IDLE_POLL` wait, since each pass calls `scheduler.due()` against the moved clock.
- "let something start" waits → wait for the observable that shows it started (the running tool
  row, e.g. `• shell sleep 5`, or the compaction status) with `wait_for_live`.
- Windows with no in-process event, or inside a running turn, open approval or modal, where
  `serve_while`/`serve_modal` consume the `Resize` so the idle loop never parks → a commented sleep
  (one line naming why): `hooks.rs:45,53,79`, `remote.rs:386,417,828`, `remote_binding.rs:431`,
  `accounts.rs:358`, `tui.rs:1562`, `rewind.rs:107` (the `/rewind` picker is a modal).
- `agents.rs:209,406` and `agents.rs:291,306,338` → `quiesce()` (the MCP connect is awaited before the UI
  loop runs, so the first park follows it; these check a marker file, which `wait_for_live` cannot observe).
- `quiesce()` must only be called when no turn, approval, `serve_modal`-served modal (such as the queued `/rewind` picker) or `/bug` dialog (its own input loop in `ui/commands/bug.rs`) is open; it would hang otherwise.
- Polls inside `wait_until*`, `quit.rs` and `tui.rs:1142` stay.

### 7. No `set_var`

- **`websearch.rs`.** `launching()` keeps the real `std::env::var_os` lookup. The scrub test
  asserts the child sees `PATH` but not `CARGO_MANIFEST_DIR`, which proves `env_clear` without
  `set_var` (precondition, asserted first: `CARGO_MANIFEST_DIR` is set in the test process; Cargo
  and nextest set it).
- **`user_hooks.rs`.** Split in two. (a) A pure check of `scrubbed_env`: pass a names list holding
  `MICROMEGAS_TEST_INGESTION` and a per-signal OTLP-headers name such as `OTEL_EXPORTER_OTLP_TRACES_HEADERS` (not the base headers name
  that `scrubbed_env` always adds, `core/tools.rs:37-44`), and assert they are in the scrub list along
  with the configured key names. (b) The hook-process check: the config names variables Cargo
  already set in the test process as its secrets (`[accounts.a] api_key_env = "CARGO_PKG_NAME"`,
  `[telemetry] api_key_env = "CARGO_PKG_VERSION"`, `[guardian] scanner_hf_token_env = "CARGO_MANIFEST_DIR"`),
  and the hook reports them absent, while `CARGO_PKG_VERSION_MAJOR` (set at runtime by cargo test and
  nextest, non-empty, named by no config key) is reported present. The test asserts these preconditions with `std::env::var_os`
  (a read, not a write).
- **`bug.rs`.** `bug_submit::gh_ready` and `file_with_gh` gain a `path: Option<&OsStr>` parameter
  set on the `Command` with `.env("PATH", …)` when given (std's `Command` resolves a bare program
  name against the child's `PATH` when it is overridden). `ui/commands/bug.rs` reads `PATH` through
  `(self.env)("PATH")` instead of `std::env::var_os`, and passes it on. The test drops `set_var`
  and puts `PATH` into `World.env` (absent for the URL fallback, the fake-`gh` directory for the
  `gh` path); the "one test because it changes PATH" doc line goes, and the test splits into its
  three scenarios.

After this, `rg -n 'env::(set|remove)_var' rust` finds nothing in tests.

## Implementation Steps

1. **Testkit modules.** Add `guardian.rs`, `openai.rs`, `fs.rs`, `io.rs`, `claude_cli.rs` with unit
   tests; the `tracing` feature; update the crate doc. Add the testkit dev-dependency to
   `fontaine-evals/Cargo.toml` and enable `features = ["tracing"]` in `fontaine-sdk`'s.
2. **Verdicts.** Replace every builder in Current State (including the inline ones in `ollama_schema.rs`,
   `embed.rs`, `acp.rs`, `parallel_agents.rs`) with the testkit one; delete
   `pipeline.rs`'s three and the duplicates; update the five `"deny: "`/`"escalate: "` assertions;
   remove now-unused imports.
3. **Completion bodies.** Route the 17 hand-written bodies through `openai::*`.
4. **Claude harness.** Move the shared part to `Profile`; slim both `Claude` structs.
5. **Small helpers.** Delete the four `no_env` copies (and their unused `OsString` imports);
   replace the `write` copies (tests and the two `src` unit-test modules) with `fontaine_testkit::fs::write`
   (the root-joined variants in `containment.rs:9` and `grep_ls.rs:12` are deleted and their call sites
   become `fs::write(&root.join(rel), …)`; `core_common` and `fontaine/tests/common` keep a
   `pub use fontaine_testkit::fs::write` so existing `common::write` importers do not change);
   replace the five shared buffers with `SharedBuf` (`World::run_linear` takes a `SharedBuf` instead
   of `Rc<RefCell<Vec<u8>>>`, so its callers `sessions.rs:327`, `todos.rs:88`, `tui.rs:2040` and
   `tui.rs:2179` change); add `Recording` to `core_common` and replace
   the twelve approver copies.
6. **Answer grace.** `DriveOptions::answer_grace`, `App::answer_grace`, `App::key_now`, dispatch
   through `handle_key_at`; World default zero plus `with_answer_grace()`; drop the sleeps in
   `wait_for_prompt`, `wait_for_live_prompt`, `bug.rs`, `app.rs`, `client_ui.rs`, and the spawned
   600 ms sleep in `src/ui/tests.rs:1722`.
7. **Idle barrier.** `DriveOptions::on_park`, called before the idle `select!` (the exhaustive
   `DriveOptions` sites in `fontaine-tui/src/lib.rs` are the destructuring in `drive` (~487-496) and the
   literal in `run` (~984-1015), which passes `ANSWER_GRACE` and `None`); `Ui::quiesce`;
   replace the fixed sleeps per the rule in Design §6.
8. **`set_var`.** The three changes in Design §7, including the `bug_submit` signature change and
   its existing unit tests (`bug_submit.rs:300-325`).
9. **Docs.** See Documentation.

## Files to Modify

- `rust/fontaine-testkit/{Cargo.toml, src/lib.rs}`, new `src/{guardian,openai,fs,io,claude_cli}.rs`
- `rust/fontaine-evals/Cargo.toml`, `rust/fontaine-evals/tests/{common/mod.rs, live.rs}`
- `rust/fontaine-sdk/Cargo.toml`; `rust/fontaine-sdk/tests/core_common/{mod.rs, pipeline.rs, claude_cli.rs}`,
  `guardian_common/mod.rs`, and the SDK test files named in Current State (including `containment.rs`,
  `grep_ls.rs`, `claude_subscription.rs`)
- `rust/fontaine-sdk/src/core/bug_submit.rs`, `src/core/plugin_ops/tests.rs`,
  `src/core/providers/claude_subscription/context/tests.rs`
- `rust/fontaine/tests/{common/mod.rs, auto_headless.rs, headless_tools.rs, afk.rs, parallel_agents.rs,
  claude_subscription.rs, telemetry_otlp.rs, windows_without_git_bash.rs, plugin.rs}`,
  `rust/fontaine/src/plugin_auto_update/tests.rs`
- `rust/fontaine-tui/src/{shutdown.rs, lib.rs, app.rs, elicitation.rs, ui/mod.rs, ui/commands/bug.rs, ui/tests.rs, remote/client_ui.rs}`
- `rust/fontaine-tui/tests/common/{mod.rs, routed.rs}` and the test files named in Design §6, `setup.rs`, `bug.rs`, `sessions.rs`, `todos.rs`, `tui.rs`
- `docs/architecture.md`, `tasks/design/testing.md`, `tasks/fontaine_harness_plan.md`

## Trade-offs

- **Injectable grace vs per-prompt `settle()`.** The issue suggests `Approval::settle()` like
  `question.rs` has; a `#[cfg(test)]` method is invisible to integration tests, and the 450 ms wait
  is mostly in integration tests. One `App`-level setting, applied where keys are dispatched,
  covers both test kinds and every prompt type without touching the prompts.
- **`start_paused` for the schedule tests.** Rejected: the schedule tests are multi-thread, wait on
  real child processes (`sleep 1`) and real wiremock I/O, and the grace is `std::time::Instant`;
  auto-advance would fire the 10 ms poll timeouts while the app waits on real I/O. The idle-pass
  barrier gives the same determinism without a paused clock.
- **Re-executing the test binary with a modified environment** would keep the `set_var` tests
  byte-for-byte, but is a new mechanism; passing the environment explicitly (the issue's fix) and
  using variables Cargo already sets suffices.
- **Unify the four scripted endpoints.** Not done: their semantics differ (sequential with failure
  modes, routed two-wire streaming with serve hooks, content-matched with stalls, a reduced routed
  copy), the issue marks the shared endpoint optional, and sharing their body builders removes the
  duplicated wire shapes, which is where the drift was.

## Decisions

- Implementation: the `!sleep`/`/compact` "let something start" waits in `tui.rs` wait for the idle hint to leave the live area (`wait_until_live`), since those runs show no tool row to wait on.
- Implementation: `bug.rs` puts `PATH` into `World.env` per scenario, and `gh_ready`/`file_with_gh` treat an absent `PATH` as "no gh" in the UI without spawning.

## Documentation

- `docs/architecture.md:16,35`: the testkit's description lists its helpers and its one optional
  feature, still "depends on no other Fontaine crate".
- `tasks/fontaine_harness_plan.md`: the workspace layout (~line 240) describes the testkit's new
  helper modules and optional `tracing` feature, and the crate graph (~line 259) adds `fontaine-evals`
  to its dev-dependents.
- `tasks/design/testing.md`: a short "Shared test helpers" paragraph (what lives in the testkit,
  what in `core_common`, and why), and two rules: tests never call `set_var`/`remove_var` (pass the
  environment instead), and TUI tests never wait a fixed time for "nothing happened" (use
  `quiesce`) or for an answer grace (it is off in the test world).

## Testing Strategy

- Unit tests in the testkit: each builder's JSON shape (keys, explanation format, `hard_deny`,
  `arguments` serialized as a string), `fs::write` creating missing parents, `SharedBuf` text,
  `Profile::log` dropping a trailing incomplete line and parsing complete ones.
- `App` unit test: with `answer_grace = ZERO` an approval answers on the first key; with the
  default it ignores a key pressed at once (the existing grace tests keep covering the prompts).
- The TUI barrier is exercised by the converted tests themselves; one test pins `quiesce`'s
  contract: after `clock.advance` past a scheduled task's time, `quiesce()` returns only after the
  task's turn has run (asserted without any sleep).
- `bug_submit` unit tests (`#[cfg(unix)]`, like the existing fake-`gh` tests; the existing tests with
  absolute program paths cover `path = None`): a fake `gh` in a temp dir found via the `path`
  argument by bare name `gh`, and a negative case where `path` points at an empty dir → not ready.
- The converted `set_var` tests keep their assertions (scrubbed variables absent, kept one
  present, URL fallback vs `gh` filing).
- The whole workspace's `cargo test`, clippy, fmt and doc steps from AGENTS.md; and
  `rg -n 'env::(set|remove)_var' rust` empty.

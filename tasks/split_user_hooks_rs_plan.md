# Split core/user_hooks.rs by Responsibility Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1003

## Overview

`rust/fontaine-sdk/src/core/user_hooks.rs` is 2,423 lines mixing hook transport, answer parsing,
the permission-hook adapters and four event-family gates, and each gate carries its own copy of
the same builder (`plugins` + `with_plugins` + `bare` + `is_empty`). Split the file into
submodules along those seams, give the four gates one shared hook-set type, build
`LifecycleHooks` before it is wrapped in its `Arc`, and move the inline tests to their own file.
No behaviour change, but removing the public `LifecycleHooks::{bare, with_plugins, with_guardian}` in favour of a builder is a breaking change for SDK embedders.

## Current State

Line numbers are of `user_hooks.rs` today.

- Module doc, imports, `TARGET`, the public consts `DEFAULT_TIMEOUT_SECS`, `PROJECT_DIR_VAR`,
  `CONTEXT_CAP_CHARS`, `STOP_CONTINUATION_CAP`, and the private `PROMPT_HOOK_PREAMBLE` (:1-70).
- Transport: `HookProcess` + `HookOutput` + `HookProcess::run` (:78-146); `GuardianSlot`,
  `UsageSink`, `HookDeps` (:149-179); `exit_text`, `interpolate` (:302-322); `HttpSpec`,
  `PromptSpec`, `PromptVerdict`, `HookTransport`, `CallbackHook` (+ `Debug`), `Handler` and its
  `answer`/`object` (:349-449); `HttpSpec::post` (:471-512); `JUDGE_DEADLINE_MARGIN`,
  `PromptSpec::ask` (:514-594).
- Answer parsing: `Answer` and its impl (:187-282), `cap_context`, `hook_note` (:285-300),
  `discards_system_message` (:596).
- `UserHook` (:610-795): construction (`new`, `callback`), `wait_for_model`, `id`, `matcher`,
  `label`, `answer`, `answer_within`, `matches_value`, `block_text`, `run_told`.
- Event wire helpers: `Wire`, `base_event`, `base_fields` (:796-839) used by the adapters and
  `PostHookStage`; `session_event` (:841) used by `SubagentGate` and `LifecycleHooks`.
- Permission-hook adapters: `impl PreToolUseHook / PermissionDeniedHook / ElicitationHook for
  UserHook` (:867-1092).
- Gates: `PostHookStage` + `impl ResultStage` (:1099-1252); `TeamEvent`, `TeamGate` + `impl
  QualityGate` (:1253-1377); `Streak` (:1396-1413); `SubagentGate` + `impl LifecycleGate`
  (:1415-1554); `PromptGate`, `CompactGate` (:1564-1581); `LifecycleHooks` / `LifecycleInner`
  (:1583-1914).
- Construction from config: `HookConfigError` (:1916-1936), `layered` (:1938-1950),
  `PluginLayer`, `LivePlugins`, `HookLayer` (:1952-1976), `BuiltHooks` (:1978-2054), `build`,
  `build_layer` (:2055-2114). Tests from :2116.

The four gates' builder copies, and how they disagree:

| Gate | `plugins` | `with_plugins` | `bare` | `is_empty` |
|---|---|---|---|---|
| `PostHookStage` | field | yes | yes | yes (checked in `setup.rs` `result_pipeline`) |
| `TeamGate` | field | yes | **none** | none |
| `SubagentGate` | field | yes | yes | yes (no caller) |
| `LifecycleHooks` | in `Arc<LifecycleInner>` | via `Arc::get_mut(..).expect(..)` | same | `has(event)` instead |

`LifecycleHooks::bare`, `with_plugins` and `with_guardian` (:1619-1659) all reach the inner state
through `Arc::get_mut(&mut self.inner).expect("the hooks are not shared before they are
installed")`. They are called in `core/agent/setup.rs:950-957` and in
`tests/lifecycle_hooks.rs` (`.bare(true)` at :385, :395; `.with_plugins(..)` at :1309).

Outside users reach these items as `crate::core::user_hooks::X` (setup.rs, reload.rs, agent.rs,
permissions, activity, run.rs, session.rs, the `fontaine` bin's `claude_compat`, the SDK
integration tests) and through `fontaine_sdk::config` (`CallbackHook`, `HookTransport`; `lib.rs:38`), also
re-exported at the crate root (`lib.rs:41`). `core.rs:97` declares `pub mod user_hooks;`.

## Design

`user_hooks.rs` stays the module root (no `mod.rs`, as in the `permissions` split) and re-exports
each submodule's public items with `pub use`, so every existing `core::user_hooks::X` path is
unchanged. Child modules see the root's private items and each other's `pub(super)` items, so
the moves only widen private items to `pub(super)`. No moved item becomes `pub` that was not
already. The one new public item is `LifecycleBuilder` (below), which makes the change to
`LifecycleHooks` breaking for SDK embedders, though behaviour is unchanged.

| File | Contents |
|---|---|
| `user_hooks.rs` (root) | module doc, `TARGET`, the four public consts, `GuardianSlot`, `UsageSink`, `HookDeps`, `UserHook` and its impl, `HookConfigError`, `PluginLayer`, `LivePlugins`, `HookLayer`, `BuiltHooks`, `build`, `build_layer`, the `mod`/`pub use` lines |
| `user_hooks/transport.rs` | `HookProcess`, `HookOutput`, `HttpSpec` + `post`, `PromptSpec` + `ask`, `PromptVerdict`, `PROMPT_HOOK_PREAMBLE`, `JUDGE_DEADLINE_MARGIN`, `HookTransport`, `CallbackHook`, `Handler` + `answer`/`object`, `interpolate`, `exit_text` |
| `user_hooks/answer.rs` | `Answer` and its impl, `cap_context`, `hook_note`, `discards_system_message` |
| `user_hooks/adapters.rs` | `Wire`, `base_event`, `base_fields`, the three permission-hook trait impls for `UserHook` |
| `user_hooks/gates.rs` | `HookSet` (below), `layered`, `session_event`, `PostHookStage`, `TeamEvent`, `TeamGate`, `Streak`, `SubagentGate`, `PromptGate`, `CompactGate`, `LifecycleHooks`, `LifecycleBuilder` |
| `user_hooks/tests.rs` | the current inline test module (moved bodies unchanged), plus the new `HookSet` tests |

`UserHook` stays in the root because transport, answer, adapters and gates all use it.
`Wire` and `base_event` are `pub(super)` in `adapters.rs`, since `PostHookStage` builds its event
with them; `Wire`'s fields become `pub(super)` too (`PostHookStage` builds it with a struct
literal). `adapters.rs` also needs `Answer::specific` and `Handler` widened to `pub(super)`.

### One shared hook-set type

In `gates.rs`:

```rust
/// What every gate keeps besides its frozen hook lists: the plugin layer a reload swaps, and
/// whether hook-added context is kept from the model.
#[derive(Clone, Default)]
pub(super) struct HookSet {
    plugins: Option<LivePlugins>,
    bare: bool,
}

impl HookSet {
    pub(super) fn with_plugins(&mut self, plugins: LivePlugins);
    pub(super) fn set_bare(&mut self, bare: bool);
    pub(super) fn bare(&self) -> bool;
    /// The frozen hooks followed by the plugins' hooks for the same event.
    pub(super) fn layered(&self, frozen: &[UserHook], pick: impl Fn(&PluginLayer) -> &[UserHook]) -> Vec<UserHook>;
    /// Whether nothing can ever run: no plugin layer (a reload may fill one later) and every
    /// frozen list empty.
    pub(super) fn is_empty(&self, frozen: &[&[UserHook]]) -> bool;
}
```

The free `layered` function becomes `HookSet::layered`, with the same body; `pick` returns a
slice, so existing picks like `|l| &l.post` coerce. Each gate replaces its `plugins` and `bare`
fields with one `set: HookSet` field (named `set` in every gate so it does not collide with
`PostHookStage`'s `hooks: Vec<UserHook>` or `LifecycleInner`'s `hooks` map). Its public builder methods keep their
signatures and become one-line forwards to the `HookSet`, so call sites in `setup.rs` and the
integration tests do not change:

- `PostHookStage::{with_plugins, bare, is_empty}` and `SubagentGate::{with_plugins, bare,
  is_empty}` forward to `HookSet`. `is_empty` passes the gate's frozen lists.
- `TeamGate::with_plugins` forwards. `TeamGate` gets **no** `bare()`. Its hooks can only block
  (`run` returns the first block reason and reads no `additionalContext`), so a bare session has
  nothing to drop. This is recorded in a doc comment on `TeamGate`, not as an unused method that
  would invite a reader to wire it. `TeamGate` keeps a `HookSet` anyway (its `bare` stays
  `false`), so all four gates share the same layering code.
- `LifecycleHooks` uses `HookSet` inside `LifecycleInner`. `hooks_of(event)` keeps its own
  body: the frozen hooks are a `BTreeMap` keyed by event, so it becomes
  `self.inner.set.layered(self.inner.hooks.get(&event).map(Vec::as_slice).unwrap_or(&[]), |l| l.lifecycle.get(&event).map(Vec::as_slice).unwrap_or(&[]))`.
  `has(event)` is unchanged.

### `LifecycleHooks` built before the `Arc`

Add a by-value builder so the `Arc::get_mut` calls go away:

```rust
pub struct LifecycleBuilder { inner: LifecycleInner }

impl LifecycleHooks {
    /// No options: what most tests and the bare-bones setup path need.
    pub fn new(hooks, state, approver) -> LifecycleHooks { Self::builder(hooks, state, approver).build() }
    pub fn builder(hooks, state, approver) -> LifecycleBuilder;
}

impl LifecycleBuilder {
    pub fn bare(mut self, bare: bool) -> LifecycleBuilder;
    pub fn with_plugins(mut self, plugins: LivePlugins) -> LifecycleBuilder;
    pub fn with_guardian(mut self, slot: GuardianSlot) -> LifecycleBuilder;
    pub fn build(self) -> LifecycleHooks { LifecycleHooks { inner: Arc::new(self.inner) } }
}
```

`LifecycleHooks::{bare, with_plugins, with_guardian}` are removed (each needed `get_mut`); this
is a breaking change for SDK embedders, and the CHANGELOG line says so. The
doc comments move to the builder methods unchanged. Call sites that change:

- `core/agent/setup.rs:950-957`: `LifecycleHooks::builder(..).with_plugins(..).with_guardian(..).bare(..).build()`.
  `setup.rs:1073` (`LifecycleHooks::new` with no options) is unchanged.
- `tests/lifecycle_hooks.rs`: the two `.bare(true)` sites (:385, :395) and the `.with_plugins`
  site (:1309) go through a new fixture method, `lifecycle_builder(hooks) -> LifecycleBuilder`.
  The existing `lifecycle(hooks)` becomes `self.lifecycle_builder(hooks).build()`, and each
  of the three sites calls `.build()`. Only fixture and call-site lines change; no assertion
  changes.

`LifecycleBuilder` is re-exported from the root next to `LifecycleHooks`.

### Tests

The `#[cfg(test)] mod tests { use super::*; ... }` block moves to `user_hooks/tests.rs`, declared
as `#[cfg(test)] mod tests;` in the root. `super::*` then reaches the root and its `pub use`
re-exports. The tests also reach moved private items (`Answer::from_object`,
`Answer::require_json`, `Answer::context`, `Answer::context_or_plain`,
`discards_system_message`, `Streak` and its `count`/`admit`). Those
become `pub(super)`. The test file adds `use` lines for the submodules (`use
super::answer::discards_system_message;`, `use super::gates::Streak;`, and so on), and also
`use` lines for the root imports the tests relied on (`OsString`, `json`, `BoxFuture`,
`CommandShell`, `HookError`, ...). In the moved tests only `use` lines are added; their bodies stay byte-for-byte.

## Implementation Steps

1. Baseline: from `rust/`, `cargo test -p fontaine-sdk --lib user_hooks` and
   `cargo nextest run -p fontaine-sdk --test user_hooks --test lifecycle_hooks` and
   `cargo nextest run -p fontaine --test headless_bare` are green.
2. Move the tests to `user_hooks/tests.rs`. Fix only the `use` lines, then build the tests.
3. Move transport items to `transport.rs`, answer items to `answer.rs`, the adapters (with
   `Wire`/`base_event`/`base_fields`) to `adapters.rs`, and the gates (with `session_event`,
   `layered`, `Streak`) to `gates.rs`. Cut each verbatim, then fix imports and visibilities
   (`pub(super)` only), adding the root `pub use` lines. Compile after each file.
4. Introduce `HookSet` in `gates.rs`, and convert `PostHookStage`, `TeamGate`, `SubagentGate`
   and `LifecycleInner` to it. Fold `layered` into `HookSet::layered` and update its callers.
   Add the "why no `bare()`" doc comment on `TeamGate`. Write the `HookSet::is_empty` /
   `HookSet::layered` unit tests in `tests.rs`.
5. Add `LifecycleBuilder` and remove the `Arc::get_mut` methods. Update `setup.rs` and the
   `tests/lifecycle_hooks.rs` fixture and call sites.
6. Run the checks in Testing Strategy. Confirm `rg 'Arc::get_mut' rust/fontaine-sdk/src/core/user_hooks*`
   finds nothing, and that the root file now holds only the items listed in the Design table.
7. Update `docs/architecture.md` if needed (see Documentation) and add the `CHANGELOG.md` line.

## Files to Modify

- `rust/fontaine-sdk/src/core/user_hooks.rs` (shrinks to the root)
- `rust/fontaine-sdk/src/core/user_hooks/{transport,answer,adapters,gates,tests}.rs` (new)
- `rust/fontaine-sdk/src/core/agent/setup.rs` (the `LifecycleHooks` builder call)
- `rust/fontaine-sdk/tests/lifecycle_hooks.rs` (fixture: `lifecycle_builder`, three `.build()`s)
- `CHANGELOG.md`

## Trade-offs

- **Shared struct + one-line forwards vs. a builder trait with provided methods**: a trait would
  remove even the forwarding lines. But each `use` site would need the trait in scope to call
  `.with_plugins()`, and `core::user_hooks` is reachable by SDK users. The struct holds the one
  copy of the logic (layering, emptiness), while each gate's public method shape stays put.
- **Builder for `LifecycleHooks` vs. a constructor taking every option**: a `new(hooks, state,
  approver, plugins, guardian, bare)` would change all nine `new` call sites (seven in tests).
  The builder changes only the three sites that set options, and keeps `new` for the rest.

## Documentation

`docs/architecture.md:29` names `user_hooks` as a module of `core`. The module path is unchanged,
so no edit is needed unless the page lists submodules (it does not today). Add a `### Changed`
line under `[Unreleased]` in `CHANGELOG.md`, as the earlier file splits did, citing #1003. It is
marked `**Breaking:**` and names the removed `LifecycleHooks::{bare, with_plugins,
with_guardian}` and their replacements `LifecycleHooks::builder` / `LifecycleBuilder`.

## Testing Strategy

Pure refactor, covered by the existing suite. The inline unit tests (now in `tests.rs`) keep
their bodies, and `tests/user_hooks.rs`, `tests/lifecycle_hooks.rs`, `tests/elicitation_hooks.rs`,
`tests/permissions_delegate.rs`, `tests/project_origins.rs` and `tests/afk.rs` exercise every gate
end to end against real command and `wiremock` HTTP hooks. That includes the bare path for
`LifecycleHooks` (`lifecycle_hooks.rs`) and the plugin-layer reload for each gate; the bare paths
of `PostHookStage` and `SubagentGate` are covered by `rust/fontaine/tests/headless_bare.rs`.
These must pass with no assertion edited. Run the AGENTS.md core set from `rust/`: `cargo fmt
--check`, `cargo clippy --all-targets -- -D warnings`, `IMGUI_SYS_SKIP_CC=1 cargo clippy
--all-targets --target x86_64-pc-windows-gnu -- -D warnings` (`HookProcess::run` has a
`#[cfg(unix)]` line), `cargo nextest run`, `cargo test --doc`, and `RUSTDOCFLAGS="-D warnings"
cargo doc --no-deps --workspace`. `git diff --color-moved=dimmed-zebra` confirms the moved
code is verbatim apart from visibility, the `HookSet` fields and the builder.

New unit tests in `tests.rs` for the new shared logic, since it is reachable with constructed
inputs:
- `HookSet::is_empty` is true only with no plugin layer and every frozen list empty, and false
  once a plugin layer is set, even an empty one.
- `HookSet::layered` returns the frozen hooks followed by the plugin layer's hooks, and only
  the frozen hooks with no layer.

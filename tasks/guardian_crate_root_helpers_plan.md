# Guardian Crate-Root Helpers Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/929

## Overview

The SDK's `guardian` module must not depend on `core`, `tools` or `agents`. The boundary test in
`fontaine-sdk/src/lib.rs` enforces that by searching for the text `crate::tools` (and the other two),
so the guardian slips past it by importing `tools::error_chain::chain` through its crate-root
re-export `crate::chain`. And because the guardian cannot name `tools::lock`, its strict locks are
hand-rolled `.lock().expect(..)` rather than the shared poison-policy helpers. This plan moves
`error_chain` and `lock` to dependency-free crate-root modules (as `procgroup` already is), points
the guardian at them, and replaces the text search with an allow-list of crate-root names each
layer may reach, so an alias through the crate root can no longer hide a dependency.

## Current State

- `fontaine-sdk/src/lib.rs:20`: `pub use tools::error_chain::chain;` (a public, documented crate-root
  item; also used by the `fontaine`, `fontaine-tui` and `fontaine-evals` crates).
- Guardian uses of `crate::chain`: `guardian/guardian.rs:14`, `guardian/scanner.rs:22`,
  `guardian/structured.rs:24`, `guardian/composition/mod.rs:25`, `guardian/composition/eval.rs:16`,
  `guardian/scanner/pg2.rs:18`, `guardian/screen.rs:593` (tests), `guardian/systemone.rs:262` (tests).
- Raw strict locks in the guardian, on state that feeds a verdict or a spend tally:
  - `guardian/guardian.rs:321,394` — verdict cache.
  - `guardian/structured.rs:155,162` — usage tally.
  - `guardian/composition/eval.rs:131,246,261` — the composition read table (the middle one in
    `finish_reads`).
- `tools/error_chain.rs` and `tools/lock.rs` depend only on `std`.
- `tools.rs:27`: `pub use crate::procgroup;`, a reverse shim from the move of `procgroup` to the
  crate root. Callers still going through it:
  `core/agent/mcp_supervisor.rs:523,535`, `core/providers/claude_subscription/cli.rs:31`,
  `core/statusline/mod.rs:17`, `core/user_hooks.rs:31`, `tools/lsp/client.rs:37`,
  `tools/mcp/servers.rs:458` (doc link), `tools/websearch.rs:22`, `tests/mcp_registration.rs:433`.
- Boundary test (`lib.rs`, `mod boundary`): `uses(root, module)` flags a line containing
  `crate::{module}` or a `use crate::{..}` group naming it. It never looks at what a crate-root
  name resolves to.
- The crate-root names the guardian reaches today: `guardian`, `procgroup`, `cost`, `chain`.
  `tools` reaches `tools` and `procgroup`; `agents` reaches `tools`, `agents` and `guardian`.
- `docs/architecture.md:46` describes the layering and names `procgroup` as the shared
  dependency-free crate-root module; `AGENTS.md` names `procgroup` likewise and points readers at
  `tools::error_chain::chain` and `tools::lock::{lock, read, write}`.

## Design

### Module moves

- `git mv src/tools/error_chain.rs src/error_chain.rs` and `git mv src/tools/lock.rs src/lock.rs`;
  declare `pub mod error_chain;` and `pub mod lock;` in `lib.rs`. Contents unchanged (tests move
  with them).
- `tools.rs` replaces `pub mod error_chain;` / `pub mod lock;` with
  `pub use crate::{error_chain, lock};`, so the ~200 existing `crate::tools::error_chain` /
  `crate::tools::lock` / `fontaine_sdk::tools::…` callers keep compiling unchanged.
- `lib.rs` re-export becomes `pub use error_chain::chain;` — the public `fontaine_sdk::chain` path
  is unchanged.

### Guardian call sites

- Every `use crate::chain;` / `crate::chain(..)` in `src/guardian` becomes
  `crate::error_chain::chain`.
- The seven raw strict locks use `crate::lock::lock(&mutex, "<what>")`. The verdict-cache and
  usage-tally panic texts are unchanged; the read table's becomes
  `"the read table lock is not poisoned"` (no test matches it).

### Drop the procgroup reverse shim

Point each listed caller at `crate::procgroup` (or `fontaine_sdk::procgroup` in the integration
test) and remove `pub use crate::procgroup;` from `tools.rs`. `fontaine_sdk::tools::procgroup`
stops existing; no crate outside `fontaine-sdk` uses it.

### Boundary test: allow-list of crate-root names

Replace the per-module denylist search with an allow-list. A helper collects, for every `.rs`
file under a root (a directory or a single file), each crate-root name it reaches:

- the identifier right after every `crate::` in code (comment-stripped as today); a `{` there is
  left to the group rule below, and any other non-identifier (a `*` glob) is reported as the name
  `*`, which no row allows, and
- the first path segment of each top-level member of every `crate::{..}` group, whatever precedes
  it (`use`, `pub use`, `pub(crate) use`); multi-line groups are joined as today, and the group is
  split on commas at brace depth 1 only, so a nested `a::{b, c}` yields `a`.

Then:

| Root | Allowed crate-root names |
|---|---|
| `src/guardian` (and `guardian.rs`) | `guardian`, `procgroup`, `cost`, `error_chain`, `lock` |
| `src/tools` (and `tools.rs`) | `tools`, `procgroup`, `cost`, `error_chain`, `lock` |
| `src/agents` (and `agents.rs`) | the guardian row's names plus `tools`, `agents` |
| `src/procgroup.rs`, `src/cost.rs`, `src/error_chain.rs`, `src/lock.rs` | none except itself |

Any other name — `core`, a crate-root re-export like `chain`, `AfkReport`, `EnvLookup`, or a
wrapper module like `permissions`/`config` that re-exports `core` — fails the test with the file
and line, and a message saying shared helpers belong in dependency-free crate-root modules. A new
shared helper is added by creating such a module and extending the list, which is a reviewed
diff, not a silent alias.

The existing `the_group_check_sees_every_member` test becomes a test of the name extractor
(`use crate::{agents, core};` yields both; a multi-line group yields its members' first
segments; a nested `use crate::{a::{b, c}, d};` yields `a` and `d`; `pub use crate::{core};`
yields `core`; `use crate::*;` yields `*`; `crate::guardian::x` yields `guardian`; text in a `//`
comment yields nothing).

Known limit, unchanged from today: a `super::super::…` path climbing from `guardian/` to the
crate root is not tracked. No such path exists in the guardian today.

## Implementation Steps

1. Move `tools/error_chain.rs` and `tools/lock.rs` to the crate root (`git mv`); update `lib.rs`
   (`pub mod error_chain; pub mod lock;`, `pub use error_chain::chain;`) and `tools.rs`
   (`pub use crate::{error_chain, lock};`).
2. Switch the eight guardian `crate::chain` uses to `crate::error_chain::chain`.
3. Switch the seven raw guardian locks to `crate::lock::lock`.
4. Point the procgroup-shim callers at `crate::procgroup` / `fontaine_sdk::procgroup`; delete the
   shim in `tools.rs`.
5. Rewrite `mod boundary` in `lib.rs` to the allow-list check described above, keeping one test
   per layer plus one for the dependency-free helper modules, and the extractor unit test.
   Confirm the new test fails on the pre-fix tree (e.g. temporarily re-add a `crate::chain`
   use in a guardian file) before relying on it.
6. Docs: update `docs/architecture.md:46` to name `procgroup`, `cost`, `error_chain` and `lock` as
   the dependency-free crate-root modules `tools`, `agents` and `guardian` may share, and that the
   test enforces an allow-list of crate-root names. Update `AGENTS.md`'s module-boundary bullet and
   the error-handling/lock-poisoning bullets to the crate-root paths
   (`fontaine_sdk::error_chain::chain`, `fontaine_sdk::lock::{lock, read, write}`). In
   `rust/fontaine-sdk/README.md` (Stability), add `procgroup`, `error_chain` and `lock` to the
   public modules that carry no stability promise.
7. Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test -p fontaine-sdk`,
   `cargo check --workspace --all-targets` (the other crates use the re-exported paths),
   `cargo clippy --all-targets --features fontaine/pg2 -- -D warnings` (compiles `scanner/pg2.rs`)
   and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --features fontaine/pg2`
   (checks the rewritten intra-doc link).

## Files to Modify

- `rust/fontaine-sdk/src/lib.rs`
- `rust/fontaine-sdk/src/tools.rs`
- `rust/fontaine-sdk/src/error_chain.rs` (moved from `src/tools/error_chain.rs`)
- `rust/fontaine-sdk/src/lock.rs` (moved from `src/tools/lock.rs`)
- `rust/fontaine-sdk/src/guardian/{guardian,scanner,structured,screen,systemone}.rs`,
  `src/guardian/composition/{mod,eval}.rs`, `src/guardian/scanner/pg2.rs`
- `rust/fontaine-sdk/src/core/agent/mcp_supervisor.rs`,
  `src/core/providers/claude_subscription/cli.rs`, `src/core/statusline/mod.rs`,
  `src/core/user_hooks.rs`, `src/tools/lsp/client.rs`, `src/tools/mcp/servers.rs`,
  `src/tools/websearch.rs`, `tests/mcp_registration.rs`
- `docs/architecture.md`, `AGENTS.md`, `rust/fontaine-sdk/README.md`

## Trade-offs

- **Allow-list of crate-root names vs. a denylist built from `lib.rs`'s re-exports.** A denylist
  has to parse `lib.rs` and the inline `permissions`/`config` modules, and silently misses any
  new alias form (a glob re-export, a new wrapper module). An allow-list fails closed: anything
  not named is rejected, matching the guardian's own fail-closed posture. Its cost — editing the
  list when a new shared helper module is added — is exactly the review step we want.
- **Keep `tools::error_chain`/`tools::lock` re-exports vs. rewriting every caller.** ~200 call
  sites across four crates; the re-export keeps this diff reviewable and the paths remain
  correct. The procgroup shim, with 9 callers, is cheap to finish, so it goes.
- **Move vs. duplicate the helpers into the guardian.** Duplication would recreate the drift the
  lock helpers exist to prevent.

## Documentation

`docs/architecture.md` (layering paragraph), `AGENTS.md` (module-boundary, error-chain and
lock-poisoning bullets) and `rust/fontaine-sdk/README.md` (Stability: the new public modules). The changelog entry is added at PR time.

## Testing Strategy

- The rewritten boundary tests are the regression test for this bug: verified to fail against the
  pre-fix guardian (`crate::chain`) and pass after.
- Name-extractor unit test covering single names, groups, multi-line groups and comments.
- The moved `error_chain` and `lock` unit tests run unchanged from their new location.
- Workspace build + full `fontaine-sdk` test run confirm no caller broke.

## Decisions

- 2026-12-15: The procgroup reverse-shim removal stays in scope: the issue asks for it as related
  cleanup, and it is small.

## Open Questions

None.

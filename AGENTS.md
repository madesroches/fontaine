# AGENTS.md

This file provides guidance to AI coding agents when working with code in this repository.

The master tracking plan is the source of truth: `tasks/fontaine_harness_plan.md` — it holds the
Phase Tracker, workspace layout, and the `## Decisions` section, which records every deliberate
deviation from Claude Code, grouped into one subsection per subject. The cross-cutting design
(permission pipeline, config, sessions, observability, platforms, testing strategy) lives in topic
docs under `tasks/design/`, indexed from the master's `## Design docs`; `research/` holds the
companion analysis docs the plan is grounded in, including `research-claude-code-parity.md`
(Claude Code feature matrix). Backlog features not in the plan are GitHub issues
(`gh issue list`); a `phase-N` label means "can be taken after phase N", not
part of that phase's definition of done, and the plan's Decisions win over issue text. All phases (0–6)
are done; their plans (`phase0_scaffold.md` … `phase6_hardening.md`) are archived under
`tasks/completed/phases/` as the record of each phase's design excerpt, steps, tests and
definition of done. Remaining work is tracked as GitHub issues; the ones that gate the first
release carry the `release-blocker` label. New work gets its own plan in `tasks/`, moved to
`tasks/completed/` when it ships. Read the master and design-doc sections you touch before
changing design.

## Critical Rules

- **Pushing a work branch and opening a PR need no instruction** — this project is AI-first, and
  the maintainer's review of the PR is the gate. Never push to `main`, never push tags, and never
  `git push --force` without a direct, unambiguous instruction.
- **NEVER commit directly to `main`** — always work on a branch.
- **Commit messages**: never include AI-generated credits or co-author tags.
- **Unless asked, don't amend commits.**
- **When in doubt, do as Claude Code does.** Fontaine copies Claude Code's documented
  semantics at analogous design points. Any deviation must be recorded as a dated line in the
  plan's `## Decisions` section with a one-line reason — never deviate silently. Add the line at
  the end of its subject's subsection (see the section's intro), never at the end of the section.
  When unsure what Claude Code does, run `claude -p` to observe it directly rather than
  guessing.

## Security invariants (do not weaken)

These are load-bearing properties of the product; breaking one is a correctness bug even if
all tests pass:

- **The guardian is fail-closed on every non-verdict outcome**: error, timeout, unparseable
  output, low confidence on a destructive class → Deny.
- **No config value disables the guardian.** No zero-guardian mode ships; containers get
  `[guardian] profile = "minimal"`, never off. The one exception is the interactive-only,
  session-scoped `/guardian-disable` command (see the floor invariant below): it is not config,
  not a mode, never persisted, never settable from project scope, and never inherited by a
  subagent.
- **The deterministic floor (`deny → ask → protected-path`) gates EVERY mode** — no mode,
  flag, or verdict reaches past it. No regex matching on tool arguments anywhere. The one
  deliberate exception is `/guardian-disable`: after an explicit confirmation in the terminal UI
  (a remote device attached with `fontaine attach` can never run it or answer its confirmation)
  it turns the guardian and the floor off for the current session only, until `/guardian-enable`,
  as a development escape hatch; it is blocked in headless runs, is not inherited by subagents,
  and every toggle is recorded in the ledger and the audit log. The record of this deviation
  lives in the master plan's Decisions.
- **The fast path is earned by Fontaine-enforced workspace containment, not by a label.**
  Read-only ≠ safe; MCP-declared `readOnlyHint` never skips the guardian. There are six
  exceptions. The composed guardian's allow: `allow_below` in a user-scope
  `[guardian.composition]` script, such as the `screen` preset's `allow_threshold` (a
  hosted Jev screen with a margin for its nondeterminism, or on a local model a steering-hardened
  one), a verdict of the composed guardian and never before the floor, and never for a call with a
  non-empty `critical_deletions`. And in `auto`, after the
  floor and hooks, file-tool and fully parsed shell edits and deletions (`sed -i`, `mkdir`, `mv`,
  `rm` of files, local git steps) of any file in the primary root, tracked by git or not
  (`tracked_edit`, `shell_edit`), and file-tool writes into the session scratch directory (`scratch_write`);
  instruction files, `.github/`, hook-runner config, secret files and persistence locations (`.envrc`, `.ssh/`,
  `.config/`, `.cargo/` and the like) are excluded, a primary root that holds the home directory gets neither tier,
  git that cannot be read fails closed, and project scope can only switch them off. And in every mode, an `agent` spawn whose
  Fontaine-computed toolset holds only read-only, non-destructive tools (plus the coordination tools, and `agent`, `job_output` and `job_cancel`)
  takes the read-only fast path; MCP tools never count as read-only for this. And every other
  `agent` spawn, after the floor, is never guardian-judged (`spawn`): `auto`/`afk` allow it,
  `manual`/`acceptEdits` ask; each call the child makes is still gated. And in every mode, `send_message`, `board_update` and `subagent_handback`,
  after the floor, hooks and rules, are never guardian-judged (`coordination`). And in every mode,
  `draft_bug_report`, after the floor, is never guardian-judged (`bug_draft`): it only writes a
  redacted draft to the data dir and does no network I/O; filing the report is user-only. See the master plan's Decisions.
- **A child subagent's effective mode is never looser than its parent's.**
- **Project-scope config can only tighten** (deny/ask additions); loosening keys are
  user-scope only. Project-defined executables (MCP servers, hooks, skill commands) load as in
  Claude Code; they can tighten a permission decision but never loosen one.
- **Every registered tool must have a risk class** — keep the choke-point test green.

## Project layout

- Root directories are only `rust/`, `evals/`, `analytics/`, `docs/`, `tasks/`, `research/` (plus `.github/`);
  root files are `README.md`, `LICENSE`, `CHANGELOG.md`, `CONTRIBUTING.md`, `AGENTS.md`,
  `SECURITY.md`, `.gitignore`, `.ignore`.
- The Cargo workspace lives at `rust/Cargo.toml` (micromegas convention) and **every crate
  sits directly under `rust/`**: `fontaine` (bin), `fontaine-sdk` (the embeddable agent; its
  `core`, `tools`, `agents` and `guardian` modules hold what were four crates, and its crate root
  is the one documented, semver-stable surface), `fontaine-tui`, `fontaine-remote` (iroh transport
  for `fontaine attach` and `/remote`; core-free), `fontaine-android` (the Android remote-control
  app: a portable part tested on every OS and an Android-only layer behind
  `cfg(target_os = "android")`; depends on `fontaine-remote` only), `fontaine-evals`,
  `fontaine-testkit` (dev-only test helpers).
- The core is built on the **rig** crate family (`rig-core` / `rig-agent` / `rig-memory` /
  `rig-tools` / `rig-rmcp`, `rig-cassette` for dev tests), **pinned to exact versions**.
  No custom provider layer; no custom agent loop or history management. Do not adopt rig's
  Bevy-based `rig-harness` / `rig-tui`.
- Keep the SDK's `guardian` module dependency-light and free of `core`/`tools`/`agents` imports (it may use the dependency-free crate-root `procgroup`)
  (test-enforced); `tools` and `agents` likewise never import `core`.
- `docs/` is the standalone, website-ready home for all product documentation (one topic per
  page; `README.md` stays a thin front door; links leaving `docs/` are absolute GitHub URLs and
  every page is listed in both `docs/SUMMARY.md` and `docs/index.md`). Documentation is a
  per-phase deliverable — every phase plan ends with a docs step; ship doc updates with the
  feature they describe.
- The plan is greenfield: check the Phase Tracker in the master plan and the owning phase plan
  (phases 0–6) before starting work, and don't jump ahead of the phase currently being built.

## Code Style

- Use Unix line endings (LF) in all files.
- **Comments are for *why*, not *what*.** Names and code should make behavior clear; only
  comment non-obvious constraints, deliberate tradeoffs, and gotchas. Default to no comment.
- **Don't cite plan section numbers, phase labels, or analysis-doc names in code comments or
  in `docs/`.** Docs and comments describe current behavior, not the history of how it got
  there. Such citations belong in `CHANGELOG.md` and the plan itself.

## Error handling

- Typed error enums only where a caller dispatches on the kind: exit codes, retry, fail-closed
  classification. Everywhere else, carry context as a chain (a `source()`), not a flattened
  `String`.
- Keep the cause as `source()`; never `format!("{e}")` an error into another error's message.
  Render the full chain once, where the error reaches a human, with
  `fontaine_sdk::tools::error_chain::chain`. The exception is wrapping a third-party error whose own
  type drops `source()` (rig's `ProviderError::Http`): its chain may go into Display, as
  `CausedClient` does.
- `expect("why this cannot fail")` instead of `unwrap()` outside tests. An invariant panics
  loudly rather than falling back silently.
- Don't swallow errors. A failure the user would care about (audit, ledger, config, credentials)
  reaches them through `Approver::warn` at least once; core reports warnings through the
  `Approver` (whose default implementation writes to stderr) rather than writing to stderr directly.
  `let _ =` is only for best-effort cleanup and sends to closed channels.
- Lock poisoning: a lock whose contents feed a permission or guardian decision, a spend tally, the
  model in use or a durable record panics on poison (`fontaine_sdk::tools::lock::{lock, read, write}`);
  only display or advisory state recovers (`lock_recovering` and kin), with a one-line reason at
  the call site. Don't write `unwrap_or_else(|e| e.into_inner())` anywhere else.
- Error text may explain a Deny, never change it.

## Testing

- **Unit and integration tests never touch live APIs.** Use `rig_core::test_utils`
  deterministic completion models, `wiremock` for provider endpoints, and `rig-cassette`
  record/replay for full agent runs in CI.
- The eval harness in `evals/` runs manually / nightly against live guardian models — it is
  **not** a CI gate.
- `claude -p` may be run manually or from `evals/` to capture Claude Code baselines and
  compare Fontaine's behavior as features land — never from unit/integration tests or CI. The
  `claude-subscription` provider runs the official CLI as its production model transport; its tests
  use the portable fake `claude_cli_double`, never the real binary, and live qualification is manual.
- Integration tests drive the core through the headless `fontaine -p` surface.
- Terminal layout bugs (live area, scrollback) must be reproduced in a real tmux, not only in
  `TestBackend`: see `tasks/design/testing.md`, "Reproducing terminal layout bugs".
- New shell-pre-classifier behavior must keep the soundness property: anything it cannot
  fully parse as one simple command falls through to the guardian (see the golden adversarial set
  in `tasks/design/testing.md`).
- **Flaky tests are not tolerated.** A test that fails even once, under load or not, is a bug in
  the test or the code. Never dismiss it as a load flake, rerun until green, or paper over it with
  a longer timeout or a retry. Fix the root cause in the same change if you can; otherwise open a
  GitHub issue with the failure output before moving on, and say so in the PR.

## Essential Commands

From `rust/`:

- `cargo fmt --check` / `cargo clippy --all-targets -- -D warnings` / `cargo test --no-run` /
  `../.github/scripts/check-examples-fresh.sh` / `cargo nextest run` / `cargo test --doc` /
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace` / `cargo deny check` /
  `cargo run -p fontaine-evals -- --dataset ../evals/dataset --guardian fixture --sequences ../evals/sequences/afk.jsonl`
  and the same with `--profile minimal` (without `--sequences`) and with `--guardian none` (without
  `--sequences`) — the core CI steps; the two
  `fixture` evals, the "Release signing" step and the pg2 clippy/rustdoc run on Linux only (Windows runs `cargo check --features fontaine/pg2`; the pg2 tests run nightly in `pg2.yml`, not per PR), everything else on both
  OSes. `dist plan` runs once per PR in `release.yml`'s `plan` job. The master plan's workspace layout
  lists the full `ci.yml` step set. The shared CI setup (toolchain, Cargo env, cache, Android build)
  lives in `.github/actions/`.
- The Linux `sdk-compat` job: `npm ci` in `rust/fontaine/tests/sdk_compat/ts`, a hashed `pip install` in
  `rust/fontaine/tests/sdk_compat/py`, then `FONTAINE_SDK_COMPAT=required cargo test -p fontaine --test
  claude_sdk_compat`.
- `.github/scripts/check-pinned-actions.sh` (from the repo root) — fails any `uses:` in the workflows or
  `.github/actions/` not pinned to a full commit SHA (run by the `changes` job).
- `.github/scripts/docs-site.sh <dir>` (from the repo root) — builds the docs site and checks its links (Linux; needs
  `mdbook` and `lychee`).
- `IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings` — local compile check
  of the Windows code (the toolchain file installs the target).
- `RIG_PROVIDER_TEST_MODE=record cargo test -p fontaine --test cassettes` —
  re-record cassettes (needs live provider keys; a human step).
- `cargo run -p fontaine` — interactive TUI (`fontaine`); two bin crates, so `-p` is required.
- `cargo run -p fontaine -- -p "task"` — headless non-interactive run (CI/eval driver).
- `cargo run -p <crate> --example ...` — per-crate spikes.

## Other

- Search with the `grep` and `glob` tools, not `grep -r` or `rg` in `shell`: they skip gitignored
  paths and honor `.ignore` (which excludes `target/`), so build output never pollutes results.
  When a shell pipeline needs a search the tools cannot express, use `rg`, not `grep -r`.
- License is Apache-2.0. Rule prose adapted from Anthropic's published documentation gets an
  attribution note in `docs/guardian.md`; same for MIT-licensed LlamaFirewall prompts if
  mined. Watch the Llama 4 Community License gated-download caveat around PromptGuard 2
  (candle/safetensors tool-result scanner, `[guardian] scanner = "pg2"`) — surface it at first
  enable and keep the BYO-scanner interface.

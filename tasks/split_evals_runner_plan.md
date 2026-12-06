# Split fontaine-evals runner.rs Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/848

## Overview

`rust/fontaine-evals/src/runner.rs` is 2,056 lines. `run_score` (:590-1125) is one ~535-line
function holding flag validation, case selection, the four guardian branches (live with its
resume and sidecar, screen, none, fixture), and the summary, report and exit-code tail. The file
also holds the command-line definitions (:26-260) and summary building and printing
(:1730-1990). Split it into `runner/cli.rs`, `runner/score.rs` and `runner/summary.rs`, and break
`run_score` into named stage functions. Pure refactor: the `fixture` and `none` eval CI runs
produce byte-identical stdout, stderr and exit code, and every crate path stays as it is.

## Current State

Line numbers are of `runner.rs` today.

- Command line (:22-260): `DEFAULT_MODELS_FILE` (`pub`, unused outside the file), `ProfileArg`,
  `TransportArg`, `Cli`, `Command`, `BaselineAction`, `RunArgs`. Parsers further down:
  `forced_mode` (:526), `parse_mode` (:534), `parse_yes_no` (:540), `parse_composition_param`
  (:1979).
- Result types (:262-420): `CaseResult` (+ `infrastructure_failure`), `CascadeStep`, `Summary`,
  `Cascade`, `AllowedLatency`, `Skipped`, `Latency`, private `Report`.
- Dispatch (:422-473): `run`, then the subcommand runners `run_cache_bench` (:475),
  `run_capture` (:1502), `run_diff` (:1548).
- Shared helpers: `usage` (:548), `load_or_report` (:553), `runtime` (:569), `in_profile`,
  `matches_filter`, `glob_match` (:1584-1622).
- `run_score` (:576-1125), in order:
  1. flag validation and cascade parameters (:577-748): every `return usage(...)` check, the
     composition params, the `CascadeParams`, `screen_key`, `reference`;
  2. case loading and selection, `output::prepare` (:749-769);
  3. the guardian branch producing `results` (:771-1025): live (:777-940: connect, hosted
     thresholds, header, resume, composition, warm-up, sidecar, `score_live`), screen
     (:941-988), none (:989-1037), fixture (:1038);
  4. the tail (:1040-1125): `summarize`, `update_models`, screen analysis, `print_summary`, the
     `--mode` line, the JSON report, sidecar cleanup, `run_sequences`, the exit code.
- Scoring helpers: `run_sequences` (:1129), `score_live` (:1155), `score_screen` (:1246),
  `Reference`/`read_reference` (:1330-1374), `unscored`, `common_transport`, `progress`,
  `update_models` (:1424), `score_pipeline` (:1472), `score_fixture` (:1624), `cascade_label`
  (:1661), `CascadeParams` (:1682).
- Summary (:1698-1977): `SummaryParams`, `summarize`, `cascade_summary`, `percentile`,
  `profile_name`, `fail_line`, `print_case`, `served_line`, `print_summary`; tests
  `served_model_tests` (:1991-2056) use `summarize`, `SummaryParams` and `served_line`.
- Outside users: `lib.rs` declares `mod runner;` and re-exports `CaseResult, Skipped, Summary,
  run`; `live.rs` imports `crate::runner::{CascadeStep, CaseResult}`; `output.rs`, `report.rs`,
  `screen.rs`, `screen_report.rs` import `crate::runner::CaseResult`.

## Design

`runner.rs` stays the module root (no `mod.rs`, as the `permissions.rs` split did) and declares
three private child modules. Child modules see the root's private items, so moved code needs no
visibility widening beyond `pub(super)` for what a sibling or the root calls.

| File | Contents |
|---|---|
| `runner.rs` (root) | result types (`CaseResult`, `CascadeStep`, `Summary`, `Cascade`, `AllowedLatency`, `Skipped`, `Latency`), `run`, `run_cache_bench`, `run_capture`, `run_diff`, and the shared helpers `usage`, `runtime`, `load_or_report`, `in_profile`, `matches_filter`, `glob_match` |
| `runner/cli.rs` | `DEFAULT_MODELS_FILE`, `ProfileArg`, `TransportArg`, `Cli`, `Command`, `BaselineAction`, `RunArgs`, `forced_mode`, `parse_mode`, `parse_yes_no`, `parse_composition_param` |
| `runner/score.rs` | `run_score` and its stage functions (below), `run_sequences`, `score_live`, `score_screen`, `Reference`, `read_reference`, `unscored`, `common_transport`, `progress`, `update_models`, `score_pipeline`, `score_fixture`, `CascadeParams`, `cascade_label` |
| `runner/summary.rs` | `Report`, `SummaryParams`, `summarize`, `cascade_summary`, `percentile`, `profile_name`, `fail_line`, `print_case`, `served_line`, `print_summary`, and the `served_model_tests` module |

The root re-exports nothing new: `lib.rs`'s `pub use runner::{CaseResult, Skipped, Summary, run}`
and the `crate::runner::{CaseResult, CascadeStep}` imports keep resolving because those types stay
in the root. `DEFAULT_MODELS_FILE` stays `pub` inside `cli.rs` (the `clap` attribute needs it
there); since nothing outside reads it, it is not re-exported.

### `run_score` decomposition

The stages pass a plain struct instead of a dozen locals, and each fallible stage returns
`Result<_, u8>` (the exit code), the convention `load_or_report` and `runtime` already use. Every
check, message and side effect keeps its current order, so the first failing check still wins.

```text
run_score(args) -> u8
  ├─ validate(args)            -> Result<Plan, u8>      stage 1: all flag checks, cascade params,
  │                                                      screen key, reference (:577-748)
  ├─ select(args, &plan)       -> Result<(cases), u8>   stage 2: load, profile/filter, prepare out
  ├─ match plan.guardian:
  │    Live   → score_with_live(args, &mut plan, dataset, &mut selected)  -> Result<Scoring, u8>
  │               ├─ connect_live(...)        connect, hosted-threshold checks, label, header
  │               ├─ resume_kept(args, &header, &selected) -> Result<Vec<CaseResult>, u8>
  │               ├─ prepare_composition(...) add_composition, screen name, warm-up
  │               └─ sidecar start, then score_live (the live loop, unchanged)
  │    Screen → score_with_screen(...)
  │    None   → score_with_none(...)
  │    Fixture→ selected.iter().map(score_fixture)
  └─ finish(args, &plan, cases.len(), selected, Scoring) -> u8   stage 4 (:1040-1125)
```

- `Plan` holds what stage 1 computes and later stages read: `guardian` (`&str`), `live_spec`,
  `screen_spec`, `cascade_screen`, `cascade_script`, `composition_params`, `thresholds_given`,
  `steering_veto_set`, `stop_threshold`, `cascade: Option<CascadeParams>`, `screen_key`,
  `reference`, `profile`, and `label`.
- `Scoring` carries what the branches hand the tail: `results`, `skipped`, `live_run`,
  `screen_version`, `screen_warm_up`, `screen_framing`. The branch narrows `selected` in place as
  today (`selected = scored`).
- The live branch creates its runtime twice today (once to connect, once for composition and
  scoring); the split keeps both, since folding them is a behaviour change, however small, that
  this refactor does not take.
- `score_live`, `score_screen` and `run_sequences` move verbatim; the live loop is already its
  own function.
- The `none` branch's loop (:989-1037) becomes `score_with_none`; its `--guardian none` early
  `usage` return and the `auto` skips are preserved.

Moved code is cut verbatim; only signatures and the struct field accesses that replace locals
change. No message text, ordering, `eprintln!`/`println!` call or exit code changes.

## Implementation Steps

1. Baseline, from `rust/`: build `fontaine-evals` and capture, for each CI eval invocation
   (`--guardian fixture --sequences ../evals/sequences/afk.jsonl`, `--guardian fixture --profile
   minimal`, `--guardian none`) plus `--guardian fixture --out <scratch>/fixture.json`, the
   stdout, stderr and exit code into a scratch directory outside the repo. Also capture three
   usage-error invocations (no flags; `--guardian bogus --dataset ../evals/dataset`;
   `--guardian none --dataset ../evals/dataset --resume x --out y`).
2. Create `runner/cli.rs`; move the command-line items; `use self::cli::*` items needed by the
   root (`Cli`, `Command`, `BaselineAction`). Build.
3. Create `runner/summary.rs`; move the summary items and `served_model_tests`. Build and run
   `cargo test -p fontaine-evals`.
4. Create `runner/score.rs`; move `run_score` whole plus its helpers. Build.
5. Decompose `run_score` into `validate`, `select`, `score_with_live` (with `connect_live`,
   `resume_kept`, `prepare_composition`), `score_with_screen`, `score_with_none` and `finish`,
   per the Design. Build, clippy.
6. Re-run step 1's invocations and `diff` each output against the baseline; all must be identical.
7. Run the core CI set (Testing Strategy).
8. Add the `CHANGELOG.md` line.

## Files to Modify

- `rust/fontaine-evals/src/runner.rs` (shrinks to the root)
- `rust/fontaine-evals/src/runner/{cli,score,summary}.rs` (new)
- `CHANGELOG.md`

## Trade-offs

- **Root keeps the result types and subcommand runners** rather than a fourth `types.rs`: five
  sibling modules already import `crate::runner::CaseResult`, so keeping it in the root leaves
  their paths untouched, and the root ends near 450 lines.
- **`Result<_, u8>` stage returns** reuse the file's own convention instead of adding an error
  enum: the exit code is all the caller dispatches on, and the message is already printed by
  `usage`.
- **`run_score` stays in `score.rs`** next to its stages rather than in the root, so the root holds
  only dispatch and the subcommands the issue does not mention.

## Documentation

No `docs/` page describes the runner's internals. Add a `### Changed` line under `[Unreleased]`
in `CHANGELOG.md`.

## Testing Strategy

Pure refactor, covered by the existing suite: `cargo test -p fontaine-evals` (the integration
tests in `fontaine-evals/tests/` drive the binary for fixture, none, live-against-wiremock, screen,
baseline and report paths; `served_model_tests` move unchanged), and the core CI set from
`rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`,
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`, and the two `fixture` evals. The
issue's acceptance criterion, identical eval output, is checked by implementation steps 1 and 6.
No new tests: no behaviour is new.

# Example Builds Reuse the Workspace Test Build Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/965

## Overview

The nextest setup scripts and `fontaine_testkit::example_bin`'s nested builds compile the test
helper examples with `cargo build -p <pkg> --example …`. That command resolves features for one
package, while CI's `Build tests` step (`cargo test --no-run`) resolves them across the whole
workspace. The two disagree on shared dependencies' feature sets, so each setup script
recompiles 20–35 crates. That is about 3.5 minutes of the Test step on Linux and about 8 on
Windows. Building the examples with `--workspace --example <name>` resolves features the way the
workspace test build does, so under CI's settings every example build after `Build tests`
becomes a no-op freshness check. A CI step checks that this stays true.

## Current State

- `rust/.config/nextest.toml` defines three setup scripts, one per package:
  `build-examples-tui`, `build-examples-fontaine` and `build-examples-sdk`. Each runs
  `cargo build --profile test -p <pkg> --example …`. They are attached to the `fontaine-tui`,
  `fontaine` and `fontaine-sdk` test filters, and they run serially before any test starts. The
  comment above them says one combined `-p a -p b` build would unify features differently from
  the nested single-package build. That is why there are three scripts.
- `rust/fontaine-testkit/src/lib.rs` `build_and_copy` (around line 108) runs
  `cargo build -p <package> --example <name> --target-dir … --profile … --message-format=json-render-diagnostics`
  from every test process on first use. `artifact_executable` then picks the example's
  executable out of the JSON messages by target name.
- `.github/workflows/ci.yml` runs `Build tests` (`cargo test --no-run`) and then `Test`
  (`cargo nextest run`).
- Docs that describe the per-package scripts: the module doc of `fontaine-testkit/src/lib.rs`
  (lines 15–20) and `tasks/design/testing.md` (lines 117–130).
- Example names are unique across the workspace. Today's list: `fontaine`: exiting_mcp_server,
  fontaine_claude_cli_double, fontaine_fake_lsp, hook_marker, mcp_touch_marker, repo_mcp_server.
  `fontaine-sdk`: claude_capture_diff, claude_cli_double, embed, fake_lsp, hook_double,
  mcp_double, mcp_header_helper. `fontaine-tui`: live_area, touch_marker.

### Evidence (cargo 1.100.0, `--unit-graph`)

Each unit was compared on package, target, kind, mode, features, profile and platform:

| Build | Units | Units not in `cargo test --no-run`'s graph |
|---|---|---|
| `build --profile test -p fontaine-tui --example touch_marker` | 678 | 66 (ring, reqwest, tokio, serde, iroh, rmcp, …) |
| `build --profile test --workspace --example touch_marker` | 730 | 0 |
| `build --profile test --workspace --example touch_marker --example hook_marker --example hook_double` | 834 | 0 |
| `build --profile test --workspace --examples` | 846 | 0 |

Cargo 1.100 accepts `resolver.feature-unification = "workspace"` only behind
`-Zfeature-unification`, so it is not usable on stable.

## Design

### 1. `example_bin` builds with workspace feature resolution

In `build_and_copy`, replace `-p <package>` with `--workspace`:

```
cargo build --workspace --example <name> --target-dir … --profile … --message-format=json-render-diagnostics [--target …]
```

`--workspace --example <name>` builds only the example with that name, in whichever member
defines it. Its features resolve across every member, as `cargo test`'s do.

`example_bin(package, name)` keeps its signature. `package` still names the expected owner, and
`artifact_executable` gains a `package` filter: it accepts a `compiler-artifact` only when the
artifact's `package_id` belongs to `package`. Cargo 1.100's `package_id` is the
package-ID-spec form `path+file:///…/<dir>#<version>` when the directory name equals the
package name, and `path+file:///…/<dir>#<pkg>@<version>` when it differs. The filter accepts
both: the last path segment followed by `#<version>`, or the fragment `<pkg>@<version>`. `build_and_copy` panics when the build output has an executable artifact
for `name` but none from `package`, naming the package that did produce it, so a wrong owner
never silently runs another package's binary. `artifact_executable` returns a result that
distinguishes "found under another package" from "not found". The guessed
`profile_dir/examples/<name>` fallback stays only for a cargo that emits no matching artifact
message at all.

### 2. One nextest setup script

Replace the three scripts with one:

```toml
[scripts.setup.build-examples]
command = "cargo build --profile test --workspace --examples"

[[profile.default.scripts]]
filter = 'package(fontaine-tui) | package(fontaine) | package(fontaine-sdk)'
setup = ["build-examples"]
```

`--examples` builds every example, including `embed`, `claude_capture_diff` and `live_area`,
which no test spawns. `cargo test --no-run` already builds all of them, so they cost nothing
after `Build tests`. A single script keeps the example list in one place: a new example needs no
`nextest.toml` edit. Rewrite the comment above it: the scripts exist so that test processes
don't queue on the build lock, and `--workspace` is used so that they match the workspace test
build.

### 3. CI check that the examples are fresh

Add `.github/scripts/check-examples-fresh.sh`. It runs from `rust/` and exercises the real
setup-script command rather than a copy of it: it extracts the `command = "…"` line of
`[scripts.setup.build-examples]` from `.config/nextest.toml` (failing unless it finds exactly
one), appends `--message-format=json`, and runs it. A fixed command would not do: unit-graph
comparison shows `cargo build --profile test --workspace --examples` is fresh after
`cargo test --no-run` even on today's code, so it would not catch `-p` coming back in the
script.

It fails, naming each crate, if any `compiler-artifact` message carries `"fresh":false`. It
matches the JSON text with `grep`, so the script needs no `jq` and runs under Git Bash on the
Windows runner. `ci.yml` gains a step `Examples are fresh` (`shell: bash`) between `Build tests`
and `Test`. It pins this issue's regression: a later change that brings per-package feature
resolution back, through the scripts or a new build path, turns CI red instead of quietly
adding minutes.

The check covers the setup script. The nested `example_bin` build is pinned separately: its
cargo argument list comes from a pure function, `nested_build_args`, whose unit test asserts
`--workspace` and no `-p`. Under CI's settings (`ci.yml` sets `CARGO_PROFILE_DEV_DEBUG=0`
globally) a `--workspace --example <name>` build is a subset of the same units (see the
table), so those two together keep the nested builds fresh.

### Per-package runs (behavior change)

A per-package run (`cargo test -p fontaine`, `cargo nextest run -p fontaine-tui`) compiles its
test binaries with that package's features. The setup script and the nested builds then
compile the examples with workspace features. The first such run therefore compiles a second
copy of the dependencies that differ. Later runs are fresh, because both feature sets stay in
`target/`. Today the trade is the other way around: per-package runs are fresh and every
workspace run, including CI, pays. Workspace runs are CI's path and the documented default, so
they win.

With the workspace's default local `[profile.dev] debug = "line-tables-only"`, a nested build of
a single SDK example (`hook_double`, `claude_cli_double`, `mcp_double`, `mcp_header_helper`,
`fake_lsp`) compiles about 28 crates not in `cargo test --no-run`'s graph (`strsim`, as a
build-dependency only, gets debuginfo 0, which propagates up through `rig_*`, `rmcp` and
`fontaine_sdk`). They compile once, then stay fresh.

## Implementation Steps

1. `rust/fontaine-testkit/src/lib.rs`:
   - Move `build_and_copy`'s cargo arguments into a pure `nested_build_args(name, target_dir,
     profile, target)` and pass `--workspace` instead of `-p <package>`. Update the panic text
     to `cargo build --workspace --example {name}` and say that `package` is the expected owner.
   - Give `artifact_executable(stdout, package, name)` the `package` argument and filter on
     `package_id`. Add a helper `package_id_names(id, package)` that accepts the
     `…/<package>#<version>` and `…#<package>@<version>` forms, comparing whole segments so
     `fontaine` never matches `fontaine-sdk`.
   - Make `build_and_copy` panic on the wrong-owner case described in Design §1.
   - Rewrite the module doc paragraph (lines 15–20) to describe one `--workspace` setup script
     and the per-package-run trade-off.
2. `rust/.config/nextest.toml`: replace the three scripts and their three bindings with the
   single script and filter in Design §2, with a rewritten comment.
3. `.github/scripts/check-examples-fresh.sh` (new, executable, `set -euo pipefail`): runs the
   `build-examples` command extracted from `.config/nextest.toml`, per Design §3.
4. `.github/workflows/ci.yml`: add the `Examples are fresh` step between `Build tests` and
   `Test`, with the same `if:` as its neighbors and `shell: bash`.
5. `tasks/design/testing.md` (lines 117–130): describe one workspace-wide setup script, the
   freshness CI step, the per-package trade-off and the one-time ~28-crate compile of a nested
   single-SDK-example build with default local debug info.
6. `tasks/fontaine_harness_plan.md`: add `Examples are fresh` to the `ci.yml` step list in the
   workspace layout.

## Files to Modify

- `rust/fontaine-testkit/src/lib.rs`
- `rust/.config/nextest.toml`
- `.github/scripts/check-examples-fresh.sh` (new)
- `.github/workflows/ci.yml`
- `tasks/design/testing.md`
- `tasks/fontaine_harness_plan.md` (CI step list)

## Trade-offs

- **Build the examples in `Build tests` with `cargo test --no-run` + per-package example
  builds:** this would only move the recompiles earlier. They would not go away.
- **`resolver.feature-unification = "workspace"`:** this is the root fix, but it is unstable on
  the pinned 1.100 and would need `RUSTC_BOOTSTRAP`/nightly in CI. Rejected.
- **Move the examples into a dedicated helper crate:** this would touch every `example_bin`
  call site and every example's `#[path]`/dependency setup. A single helper crate would still
  need `--workspace` (or matching dev-dependencies) to share fingerprints with the test build,
  so it adds churn without removing the need for this change.
- **Drop the setup scripts and rely only on the nested builds:** after this change the nested
  builds are fresh too, but the setup scripts still save every test process a cargo invocation
  that takes the build lock. Removing them is out of scope.

## Decisions

- 2026-12-16: The local disk had 237 MB free, with `target/` at 1.3 TB, so a full local
  `cargo test --no-run` failed with ENOSPC. The design rests on `--unit-graph` comparisons,
  which write nothing to `target/`. The end-to-end proof is the new CI freshness step. `target/`
  was deliberately not cleaned.
- AFK: 2026-12-16: The freshness check runs the `build-examples` command extracted from `.config/nextest.toml` (not a fixed copy), and `build_and_copy`'s cargo arguments move into a pure `nested_build_args` unit-tested for `--workspace` and no `-p`, because a fixed `--workspace --examples` build is fresh even on today's buggy code and would not catch the regression.

## Documentation

- `tasks/design/testing.md`: the setup-script paragraph.
- `fontaine-testkit` module docs.
- `docs/architecture.md` describes `example_bin` only at a level that stays true. No change.
- `CHANGELOG.md`: an entry, through the `pr` skill.

## Testing Strategy

- Unit tests in `fontaine-testkit`:
  - `artifact_executable` picks the executable whose `package_id` names the requested package.
    It ignores a same-named example from another package and a `lib` artifact.
  - It accepts the `path+file:///ws/rust/fontaine#0.1.0` `package_id` form.
  - It accepts the `path+file:///ws/rust/some-dir#fontaine@0.1.0` form, and rejects it for `some-dir`.
  - When the only executable named `name` comes from another package, it reports "found under
    another package" with that package's name, and `build_and_copy` panics on it.
  - It does not mistake a package whose name has the requested one as a suffix or prefix
    (`fontaine` vs `fontaine-sdk`).
  - Update the existing `artifact_executable_*` tests for the new argument.
  - `nested_build_args` contains `--workspace` and `--example <name>`, and no `-p`/`--package`.
- The `Examples are fresh` CI step is the regression test for this bug, run at the tier that
  reproduces it: the setup script's own command, read from `.config/nextest.toml`, run after the
  real workspace test build on both CI OSes. A unit
  test cannot reach cargo's fingerprinting. The bug was invisible locally because earlier
  single-package builds had already populated the matching artifacts.
- The existing integration tests that call `example_bin` exercise the `--workspace` nested build
  end to end under `cargo nextest run`.

## Manual Verification

1. After CI goes green on the PR, open the `Test` step log of each OS. Expected: the
   `build-examples` setup script finishes in seconds and the step has no `Compiling` lines.
   Compare the step durations with run 49848036975 (Linux 9m10, Windows 16m00). This is not
   automated because timing on shared runners is too noisy for a gate. The freshness step
   already gates the cause.

# `fontaine doctor --fix`: Cure Auto-Memory Store Findings Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1058

## Overview

`fontaine doctor` diagnoses the auto-memory store and walks away. This adds a `--fix` flag that
cures the mechanical, no-judgement findings it has just reported — a dangling index line, a
duplicated line, an orphan topic file with no index line — by rewriting `MEMORY.md` and nothing
else. It prints the exact edits and asks for confirmation on a terminal, refuses when there is no
terminal, appends one audit record per edit, and ends with the report of the post-fix store.

## Current State

- Findings come from `memory::check` (`rust/fontaine-sdk/src/core/memory.rs:770`): `StoreMissing`
  (ok), `StoreUnusable`/`IndexUnusable` (fail), `IndexTruncated`, `DanglingEntry` (fail),
  `UnloadedTarget`, `OrphanFile`, `DuplicateEntry`, `EscapingLink`. Doctor maps them to levels in
  `doctor_report::memory_finding` (`core/doctor_report.rs:616`).
- The safe write machinery to reuse: `validate_topic` (`memory.rs:423`), `read_index_text`
  (`:310`), `read_topic_bytes` (`:276`), `refuse_link` (`:238`), `files` (`:593`), `slug` (`:181`),
  `owner_only::write_atomic` (`core/owner_only.rs:73`), and the fence/`link_targets` index scan
  inside `check`.
- Doctor (`rust/fontaine/src/doctor_cmd.rs`) builds a `DoctorReport` in `build_report`, pushes
  `memory_section` last, and `run` prints the text or JSON report and exits 1 when
  `report.failed()`.
- `docs/doctor.md` promises doctor "never repairs or deletes a file and writes none of your
  configuration"; `docs/memory.md` `## Integrity checks` says doctor "never changes either".
- Existing confirmation patterns are `auto_mode::confirm` (question on stderr, answer from stdin,
  only `y`/`yes`) and `plugin.rs`'s `stdin().is_terminal()` gate.
- `AuditLog::create(&data_dir, &session_id)` + `DecisionRecord::new(…)` (`core/audit.rs:279`,
  `:182`) is the audit write path; `Tier::Human`, `agent_id = "user"` and `rule = "user_shell"` is
  how a human's own `!` command is recorded (`core/user_shell.rs:92`).

## Design

### Command surface

```
fontaine doctor [--fix] [--format text|json] [--connect yes|no] [--all]
```

`--fix` is a flag on `DoctorArgs` (`rust/fontaine/src/cli.rs:459`). It runs after the report is
built and only touches the Memory section: no other section's findings are cured, and no
configuration file is ever written.

Exit codes: as today (`0` no `fail`, `1` any `fail`) judged on the **post-fix** report, plus `1`
when `--fix` refused to run (a plan with edits and no confirming terminal — a piped stdin or a
`fontaine -p` run — an index `plan_repair` could not read, or an `apply_repair` that failed), and
plus `1` when the index was written but an audit record could not be appended afterwards (the
repair happened and the trail does not show it), so a refusal or an unrecorded repair is never
mistaken for a clean run. A store `--fix` will not rewrite is not a refusal: a missing or unusable
store or an unusable index yields an empty plan, so its exit code is the post-fix report's — `0`
for a store with nothing saved yet, `1` for an unusable store or index, which the report already
rows as a `fail`. The refusal reason (for a `plan_repair` or `apply_repair` error, the error
chain) and the audit failure go to stderr; the report still renders on stdout.

### The repair plan (core/memory.rs)

Planning is read-only and separate from applying, so the edits can be shown and confirmed first:

```rust
/// One edit a repair applies to the index.
pub enum Edit {
    /// Delete a whole index line: the 1-based line number, its exact text, and the store
    /// files it linked (the finding's target and any other link on the line), normalized with
    /// `normalized_target`.
    Remove {
        line: usize,
        text: String,
        targets: Vec<String>,
    },
    /// Append one line linking a topic file the index did not reach, with the first
    /// line of that file so the confirmation shows what is being promoted.
    Link { file: String, line: String, first_line: String },
}

/// A cure doctor found but will not make, and why.
pub struct Skipped { pub subject: String, pub reason: String }

/// What a repair would do, and the index text it would write. Opaque: the edits and
/// skips are the public view, the text is only for [`apply_repair`].
pub struct RepairPlan { /* edits, skipped, new index text, original text, path */ }

impl RepairPlan {
    pub fn edits(&self) -> &[Edit];
    pub fn skipped(&self) -> &[Skipped];
}

pub fn plan_repair(dir: &Path) -> io::Result<RepairPlan>;
pub fn apply_repair(plan: &RepairPlan) -> io::Result<()>;
```

`plan_repair` is driven by `check(dir)` — the same findings doctor reports, no second index
parser:

1. `check(dir)`. A store that is missing or unusable, or an index that is unusable — `check`
   calls a link, a non-regular file (a directory), an unreadable and a non-UTF-8 index
   `IndexUnusable` — yields an empty plan: those are report-only (a link is never followed, a
   foreign directory is never rebuilt, an `ok` has nothing to cure).
2. `let text = read_index_text(&dir.join(INDEX_FILE))?.unwrap_or_default();` — the one read that
   is rewritten. Its `?` is reached by an index over `SCAN_LIMIT` or one not valid UTF-8 past the
   `MAX_INDEX_BYTES` prefix — neither is `IndexUnusable` to `check`, which validates only that
   prefix — so it makes `plan_repair` return `Err` rather than an edit; `run` reports that error
   chain on stderr as a refusal, exits 1, prompts nothing and writes nothing. A missing index is
   `""` (the append then creates `MEMORY.md`, as `save`'s append does).
3. Removals: the line of every `DanglingEntry`, and every `DuplicateEntry` line other than its
   first line number — keep the first line number and remove each later distinct line number,
   ignoring a repeat of the first, so a line that links the same target twice
   (`[a](a.md) [b](a.md)`) is kept whole and stays a reported finding (see Decisions).
   Deduplicated by line number, so a duplicated line that is also dangling is removed once. Each
   `Remove` carries `targets`: the targets `check` tracks on the removed line — non-web,
   non-escaping and `.md`-suffixed — normalized with `normalized_target` and deduplicated — the
   finding's target and any other link on the line — so `apply_fix` builds the audit record and
   its detail from the plan with no second `check`. A line is removed whole, which also drops
   anything else it linked — a live target unlinked that way shows up as an `OrphanFile` on the
   next run, and a second `--fix` links it (see Trade-offs).
4. Appends, for each `OrphanFile` in `files()` order: the line is `- [<stem>](<file>)`, where
   `<stem>` is the file name with a case-insensitive `.md` suffix removed — `files()` admits
   `Notes.MD`, so no `strip_suffix(".md")` and no `expect` — and the strict rule below skips such
   a file anyway. It is appended only when `validate_topic(stem)` passes **and**
   `slug(stem) == Some(file)`, so the line written is one `save` could have written and `check`
   reads back exactly that file (a name with a space would otherwise be parsed as a different
   target). The whole post-removal index text — not the 200-line, 25,000-byte prefix `check`
   reads — is scanned first with the same fence tracking as `check` (`opening_fence` /
   `closes_fence`, so a link inside a fenced code block does not count): an orphan a non-fenced
   line beyond the prompt cap already links, comparing `normalized_target(target)` with the file
   name the way `check` compares names (lowercased, as `linked` is), is `Skipped` ("a line beyond
   the prompt cap already links it"), so the append cannot write a second `DuplicateEntry`.
   Otherwise the orphan is `Skipped` with the reason ("its name is not a topic slug", "it would
   name the index", a device name, a link delimiter, "the index ends inside an unclosed code
   fence").
5. The appended line must keep the index loadable: after each candidate append,
   `lines().count() <= MAX_INDEX_LINES && len() <= MAX_INDEX_BYTES` is re-checked with the same
   predicate `save` warns on (extracted as `fn over_cap(text: &str) -> bool` and shared). An orphan
   that would cross either cap is `Skipped` ("the index is at its 200-line cap" / "at its
   25,000-byte cap"). Removals are applied first, so a repair that shrinks the index makes room.
6. `first_line` comes from `read_topic_bytes` (link-refused, `SCAN_LIMIT`-capped): the first line,
   decoded with `String::from_utf8_lossy` (the decode `read_index` already uses), trimmed and cut
   to 100 characters. A read error skips the orphan with that reason.
7. Removed lines are dropped; every other line keeps its own bytes and line ending. A last line
   without a trailing newline gets one before the first append. An index that ends inside an
   unclosed code fence gets no append — the orphan is `Skipped` as above — so no new line lands
   where `check` would ignore it.

`apply_repair` writes only `MEMORY.md`, in one `owner_only::write_atomic` call, after re-reading
the index and refusing if it is no longer the text the plan was built from (the confirmation can
sit open for a minute) and refusing if any `Edit::Link.file` is now a link (`read_index_text`
already refuses an index that became a link). There is no partial state to roll back: the topic
files are never written.

### Confirmation

The prompt and the answer rule live in `core::memory` as a function over streams, so the answer
cannot depend on a tty and a later TUI action can reuse it:

```rust
/// Writes the plan to `out` and reads one answer from `input`; only `y` or `yes`
/// applies it, anything else (or EOF) declines.
pub fn confirm_repair(plan: &RepairPlan, input: &mut dyn BufRead, out: &mut dyn Write) -> io::Result<bool>;
```

`core::memory` renders the skip lines in one place —
`pub fn skip_lines(plan: &RepairPlan) -> Vec<String>`, one line per `Skipped` through
`tools::display::escape_controls` — so the prompt and `run`'s stderr output write the same text.

`out` receives, in order: the store path, one line per edit (`remove line 2: - [gone](gone.md)`,
`append: - [notes](notes.md)  (notes.md starts: "Build and test commands")`), the `skip_lines`,
and `Apply these edits? [y/N] `. The removed line's text and the orphan's `first_line` are passed
through `tools::display::escape_controls` before they reach `out`: both are raw store text the
model may have written, and neither is control-character-validated. When the plan has skips but
no edits, `run` writes `skip_lines(&plan)` to stderr instead of dropping them, so a store whose
only cures were skipped still says why.

`confirm_repair` is called only for a plan with edits, and only from inside `apply_fix`.

`doctor_cmd::run` builds the plan once with `plan_repair(store)` — `build_report` returns the
memory store path and `Dirs` alongside the report so `run` has them — and gates on that one
plan: a plan with no edits means no terminal check, no prompt and nothing written, and only its
`skip_lines` reach stderr. When the plan has edits and `!cli.print &&
std::io::stdin().is_terminal()`, `run` calls `apply_fix` with `std::io::stderr()` as `out` — the
stream `auto_mode::confirm` puts its question on, keeping the plan text and the prompt off the
report's stdout — and `apply_fix` prompts through `confirm_repair`: the pattern of
`auto_mode::confirm` and `plugin.rs`. There is no `--yes` and no flag to skip
the confirmation.
`plan_repair`'s `Err` is reported on stderr through the error chain and exits 1, like the other
refusals.

The confirm/apply/audit step applies that one plan:

```rust
enum FixOutcome {
    Nothing,
    Declined,
    /// Nothing was written; the reason, or the error chain of a failed apply.
    Refused(String),
    /// The index was written: `rows` are the `fixed` report rows, and `audit_error` is the error
    /// chain of an audit append that failed after the write (nothing else about the repair failed).
    Applied {
        rows: Vec<String>,
        audit_error: Option<String>,
    },
}
fn apply_fix(
    dirs: &Dirs,
    store: &Path,
    plan: &RepairPlan,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> FixOutcome;
```

`apply_fix` returns `Nothing` without prompting when the plan has no edits; otherwise it calls
`confirm_repair(plan, input, out)` and returns `Declined` when the answer is not `y` or `yes`. An
`apply_repair` `Err` — the index changed while the prompt sat open, an `Edit::Link` file became a
link, the atomic write failed — becomes `Refused` carrying the error chain, with nothing written;
so does an audit log that could not be opened before the write. An `append` that fails after the
index was written returns `Applied` with `audit_error` set, which `run` reports on stderr and
exits 1 on.

### Auditing

Every applied edit is appended to `<data dir>/audit/<session id>.jsonl` through `AuditLog`,
under one fresh session id minted per `--fix` run (`core::session::new_id()`), so the trail shows a
human repair rather than a model write:

- `tool = "memory"`, `agent_id = "user"`, `tier = Tier::Human`, `decision = Decision::Allow`,
  `rule = Some("doctor_fix")`, `permission_mode = "doctor"`, `headless = false` (a human was at the
  terminal and answered).
- `args_digest` is `args_digest(&json!({ "line": n, "targets": ["<file>", …] }))` for a removal
  (`Edit::Remove`'s `targets`, one entry per store file the line linked) and
  `args_digest(&json!({ "append": "<file>" }))` for an append — the affected line number and
  store files only, never the index line's own text.
- `explanation` names the edit and the affected store files only — `removed index line 2 (linked
  gone.md)` (each target when it linked several) / `appended - [notes](notes.md) for the orphan
  notes.md` — never the index line's own text, which is the user's memory content.
- The audit log is opened before the index is written, so a data directory that cannot be written
  refuses the repair with the store untouched; a failed append afterwards is reported on stderr and
  exits 1 (the write happened and is not recorded — the user must know).

### Report

After a successful apply the Memory section is rebuilt from a fresh `check` (the post-fix state)
with `report::memory_section(store, auto, &findings)` — `build_report` returns the same
`Option<bool>` it passed to it, so the rebuilt section keeps the real `auto memory` row — and
each applied edit is inserted into it as an `ok` finding with subject `fixed`, after the two
leading `store` and `auto memory` rows `memory_section` always writes and before the check's own
findings. `Finding::ok` becomes `pub` in `core/doctor_report.rs`, beside the already `pub`
`Finding::warn`, so `doctor_cmd` can build the row; the detail is built from the `Edit` — the
line number, its `targets` and its escaped text for a removal, the appended line and its file for
an append — with the removed line text passed through `tools::display::escape_controls` as in the
prompt:

```
Memory
  [ok] store: /home/you/.local/share/fontaine/memory/my-project-3f9a1c
  [ok] auto memory: on
  [ok] fixed: removed index line 2 (linked gone.md): - [gone](gone.md)
  [ok] fixed: appended - [notes](notes.md) for the orphan notes.md
  [ok] index: the index and the topic files agree
```

That keeps the report schema unchanged and makes `--format json` assertable: the `fixed` rows are
the Memory section's findings with `subject == "fixed"`. A skipped orphan still shows as its own
`OrphanFile` warn, so nothing disappears silently. A declined confirmation writes nothing and adds
no row; a line on stderr says so. A plan with no edits prompts nothing, writes nothing and adds no
row; its skip lines, if any, still go to stderr.

## Implementation Steps

1. `core/memory.rs`: extract `fn over_cap(text: &str) -> bool` from `save`'s warning and use it
   there; add `Edit`, `Skipped`, `RepairPlan`, `plan_repair`, `apply_repair`, `confirm_repair`,
   `skip_lines` with the rules above; unit tests in the existing `mod tests`.
2. `rust/fontaine/src/cli.rs`: add `--fix` to `DoctorArgs` with its help text.
3. `rust/fontaine/src/doctor_cmd.rs`: have `build_report` return the report plus `Option<Dirs>`,
   `Option<PathBuf>` for the memory store and the `Option<bool>` it passed to `memory_section`
   for `[memory] auto`; the first two are `None` only when the directories could not be
   resolved, and `--fix` does nothing without them. Add `apply_fix(dirs, store, plan, input,
   out)`; in `run`, when `args.fix` is set, build the plan once with `plan_repair` (an `Err` goes
   to stderr through the error chain and exits 1), gate on `!cli.print && stdin().is_terminal()`
   only when the plan has edits (writing `skip_lines(&plan)` to stderr when it has none), run
   `apply_fix` with that plan and `std::io::stderr()` as `out` — `apply_fix` owns the prompt
   through `confirm_repair` — and replace
   the Memory section with the rebuilt one (from `check` and the returned `auto`) plus the `fixed`
   rows, print any note, a `Refused` reason and an `Applied`'s `audit_error` chain on stderr, and
   take the exit code from the post-fix report, `1` on a refusal or on an `Applied` whose
   `audit_error` is `Some`; unit tests over `apply_fix` with in-memory streams.
4. `rust/fontaine/tests/doctor_cmd.rs`: integration tests (below) over the sandbox harness.
5. `tasks/fontaine_harness_plan.md` `## Decisions`, `### Config`: a dated 2026-12-28 line that
   amends the 2026-11-03 read-only entry (#1058) — Claude Code's `doctor` has no repair mode;
   `fontaine doctor --fix` writes the auto-memory store only, behind a terminal confirmation, is
   refused headless, and every edit is audited — and an "Amended 2026-12-28 (#1058): `--fix` cures
   the auto-memory store behind the same terminal confirmation" clause appended to that 2026-11-03
   line, which otherwise still reads "It is read-only".
6. Docs and changelog (below).

## Files to Modify

- `rust/fontaine-sdk/src/core/memory.rs` — plan/apply/confirm, `over_cap`, unit tests.
- `rust/fontaine-sdk/src/core/doctor_report.rs` — `Finding::ok` public.
- `rust/fontaine/src/cli.rs` — `--fix`.
- `rust/fontaine/src/doctor_cmd.rs` — terminal gate, `apply_fix`, audit, rebuilt Memory section,
  exit codes.
- `rust/fontaine/tests/doctor_cmd.rs` — integration tests.
- `docs/doctor.md`, `docs/memory.md`, `docs/tools.md`, `docs/headless.md`, `docs/permissions.md`,
  `docs/telemetry.md`, `docs/index.md`, `CHANGELOG.md`, `tasks/fontaine_harness_plan.md`.

## Trade-offs

- **A repair driven by `check`'s findings rather than its own parse.** Reusing the findings keeps
  one index parser and makes "doctor cures what it reported" literal, at the cost of the two-step
  read (`check`, then `read_index_text`): a concurrent edit between them is caught by
  `apply_repair`'s re-read, which refuses rather than writing over it — the same last-writer-wins
  posture as `save`, with a refusal instead of a lost edit.
- **One pass per run.** Removing a dangling line that also linked a live topic turns that topic
  into an orphan, which the *next* `--fix` links. Iterating to a fixpoint inside one run would hide
  a second round of edits behind one confirmation; the second round is shown on its own.
- **Removals rather than rewrites.** A dangling line is deleted whole; rewriting it to keep its
  description would be inventing index content.

## Decisions

- 2026-12-28: (#1058) Surface: `doctor --fix`; no separate `memory repair` subcommand.
- 2026-12-28: (#1058) Orphan linking is on by default, with the first line of each file shown and
  no per-file prompt; an orphan whose name cannot be a link text is skipped and named.
- 2026-12-28: (#1058) A dangling line is deleted, not commented out: `link_targets` scans every
  non-fenced line, so an HTML comment would still be read as a link, and the confirmation already
  shows the exact text removed.
- 2026-12-28: (#1058) No store creation: `StoreMissing` is `ok` and `--fix` never creates the
  store directory.
- 2026-12-28: (#1058) A TUI `/memory` repair action is out of scope; the core seam over streams
  is what a later action reuses.
- 2026-12-28: (#1058) A duplicate within one line (`DuplicateEntry { lines: [1, 1] }`, a line
  linking the same target twice) is report-only: `check` counts link occurrences, so the finding
  stays reported and gets its own report-only row in both cure tables.
- AFK: 2026-12-28: (#1058) A store `--fix` will not rewrite is not a refusal: a missing or unusable
  store or an unusable index yields an empty plan, so the exit code is the post-fix report's (`0`
  for `StoreMissing`, `1` for the `fail` rows `StoreUnusable`/`IndexUnusable`); the refusal list is
  a plan with edits and no confirming terminal, an index `plan_repair` could not read, an
  `apply_repair` that failed, and an audit record that could not be appended after the write, and
  `docs/doctor.md` and `docs/headless.md` carry that full rule.

## Documentation

- `docs/doctor.md`: the usage code block gains `[--fix]`; the "changes nothing" paragraph gains
  the `--fix` exception and the cure table (which findings are cured and which are report-only, a
  duplicate within one line among the report-only); the flag table gains `--fix`; the exit-code
  section gains `1` when `--fix` refused to run (a plan with edits and no confirming terminal, an
  index `plan_repair` could not read, or an `apply_repair` that failed) and `1` when the index was
  written but an audit record could not be appended afterwards, the reason on stderr; the Memory
  section points at the cures.
- `docs/memory.md`: the `## Integrity checks` opening sentence ("never changes either") gains the
  `--fix` exception, and so do the opening gating sentence ("each one goes through the
  deterministic floor…"), the `## Auditing and clearing` save-path sentence ("Memory saves are
  ordinary records in the audit log…") and the `## Differences from Claude Code` "no memory write
  skips both" bullet: a `doctor --fix` edit is a human-typed, terminal-confirmed write that is
  neither a tool call nor gated by the floor or guardian, and whose audit record is `tool =
  memory`, `rule = doctor_fix`, `tier = human`; a new top-level `## Curing` section after
  `## Integrity checks` holds the `--fix` cure table (a duplicate within one line is a report-only
  row), the terminal confirmation with no `--yes` and the headless refusal, the caps refusal, and
  that every edit is an audit record.
- `docs/tools.md`: the memory-tool paragraph that says raw `write` and `edit` on the store's
  files "remain available for repairing the store by hand, at the same gating" names `fontaine
  doctor --fix` as the other repair path — a command, not a tool call, so neither gated nor
  prompted by the pipeline — and points at [Auto memory](memory.md#curing).
- `docs/headless.md`: the `doctor` command-table row gains `--fix` and the full exit-1-on-refusal
  rule (a plan with edits and no confirming terminal, an index `plan_repair` could not read, an
  `apply_repair` that failed, or an audit record that could not be appended after the write).
- `docs/permissions.md`: the audit-log paragraph notes that `doctor --fix` writes one
  `memory`/`doctor_fix` record per edit straight through `AuditLog::append` — `tool = memory`,
  `agent_id = user`, `tier = human`, `rule = doctor_fix`, `permission_mode = doctor` — with no
  ledger record and no `tool_decision`/`gate_decision` telemetry counterpart; the same paragraph
  notes that `permission_mode = doctor` is not a session mode; the "Your own shell commands"
  section says `!` is no longer the only human-written audit record.
- `docs/telemetry.md`: the `tool_decision` section notes that a `doctor --fix` edit produces no
  telemetry event (its `memory`/`doctor_fix` audit record has no telemetry counterpart), and the
  `internal_error` row notes that a `doctor --fix` audit append that fails emits no event either:
  `doctor` runs before telemetry is installed and reports the failure on stderr.
- `docs/index.md`: the `doctor` entry drops "read-only" and names `--fix` for the auto-memory
  store.
- `CHANGELOG.md` `## [Unreleased]` `### Added`: one entry for `fontaine doctor --fix`.

## Testing Strategy

Unit tests in `core/memory.rs` over temp stores:

- a dangling line is removed and the rest of the index is byte-identical;
- a duplicate is collapsed to its first line; a line linking the same target twice
  (`[a](a.md) [b](a.md)`) is kept whole and yields no edit and no skip; a duplicated dangling
  target removes both lines once;
- an orphan is linked with `- [stem](file)`, its first line recorded in the edit;
- an orphan linked only inside a closed fenced code block is linked with `- [<stem>](<file>)`;
- an orphan whose stem is not a topic slug (`my notes.md`, `Notes.md`, `Notes.MD`), one that
  would name the index (`memory.md`), one at the line or byte cap, one a non-fenced line beyond
  the 200-line cap already links (in any spelling `check` normalizes to the file, such as
  `./notes.md`), and one in an index ending inside an unclosed code fence are skipped with a
  reason and left alone;
- a `Remove` edit carries the targets its line linked, and the `fixed` row and audit record are
  built from them without a second `check`;
- `EscapingLink`, `UnloadedTarget`, `IndexUnusable`, `StoreUnusable` and `StoreMissing` produce
  no edits; an index over the cap whose only finding is `IndexTruncated` yields an empty plan;
- an index over `SCAN_LIMIT`, or one not valid UTF-8 past the `MAX_INDEX_BYTES` prefix, makes
  `plan_repair` return `Err`; an index that is a link, a directory, or not valid UTF-8 within
  that prefix yields an empty plan;
- `apply_repair` refuses when the index changed after planning, and refuses when an `Edit::Link`
  file became a link; a failed write leaves the index as it was;
- `confirm_repair` over in-memory streams: `y`, `yes`, ` YES ` apply; `n`, `` and EOF decline; the
  prompt lists every edit and skip.

Unit tests in `doctor_cmd.rs` over `apply_fix` with a temp store, in-memory streams and a temp
`Dirs`: an accepted plan rewrites `MEMORY.md`, writes one audit record per edit (tier human, rule
`doctor_fix`, tool `memory`, the removal's `targets` in its `args_digest`) and returns the `fixed`
rows; a declined plan leaves the file and the audit directory untouched; a plan with no edits
returns `Nothing` and writes nothing; a data directory whose `audit` path is a regular file makes
`apply_fix` return `Refused` and leaves `MEMORY.md` byte-identical.

Integration tests in `rust/fontaine/tests/doctor_cmd.rs` (the sandbox's stdin is a pipe, so no
terminal):

- a store with a dangling line, an orphan and a duplicate: `doctor --fix` exits non-zero, prints the
  refusal on stderr, and leaves every store file byte-identical with no audit record written;
- a warning-only store with edits (a single linkable `notes.md` orphan, or two `MEMORY.md` lines
  linking the same existing topic), where the check has no `fail` and the refusal is the only thing
  that can set the exit code: `doctor --fix` exits 1, prints the refusal on stderr, and leaves
  every store file byte-identical with no audit record written;
- `doctor --fix` on a clean store exits 0 and changes nothing;
- `doctor --fix --format=json` reports the store's findings and no `fixed` row when nothing was
  applied;
- `doctor --fix` over an index larger than `SCAN_LIMIT` prints the error chain on stderr and exits
  1, leaving the store untouched;
- `doctor --fix` on a store whose only orphan is skipped (its name is not a topic slug) prints the
  skip reason on stderr, prompts nothing and writes nothing.

The audit-record write is asserted at the unit level, because a terminal confirmation cannot be
reached from an integration test; the terminal gate itself is asserted by the piped-stdin
integration tests. The Memory-section splice and the exit-code decision live in `doctor_cmd::run`,
which builds a runtime and resolves models and MCP servers before the applied branch, so no test
reaches them — the `1` exit on an `Applied` whose `audit_error` is `Some` included; Manual
Verification asserts the applied report and its exit code.

## Manual Verification

1. Build a store with one dangling line and one orphan topic file (write
   `- [gone](gone.md)` into `<data dir>/memory/<project key>/MEMORY.md` and add a `notes.md` beside
   it).
2. Run `fontaine doctor --fix` in a terminal and read the printed edits and the `Apply these edits?
   [y/N]` prompt: it lists the removed line with its number and text and the appended line with the
   orphan's first line.
3. Answer `y`: the command exits 0, the report ends with a `Memory` section carrying the `fixed`
   rows and no dangling or orphan finding, `MEMORY.md` holds the appended line, and
   `<data dir>/audit/` has a new file with one `doctor_fix` record per edit.

A terminal prompt's rendering, the human confirmation experience and the applied run's splice and
exit code are what no automated test reaches; the `apply_fix` outcomes themselves are covered by
the unit tests above.

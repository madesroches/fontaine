# Turn Recovery Cleanup Sequences Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/937

## Overview

`fold_unsettled` (`rust/fontaine-sdk/src/core/turn_recovery.rs`) is the crash-recovery state
machine that decides what to do with a turn left unsettled when a run or the process died. Its
exit paths each write out the same cleanup sequence (cut the journal, clear the fold mark, the
settled mark and the run record) by hand, with deliberate subsets and one different order mixed
in, and the guarded "write the fold mark, then append" block twice. Correctness hangs on the
exact order of those writes, and nothing marks which differences are intended. This plan is a
behavior-preserving refactor: name the sequences, split the function into *decide* and
*execute*, collapse the nine mark wrappers into one generic `MarkFile<T>`, remove the unsafe
tail-only landed check, and move the inline tests out to `turn_recovery/tests.rs`.

## Current State

All in `rust/fontaine-sdk/src/core/turn_recovery.rs` (2,450 lines; tests from line 869).

- **Mark files** (lines 162-279): `run_record_file`, `fold_mark_file`, `settled_mark_file` name
  `<log>.inflight.run`, `<log>.inflight.fold`, `<log>.inflight.settled`. Around them sit
  `read_run_record` (a copy of `read_mark` for `RunRecord`), `write_run_record` and
  `clear_run_record` (both `pub(crate)`, used by `core/agent.rs:1060,1086`), the generic
  `read_mark`/`write_mark`/`clear_mark` over `FoldMark`, and six per-mark wrappers
  (`read_/write_/clear_` × fold, settled). A cleared mark is an empty file (the store has no
  removal), and an empty or unparseable file reads as `None`.
- **Landed checks** (lines 291-324): `journal_is_landed_at(journaled, held, count_before)` —
  position-anchored, the safe one — and `journal_is_landed(journaled, held)` — tail-only, safe
  only behind a settled mark; its single caller is `InflightHook::resolve_carried` (line 655),
  which already checks `mark.log_len + journaled.len() == held.len()` just before it.
- **`fold_unsettled`** (lines 340-505). Its exits, in order:
  1. *Empty journal, fold mark fits* (`journal_bytes == 0 && held == log_len + appended`):
     cut, clear fold, clear settled, clear record → `Ok(true)`.
  2. *Empty journal, stale fold mark*: clear fold, then continue.
  3. *Empty journal, no fallback*: clear settled → `Ok(false)`.
  4. *Empty journal, `held > log_len_before`, fallback from the run record only*: clear settled,
     clear record → `Ok(false)`.
  5. *Empty journal, fold the fallback*: guarded append (fold mark with `journal_bytes: 0`,
     `appended: messages.len()`, then append `[prompt?, marker]`), then cut, clear fold, clear
     settled, clear record → `Ok(true)`.
  6. *Non-empty journal, fold mark fits* (`journal_bytes` equal and `log_len + appended == held`):
     cut, fold, settled, record → `Ok(true)`.
  7. *Settled mark fits and the journal is landed at its `log_len`*: if cut short, guarded
     append of the marker (`appended: 1`); then cut, **settled, fold**, record → `Ok(true)`.
  8. *Stale settled mark*: clear settled, then continue.
  9. *Fallback's `log_len_before` positions a landed journal*: as 7 but cut, fold, settled,
     record.
  10. *Fold the journal*: guarded append of journal + marker (`appended: journaled_len + 1`),
      then cut, clear fold, clear record — no settled clear, since step 8 already cleared a
      stale one or none was found → `Ok(true)`.
- `discard_unsettled` (line 328) is the full sequence again, for `/clear` and `/rewind`.
- `InflightHook::start`/`resolve_carried`/`mark_settled`/`settle`/`record_run` use the
  settled/fold/run-record wrappers too.

## Design

### `MarkFile<T>`

```rust
/// A small JSON file beside a log's journal. The store has no removal, so a cleared file is
/// empty; an absent, empty or unparseable file reads as none.
pub(crate) struct MarkFile<T> {
    suffix: &'static str,
    kind: PhantomData<fn() -> T>,
}

pub(crate) const RUN_RECORD: MarkFile<RunRecord> = MarkFile::new("run");
const FOLD_MARK: MarkFile<FoldMark> = MarkFile::new("fold");
const SETTLED_MARK: MarkFile<FoldMark> = MarkFile::new("settled");

impl<T: Serialize + DeserializeOwned> MarkFile<T> {
    const fn new(suffix) -> Self;
    fn file(&self, log: &str) -> String;            // "{journal_log(log)}.{suffix}"
    async fn read(&self, store, log) -> io::Result<Option<T>>;
    async fn write(&self, store, log, value: &T) -> io::Result<()>;
    async fn clear(&self, store, log) -> io::Result<()>;
}
```

`read`, `write` and `clear` are `pub(crate)` so `core/agent.rs` calls
`turn_recovery::RUN_RECORD.write(&store, CONVERSATION_LOG, &record)` and `.clear(...)`. The file
names are an on-disk format a resumed session reads, so they stay byte-identical. This replaces
`run_record_file`, `fold_mark_file`, `settled_mark_file`, `read_mark`, `write_mark`,
`clear_mark`, `read_run_record`, `write_run_record`, `clear_run_record` and the six fold/settled
wrappers.

### Landed check

Delete `journal_is_landed`. `resolve_carried` keeps its exact-length check and calls
`journal_is_landed_at(journaled, held, mark.log_len)`: with
`held.len() == mark.log_len + journaled.len()`, the slice at `mark.log_len` *is* the tail, so the
result is identical, and the only landed check left is the position-anchored one.

### Named cleanup sequences

```rust
/// The turn is resolved: empty the journal and forget every piece of evidence about it.
async fn finish(store, log) -> io::Result<()>       // cut 0, FOLD clear, SETTLED clear, RUN clear
/// `finish` for a fold whose decision already cleared the settled mark or found none.
async fn finish_settled_cleared(store, log) -> io::Result<()>  // cut 0, FOLD clear, RUN clear
/// Writes the fold mark guarding `messages`, then appends them: a crash after the append
/// re-enters as `AlreadyFolded` and only cleans up, so the append never runs twice.
async fn guarded_append(store, log, held: usize, journal_bytes: u64, messages: &[Arc<Message>])
    -> Result<(), SessionError>                     // FOLD write {held, journal_bytes, messages.len()}, append
```

`discard_unsettled` becomes `finish(store, log).await`.

### Decide, then execute

```rust
enum Recovery {
    /// An earlier fold's append landed (exits 1 and 6): only its cleanup is owed.
    AlreadyFolded,
    /// Nothing is unsettled (exits 3 and 4): spent evidence is forgotten.
    Nothing { spent_record: bool },
    /// The journal is already in `log` (exits 7 and 9), proven by the settled mark or by the
    /// run record's position: only the marker, if the run was cut short, is owed.
    SettledLanded { owes_marker: bool },
    RecordLanded { owes_marker: bool },
    /// Append `messages` (exits 5 and 10).
    Fold { messages: Vec<Arc<Message>> },
}

struct Decision {
    recovery: Recovery,
    /// Stale marks the decision rejected (exits 2 and 8); cleared before the recovery runs.
    stale_fold: bool,
    stale_settled: bool,
}
```

`fold_unsettled` becomes: load the inputs (journal bytes, journaled, main, `held`, marker,
`cut_short`, fallback resolved from `RUN_RECORD`), `decide(...)`, then `execute(...)`.

- `decide` is async because it reads the fold and settled marks **lazily, in the same order and
  on the same paths as today** (the settled mark is read only on the non-empty-journal path,
  after the fold-mark check fails), so no new read error path appears. It **writes nothing**.
- `execute` clears `stale_fold`/`stale_settled` first (where today's code clears them, before
  any other write of that path), then runs the recovery:
  - `AlreadyFolded` → `finish` → `true`.
  - `Nothing { spent_record }` → clear settled, and the record if `spent_record` → `false`.
  - `SettledLanded` / `RecordLanded` → `guarded_append(.., &[marker])` if `owes_marker`, then
    `finish` → `true`.
  - `Fold` on an empty journal → `guarded_append(held, 0, messages)`, `finish` → `true`;
    on a non-empty journal → `guarded_append(held, journal_bytes, messages)`,
    `finish_settled_cleared` → `true`. The two `Fold` cleanups differ exactly as exits 5 and 10
    differ today; carry an `empty_journal: bool` (or match on `journal_bytes == 0`) in `Fold`.

The two `*Landed` variants execute identically; they stay separate so the decision names which
evidence proved the landing (and tests/debug output can tell them apart).

**One order change.** Exit 7 cleared settled before fold; it now uses `finish` (fold before
settled). This is safe: both clears come after the journal is cut to empty, and every reader of
those marks on an empty journal treats them as spent — `fold_unsettled`'s empty-journal path only
honours a fold mark with `journal_bytes == 0` (exit 7's mark carries the non-zero journal size,
so it is stale there) and never consults the settled mark; `InflightHook::start` clears both on
an empty journal; `resolve_carried` returns early on an empty journal. A crash between the two
clears therefore resolves the same way in either order.

## Implementation Steps

1. **Move the tests.** Create `rust/fontaine-sdk/src/core/turn_recovery/tests.rs` holding the body
   of today's `mod tests { ... }` (dedented), and replace the inline module with
   `#[cfg(test)]\nmod tests;`. Run `cargo test -p fontaine-sdk turn_recovery` — green, no other
   change, so the move is its own reviewable step.
2. **`MarkFile<T>`.** Add the type and the three constants; replace every wrapper call in the
   module, in `tests.rs`, and in `core/agent.rs` (`record_run_start`, `clear_run_start`). Delete
   the nine wrappers and the three `*_file` helpers.
3. **Landed check.** Delete `journal_is_landed`; switch `resolve_carried` to
   `journal_is_landed_at` as above.
4. **Named sequences.** Add `finish`, `finish_settled_cleared`, `guarded_append`; make
   `discard_unsettled` call `finish`.
5. **Decide/execute.** Add `Recovery`/`Decision`, `decide` and `execute`; reduce
   `fold_unsettled` to load, decide, execute. Keep the existing *why* comments, moved onto the
   branch or variant they explain.
6. **Tests** (see Testing Strategy), then `cargo fmt`, `cargo clippy --all-targets -- -D warnings`,
   `cargo test -p fontaine-sdk`.

## Files to Modify

- `rust/fontaine-sdk/src/core/turn_recovery.rs`
- `rust/fontaine-sdk/src/core/turn_recovery/tests.rs` (new)
- `rust/fontaine-sdk/src/core/agent.rs` (run-record calls)

## Trade-offs

- **Lazy reads in `decide` vs. an eager snapshot + pure `decide`.** A pure function over a
  snapshot would be easier to unit-test in isolation, but reading the settled mark eagerly adds a
  read (and an I/O error path) on paths that never touched it. Lazy, write-free `decide` keeps
  I/O identical; the branches stay covered through `fold_unsettled`.
- **`finish` for exit 10 too** (one extra idempotent clear) was rejected: the extra write lands
  between the fold-mark clear and the run-record clear, widening the window in which a failure
  leaves a run record that a later cut-short fold reads as owing another marker.
- **Keep `journal_is_landed` but take a `&FoldMark`** was rejected: its one caller already holds
  the exact-length check that makes `journal_is_landed_at` equivalent, so a second function adds
  nothing.

## Decisions

## Documentation

None: internal refactor with no user-visible behavior change; `docs/` does not describe these
files. The `pr` step adds the CHANGELOG line.

## Testing Strategy

- The existing ~60 `turn_recovery` tests are the behavior pin and must stay green with only the
  mechanical API renames (`write_fold_mark(..)` → `FOLD_MARK.write(..)` etc.) — no assertion
  changes.
- New unit test `mark_files_keep_their_on_disk_names`: write each `MarkFile` through a
  `MemoryStore` and read back `agent-1.inflight.run`, `.fold`, `.settled` by literal name, so a
  rename that would orphan an older session's evidence fails.
- New unit test `a_cleared_mark_reads_as_none`: write, clear, read → `None` (one `MarkFile`).
- Branch coverage check: for each `Recovery` variant and each stale flag, name the existing test
  that drives it (list them in the implementation report). Add a test for any that has none —
  at least *empty journal + stale fold mark + no fallback* (exits 2→3: the stale fold mark is
  cleared and nothing is appended) and *settled mark fits, run cut short, all clears succeed*
  (exit 7 with `owes_marker`, final state: journal empty, all three mark files empty, log holds
  journal + one marker).
- `cargo test -p fontaine-sdk` (whole crate: `agent.rs`'s run-record callers are exercised there)
  and the workspace `cargo clippy --all-targets -- -D warnings`.

## Open Questions

None.

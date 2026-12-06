# TUI Dialogs Close Only On An Answer Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/891

## Overview

Since #889 the one-off confirmation dialogs in the TUI close on any key, including keys they
ignore: keys inside the 400 ms answer grace, keys that are not `y`/`n`/`Esc`, key releases and
Ctrl chords. The key is dropped and the dialog vanishes unanswered. That defeats the grace period,
which exists so that typed-ahead keys cannot dismiss a pairing or MCP-server confirmation, and it
makes `fontaine-tui`'s `a_pairing_confirmed_during_the_auto_mode_setup_scan_is_answered`
integration test fail on `main`. This plan restores the pre-#889 rule: a dialog closes only when
its key handler returns an answer.

## Current State

`App::handle_key` (`rust/fontaine-tui/src/app.rs:1507-1537`) matches on
`self.dialogs.front_mut()` and builds `(action, close)` per variant:

- `Unavailable` and `UsagePause` pass `close = false` (the driver's `finish_*` closes them).
- `Bug` computes `close` only inside its `Some(answer)` arm and returns `(None, false)` otherwise.
- `Server`, `Pairing`, `GuardianOff`, `AfkReview`, `SkillTrust`, `Plugin`, `SetupReview` and
  `SetupComposition` return `(p.handle_key(key).map(Action::X), true)`, and `close` is `true`
  even when the mapped `action` is `None`.
- `Ticket` is unreachable here (`(None, false)`).

Then:

```rust
if close {
    self.dialogs.close(kind);
}
return action.unwrap_or(Action::None);
```

Before #889 (`git show 2349b5fa^:rust/fontaine-tui/src/app.rs`, lines 1696-1778) each of these
dialogs was cleared only inside its `Some(answer)` arm.

The prompts already refuse to answer in the grace window or on non-answer keys
(`ConfirmPrompt::handle_key_at`, `rust/fontaine-tui/src/confirm_prompt.rs:55-66`;
`CompositionPrompt::handle_key_at`, `rust/fontaine-tui/src/setup_prompt.rs:89-...`); only the
close decision in `App::handle_key` is wrong.

## Design

Close only when the dialog produced an action:

```rust
if close && action.is_some() {
    self.dialogs.close(kind);
}
```

This is the fix the issue proposes. It is one guard at the single close site, so it covers all
eight affected variants and any future variant that returns `(…map(…), true)`. The per-arm
`close` flag keeps its meaning ("this answer closes the dialog"), which `Bug` already relies on
to keep the preview open on a `Level` answer, and which `Unavailable`/`UsagePause` use to leave
closing to the driver. `Bug` is unchanged in behaviour: its `None` arm already passes `false`.

A short *why* comment on the guard (a key the dialog ignores must not dismiss it, the grace
period depends on this) is warranted, since the regression came from exactly this line.

## Implementation Steps

1. `rust/fontaine-tui/src/app.rs`, `App::handle_key`: change `if close {` to
   `if close && action.is_some() {`, with a one-line why comment.
2. Add unit tests to `app.rs`'s `tests` module (see Testing Strategy).
3. Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and
   `cargo test -p fontaine-tui` from `rust/`, including the `remote` integration test.

## Files to Modify

- `rust/fontaine-tui/src/app.rs`

## Trade-offs

- **Guard at the close site (chosen)** vs. rewriting each arm to return `(None, false)` when
  the prompt answers `None`: the guard is one line, cannot be forgotten by a new arm, and keeps
  the match readable. Per-arm rewriting reproduces the pre-#889 shape but duplicates the rule
  eight times, which is how the regression slipped in.
- **Changing `close` to an enum (`Never` / `OnAnswer`)**: more explicit but more churn for a
  bug fix; the boolean plus the guard already expresses "closes on this answer".

## Testing Strategy

This is a bug from the wild, so it gets a regression test at the unit tier, which reproduces it
fully (the bug is in `App::handle_key`'s close decision, reachable with constructed key events):

- New test in `app.rs` `tests`, e.g.
  `a_one_off_confirmation_stays_open_on_keys_it_does_not_answer` (pins #891). For each of the
  eight closing variants (`Server`, `Pairing`, `GuardianOff`, `AfkReview`, `SkillTrust`,
  `Plugin`, `SetupReview`, `SetupComposition`), open the dialog on a fresh `app()` and:
  1. press a key inside the grace period (e.g. `y`) → `Action::None`, dialog still open;
  2. after `std::thread::sleep(crate::confirm_prompt::ANSWER_GRACE)` (the pattern existing
     `app.rs` tests use), press a non-answer key (e.g. `Char('p')`, `Enter`) and a Ctrl chord
     → `Action::None`, dialog still open;
  3. press `n` (or `Esc`) → the matching answer action, dialog closed — proves the guard did not
     stop real answers from closing.
  To keep the test under a second, open all eight dialogs' prompts before a single sleep, or
  loop with one sleep: one `ANSWER_GRACE` sleep for the whole test, not one per variant. Since
  only the front dialog receives keys, drive them in `DialogKind` priority order, closing each
  with its answer before the next.
- The existing integration test
  `rust/fontaine-tui/tests/remote.rs::a_pairing_confirmed_during_the_auto_mode_setup_scan_is_answered`
  is the end-to-end reproducer; it must pass. Run it repeatedly (e.g. 10 runs via a shell loop
  over `cargo test -p fontaine-tui --test remote a_pairing_confirmed`) to confirm the flake is
  gone.
- Existing `app.rs` tests that answer dialogs keep passing unchanged.

## Documentation

None: this restores documented behaviour (keys typed ahead never answer or dismiss a prompt).
`CHANGELOG.md` gets a Fixed entry via the PR step.

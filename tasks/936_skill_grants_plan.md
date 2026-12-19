# Extract SkillGrants from SessionState Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/936

## Overview

Issue #936 splits `SessionState` (`rust/fontaine-sdk/src/core/gate.rs`) into cohesive
sub-structs, **one sub-struct per PR**. The first PR (#986, plan
`tasks/completed/936_usage_accounting_plan.md`) extracted `UsageAccounting`. This plan is the
second: it extracts the skill concern (the rules a skill lends for a turn, the trusted-skill notes
the guardian reads, the skill the user invoked this turn, and the once-per-skill warning memory)
into a `SkillGrants` struct that `SessionState` holds as a public `skills` field. It is a pure
refactor with no behaviour change. The issue stays open for the remaining extractions
(`AfkControl`, `RetryBook`, `HookContextQueue`, and the rest).

## Current State

In `gate.rs` (line numbers as of `main` at f96fe648):

- `TrustedSkillNote` (:381-386), used only by `gate.rs` and `core/skills.rs:20,437`.
- Fields of `SessionState` (:391-447) for this concern:
  `skill_grants: Mutex<HashMap<String, Vec<SourcedRule>>>` (:431),
  `skill_notes: Mutex<HashMap<String, Vec<TrustedSkillNote>>>` (:432),
  `invoked_skill: Mutex<HashMap<String, InvokedSkill>>` (:433),
  `skill_warned: Mutex<HashSet<String>>` (:435). All four are initialised with `Mutex::default()`
  in `new` (:500-503).
- Methods (:1224-1306): `grant_skill_rules`, `skill_grants`, `note_trusted_skill`,
  `trusted_skill_notes`, `note_invoked_skill`, `invoked_skill`, `warn_skill_not_trusted` and
  `warn_skill_entry_refused` (both use `self.approver` and the `skill_warned` set), and `end_turn`
  (clears grants, notes and the invoked skill, and nothing else).
- Callers:
  - production: `core/skills.rs` (:391, :403, :413, :419, :435, :500),
    `core/permissions/evaluate.rs` (:487, :519), `core/adjudication.rs` (:481, :488);
    `end_turn` from `core/turn.rs:339` (`EndTurnOnDrop`) and `fontaine-tui/src/ui/turn.rs`
    (:863, :930, :1567).
  - tests: `fontaine-sdk/src/core/gate/tests.rs:61-66`,
    `fontaine-sdk/tests/{trusted_skills,extensions}.rs`, `fontaine-tui/src/ui/tests.rs:1096,1111`.
- All four locks use `lock(..)`, which panics on poison. Grants and notes feed permission and
  guardian decisions, so that policy must stay.

## Design

### Module layout

Add a child module `rust/fontaine-sdk/src/core/gate/skills.rs`, declared next to `mod usage;`
as `mod skills;` with `pub use skills::{SkillGrants, TrustedSkillNote};`. That keeps
`core::gate::TrustedSkillNote` working for `core/skills.rs`. `TrustedSkillNote` moves into the
new file.

### `SkillGrants`

```rust
/// What the skills run this turn lend each agent, and which skills the human was already warned
/// about. Everything but the warnings ends with the user turn.
#[derive(Default)]
pub struct SkillGrants {
    grants: Mutex<HashMap<String, Vec<SourcedRule>>>,
    notes: Mutex<HashMap<String, Vec<TrustedSkillNote>>>,
    invoked: Mutex<HashMap<String, InvokedSkill>>,
    /// Skills the human was told lend nothing, so a session says it once per skill.
    warned: Mutex<HashSet<String>>,
}
```

`SessionState` replaces the four fields with `pub skills: SkillGrants`, initialised with
`SkillGrants::default()`.

| New (`state.skills.…`) | Replaces (`state.…`) |
|---|---|
| `grant(agent, rules)` | `grant_skill_rules` |
| `grants(agent)` | `skill_grants` |
| `note_trusted(agent, note)` | `note_trusted_skill` |
| `trusted_notes(agent)` | `trusted_skill_notes` |
| `note_invoked(agent, skill)` | `note_invoked_skill` |
| `invoked(agent)` | `invoked_skill` |
| `end_turn()` | the body of `SessionState::end_turn` |
| `pub(super) fn first_warning(&self, key: String) -> bool` | the `skill_warned.insert` check in both `warn_skill_*` methods |

Each body is the one it replaces, with the field renamed. The lock labels stay as they are
(`"skill grants"`, `"skill notes"`, `"invoked skill"`, `"skill warning"`), so a poison panic
names the same thing.

What stays on `SessionState`:

- `warn_skill_not_trusted` and `warn_skill_entry_refused`, because they need the approver (the
  same reason #986 kept `offer_usage_choice` there). Their bodies change only to ask
  `self.skills.first_warning(key)`.
- `end_turn`, as a one-line delegate to `self.skills.end_turn()`. "The user turn ended" is a
  session event, not a skill operation: `EndTurnOnDrop` and the TUI keep calling
  `state.end_turn()`, and a later extraction that also resets per turn adds its line there
  instead of moving every caller again.

### Locks

No lock changes kind. All four keep `lock` (panic on poison). Grants and notes feed decisions;
the invoked skill is read by the guardian; the warned set is display state but has always
panicked, and this refactor does not change policy.

## Implementation Steps

1. Create `rust/fontaine-sdk/src/core/gate/skills.rs` with a module doc comment. Move
   `TrustedSkillNote` into it and add `SkillGrants` with the methods in the table. Move the unit
   test `an_invoked_skill_is_per_agent_replaced_by_a_later_one_and_cleared_by_the_turn_end` from
   `gate/tests.rs` into a `#[cfg(test)] mod tests` in `skills.rs` (the same shape as
   `usage.rs`), rewritten against a bare `SkillGrants::default()`. It no longer needs a
   `SessionState`.
2. In `gate.rs`: add `mod skills;` and the `pub use`. Replace the four fields and their
   initialisers with `pub skills: SkillGrants`. Delete the six moved methods. Rewrite the two
   `warn_skill_*` methods and `end_turn` as described above. Trim imports that become unused
   (`HashSet` stays only if something else still uses it; `effort_warned` does).
3. Update the production callers: `core/skills.rs`, `core/permissions/evaluate.rs` and
   `core/adjudication.rs`.
4. Update the test callers: `fontaine-sdk/tests/{trusted_skills,extensions}.rs` and
   `fontaine-tui/src/ui/tests.rs`. Only call paths change; assertions stay the same.
5. Add the unit tests below to `skills.rs`.
6. From `rust/`, run `cargo fmt`, `cargo clippy --all-targets -- -D warnings`,
   `cargo nextest run`, `cargo test --doc`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
   --workspace` and the Windows clippy check. Run `git diff --color-moved` and confirm that
   `TrustedSkillNote` and the method bodies show as moved blocks.

## Files to Modify

- `rust/fontaine-sdk/src/core/gate.rs`, `rust/fontaine-sdk/src/core/gate/tests.rs`
- `rust/fontaine-sdk/src/core/gate/skills.rs` (new)
- `rust/fontaine-sdk/src/core/{skills,adjudication}.rs`, `core/permissions/evaluate.rs`
- `rust/fontaine-sdk/tests/{trusted_skills,extensions}.rs`
- `rust/fontaine-tui/src/ui/tests.rs`
- `CHANGELOG.md`

(Use `rg` on each removed method name to confirm the list. A missed caller is a compile error.)

## Trade-offs

- **Skills before AFK, retries or hook context.** The AFK state is interleaved with
  `switch_mode`, `set_guardian_off` and ledger appends, so extracting it is not mechanical. The
  skill group has no such ties: apart from the approver used by the two warnings, it touches only
  its own fields. That makes it the cleanest next step, and it separates decision-feeding grants
  from the rest of `SessionState`, which is the poison-policy concern the issue raises.
- **Warnings stay on `SessionState`** rather than `SkillGrants` holding an `Arc<dyn Approver>`.
  This matches #986's rule that code needing the approver stays on the session.
- **`end_turn` stays a `SessionState` delegate.** Moving it would make callers name the skill
  struct for what is a session-wide event.
- **`#[derive(Default)]`** rather than a `new()`: there are no inputs to take.

## Decisions

None.

## Documentation

`core::gate` is reachable as `fontaine_sdk::core::gate` but is not part of the documented
crate-root surface, and `docs/` does not mention these methods. Under Unreleased, add a
`### Changed` **Breaking:** entry to `CHANGELOG.md` that names #936, lists the six removed
`SessionState` methods, and points to their `state.skills.…` replacements. Place it beside the
existing #936 `UsageAccounting` entry.

## Testing Strategy

The existing tests cover the behaviour and must pass with only call paths changed:
`tests/trusted_skills.rs` (grants, notes and the invoked skill per trust state, and clearing at
`end_turn`), `tests/extensions.rs` (a grant is not inherited by a child, and is cleared by
`end_turn`), and the TUI turn-end test.

New unit tests in `skills.rs`, against `SkillGrants::default()`:

- The moved invoked-skill test (per agent, a later skill replaces an earlier one, `end_turn`
  clears it).
- `grant` de-duplicates: granting the same rule twice to one agent holds it once, with source
  `RuleSource::Skill`. A grant to one agent is not visible to another.
- `note_trusted` de-duplicates an identical note.
- `end_turn` clears grants and notes but not the warned set: `first_warning(k)` returns true,
  then false, and stays false after `end_turn`. This pins the once-per-session warning, the one
  piece of state that must outlive a turn.

No manual verification: there is no behaviour change, and everything is reachable from unit and
integration tests.

## Open Questions

None.

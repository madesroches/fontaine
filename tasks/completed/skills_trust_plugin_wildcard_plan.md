# `/skills trust <plugin>:*` Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/956

## Overview

`/skills trust` in the TUI takes exactly one skill name, so trusting every skill of a plugin means
one command and one dialog per skill. `fontaine plugin trust <plugin>` already trusts a whole
plugin in one confirmation. This plan moves the CLI's target expansion into the SDK so both
surfaces accept the same three forms: a skill name, a bare plugin name (`/skills trust dev-skills`,
requested by the maintainer), and the explicit `<plugin>:*`. The TUI shows every expanded
skill in one dialog and records all of them with one `skill_trust::trust` call.

## Current State

- `rust/fontaine-tui/src/ui/commands/skills.rs` (`skills_command`): parses `trust <name>`, looks
  the skill up with `extensions.skill(name)`, refuses a `Scope::Project` skill, says "already
  trusted at this version" when `extensions.trust_state(skill) == Trusted`, otherwise opens
  `Dialog::SkillTrust(skill_trust_prompt::new(skill, previous, SkillTrustFooter::Command))`, and
  on `y` calls `skill_trust::trust(config_dir, vec![record_of(skill)])` and
  `runtime.state.record_skill_trust(name, digest)` (ledger + audit). Usage error text:
  `usage: /skills, or /skills trust <name>`.
- `rust/fontaine/src/plugin.rs`:
  - `trustable_skills` loads user and plugin skills with a project root that holds nothing, and
    returns the installed, enabled plugin names (`contributions.dirs[].name`).
  - `named_skills(extensions, plugin_names, name)` (lines ~326-356) resolves a skill name (not
    project scope), else a plugin name to every `Scope::Plugin` skill whose name starts with
    `<plugin>:`. It errors when the name is both a plugin and a skill, when the plugin has no
    skills, and when nothing matches.
  - `trust` prints each skill's details, asks one question ("Honour the allowed-tools of these N
    skills?"), and records them all in one `record_trust` call.
  - `untrust` resolves a skill name or a plugin prefix against the trust record itself.
- `rust/fontaine-tui/src/skill_trust_prompt.rs`: `new(skill, previous, footer)` builds a
  `ConfirmPrompt` with heading `Honour the allowed-tools of <name>?`. `describe` returns the body
  lines: the tool split or the diff against the earlier record, the `TRUST_INTENT_NOTE` for a
  plugin skill, file, digest, and footer.
- `rust/fontaine-tui/src/ui/commands/plugin.rs` (`confirm_plugin`) is the precedent for a long
  dialog: it writes the whole summary to the transcript first, then opens a prompt capped with
  `ConfirmPrompt::with_max_rows`, which points at the transcript for the rest.
- `AgentRuntime` (`rust/fontaine-sdk/src/core/agent.rs`) exposes `extensions()` but no list of
  loaded plugin names. `reload::PluginState.sigs` (`agent/reload.rs`) is keyed by the name of each
  loaded (installed, enabled) plugin and is kept current by `/reload-plugins`.
- `rust/fontaine-sdk/src/core/skill_trust.rs` holds the trust record helpers (`record_of`,
  `split_tools`, `trust`, `untrust`, `untrusted_with_tools`).

## Design

### Shared resolver in the SDK (`core::skill_trust`)

```rust
/// Why a trust target named no skill. Display gives the user-facing sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetError {
    /// `name` is both an installed plugin and a non-project skill.
    Ambiguous(String),
    /// `name` (or `name:*`) is an installed plugin with no skills.
    PluginWithoutSkills(String),
    /// `name:*` names no installed, enabled plugin.
    UnknownPlugin(String),
    /// `name` names a project skill, which is never trusted.
    ProjectSkill(String),
    /// Nothing matches `name`; also a bare `*`.
    Unknown(String),
}

impl std::fmt::Display for TargetError { /* messages below */ }
impl std::error::Error for TargetError {}

/// The skills a trust target stands for: `<skill>`, `<plugin>` (every skill the plugin has now),
/// or `<plugin>:*` (the same, named explicitly). Project skills never match.
pub fn trust_targets<'a>(
    extensions: &'a Extensions,
    plugin_names: &[String],
    name: &str,
) -> Result<Vec<&'a Skill>, TargetError>
```

Resolution:

1. `name` ends in `:*`: the remaining `plugin` must be in `plugin_names`, else `UnknownPlugin`.
   The result is every `Scope::Plugin` skill whose name starts with `<plugin>:`, in load order.
   If that is empty, the error is `PluginWithoutSkills`. There is no ambiguity check, because the
   form names a plugin explicitly. A bare `*` and any other `*` stay literal names and end in
   `Unknown`.
2. Otherwise this is today's `named_skills` logic, unchanged. A non-project skill named `name`
   and a plugin named `name` together give `Ambiguous`. A skill alone resolves to itself. A
   plugin alone resolves to its prefix expansion, or `PluginWithoutSkills` if empty.
3. If neither matches but a `Scope::Project` skill named `name` exists, the error is
   `ProjectSkill`, which keeps the TUI's current message. The CLI never loads project skills, so
   it never sees this variant. Anything else is `Unknown`.

Messages, using the CLI's existing wording where one exists:

- `Ambiguous`: ``"`{name}` is both an installed plugin and a skill; name the skill as `<plugin>:{name}`, trust the plugin with `{name}:*`, or rename the skill"``
- `PluginWithoutSkills`: ``"plugin `{name}` has no skills"``
- `UnknownPlugin`: ``"no installed, enabled plugin named `{name}`"``
- `ProjectSkill`: ``"`{name}` is a project skill: a repository's skill is never trusted"``
- `Unknown`: ``"no skill or installed plugin named `{name}`; trust takes a skill name as `/skills` shows it, the name of an installed, enabled plugin, or `<plugin>:*`"``

The `Ambiguous` message now points at `{name}:*`, the new way out of the ambiguity.

`TargetError` is a typed enum so the unit tests can assert the kind. The
CLI's existing tests assert substrings of these messages, so the wording above keeps them green:
"no skill or installed plugin" and "both".

### Loaded plugin names on the runtime

Add `pub fn plugin_names(&self) -> Vec<String>` to `AgentRuntime`, returning
`self.plugin_state.sigs.keys().cloned().collect()`. These are the plugins the session loaded and
the plugins its `extensions()` came from, so the two agree, including after
`/reload-plugins`, except under `--bare`, where `extensions()` is empty but the plugin sigs are
still filled: a plugin target then gives `PluginWithoutSkills`.

### CLI (`fontaine/src/plugin.rs`)

- Delete `named_skills`. `trust` calls `skill_trust::trust_targets(&extensions, &plugin_names,
  name)` and maps the error into `Failure` (`Box<dyn Error>`, so the `TargetError` itself is the error).
- `untrust` also accepts `<plugin>:*`: strip the suffix and force the plugin-prefix branch, with no
  ambiguity check. The bare forms stay as they are. `untrust`'s own ambiguity message also
  suggests `{name}:*` to untrust the plugin's skills. With no matching record the message stays
  ``no trusted skill or plugin named `{name}` ``.
- Update the `Trust` and `Untrust` variant docs and the `TrustArgs.name` doc in `cli.rs` (~504-512)
  to mention `<plugin>:*`, and the shared `NameArgs.name` doc (~572, "…or a skill name for
  untrust") so untrust's argument help covers `<skill>`, `<plugin>` and `<plugin>:*`. The CLI keeps recording already-trusted skills again. That is harmless
  and idempotent.

### TUI (`ui/commands/skills.rs`)

1. Parse `trust <target>` as today. Usage: `usage: /skills, or /skills trust <skill>|<plugin>|<plugin>:*`.
2. `skill_trust::trust_targets(&extensions, &runtime.plugin_names(), target)`. Show an error in
   the transcript with its `Display`.
3. A target ending in `:*`, or a bare target that is not a non-project skill
   (`extensions.skill(target)` filtered by scope), is a plugin form, and `{plugin}` is the target
   without `:*`. Drop the skills whose `trust_state` is `Trusted`. If none remain, show a notice:
   - when one skill was named and it is trusted: `` `{name}` is already trusted at this version ``
     (today's text);
   - when a plugin form was used: `` every skill of `{plugin}` is already trusted at this version ``.
4. One remaining skill (even from a plugin form): open today's single-skill dialog, unchanged (heading
   `Honour the allowed-tools of <skill>?`).
5. Several remaining skills: write the full multi-skill description to the transcript as a
   notice, the same pattern as `confirm_plugin`. Then open
   `Dialog::SkillTrust(skill_trust_prompt::new_many(&pending, SkillTrustFooter::Command))`.
6. On `y`, make one `skill_trust::trust(config_dir, pending.iter().map(record_of).collect())`
   call. On success, call `runtime.state.record_skill_trust(name, digest)` for each skill and add
   one notice: one remaining skill keeps today's text; several get
   `trusted {n} skills of `{plugin}`: their allowed-tools count after /reload-plugins or from the next session start`.
   On `n`, or on error, behave as today: record nothing.

Notes on step 3:

- A **stale** skill (one trusted at an earlier digest) stays in the list. Its section shows the
  diff against the earlier record, as the single-skill dialog does.
- A plugin skill with no `allowed-tools` and no `!` commands is still listed and recorded. This
  matches the CLI and keeps the "trust the plugin" meaning simple: a later update that adds
  tools is then caught as a digest change.

### Dialog (`skill_trust_prompt.rs`)

Refactor `describe` into two parts:

- `details(skill, previous) -> Vec<String>`: everything specific to one skill, meaning the tool
  split or the diffs, then `file:` and `digest:`;
- the trailing parts, added once: `TRUST_INTENT_NOTE` if any listed skill is a plugin skill,
  then the footer.

`describe(skill, previous, footer)` keeps its signature and becomes `details` plus the trailing
parts. The intent note now follows `digest:` in the single-skill dialog too (it used to precede
`file:`); the existing unit tests match with `contains`, so they need no change.

New `pub fn new_many(skills: &[(&Skill, Option<&TrustRecord>)], footer) -> ConfirmPrompt`:

- heading: `Honour the allowed-tools of these {n} skills?`;
- body: for each skill, a `Block::Bold(skill.name)` followed by its `details` as `Block::Text`,
  then a blank line; the trailing parts come once at the end;
- footer key line: `y trusts them all · n leaves them as they are`;
- `.with_max_rows(SHOWN_ROWS)`, reusing the 24-row cap that `plugin_prompt` uses, because the
  full text is already in the transcript.

`describe_many` returns the same lines as plain strings for the transcript notice, so the dialog
and the transcript cannot drift apart.

### Other text

`ui/commands/plugin.rs` (install, "left untrusted" notice): replace
`` `/skills trust <name>` or `fontaine plugin trust {plugin}` `` with
`` `/skills trust {plugin}:*` or `fontaine plugin trust {plugin}` ``. `commands.rs`: the `/skills`
hint becomes `[trust <skill>|<plugin>|<plugin>:*]` and the `Skills` variant doc is updated.

## Implementation Steps

1. **SDK.** In `rust/fontaine-sdk/src/core/skill_trust.rs`, add `TargetError` and
   `trust_targets`, with unit tests (see Testing). In `rust/fontaine-sdk/src/core/agent.rs`, add
   `AgentRuntime::plugin_names`.
2. **CLI.** In `rust/fontaine/src/plugin.rs`, delete `named_skills` and call `trust_targets`, and
   add `<plugin>:*` support to `untrust`. Update the doc comments in `rust/fontaine/src/cli.rs`, including `NameArgs.name`.
   Extend `rust/fontaine/tests/plugin.rs`.
3. **Dialog.** In `rust/fontaine-tui/src/skill_trust_prompt.rs`, split out `details`, and add
   `describe_many` and `new_many` with unit tests. Move `SHOWN_ROWS` or make it `pub(crate)` in
   `plugin_prompt.rs` so both prompts share it.
4. **TUI command.** Rewrite the resolution and confirmation in
   `rust/fontaine-tui/src/ui/commands/skills.rs` as described in the Design. Update the hint and
   doc in `commands.rs` and the install notice in `ui/commands/plugin.rs`.
5. **TUI tests.** Add tests to `rust/fontaine-tui/tests/plugins_live.rs` (see Testing).
6. **Docs.** Update `docs/tui.md`, `docs/extensions.md` and `docs/plugins.md` (see Documentation),
   and add an `[Unreleased]` entry to `CHANGELOG.md` for `/skills trust <plugin>` / `<plugin>:*`
   and `plugin trust|untrust <plugin>:*`.

## Files to Modify

- `rust/fontaine-sdk/src/core/skill_trust.rs`
- `rust/fontaine-sdk/src/core/agent.rs`
- `rust/fontaine/src/plugin.rs`, `rust/fontaine/src/cli.rs`, `rust/fontaine/tests/plugin.rs`
- `rust/fontaine-tui/src/skill_trust_prompt.rs`, `rust/fontaine-tui/src/plugin_prompt.rs`
- `rust/fontaine-tui/src/ui/commands/skills.rs`, `rust/fontaine-tui/src/ui/commands/plugin.rs`,
  `rust/fontaine-tui/src/commands.rs`
- `rust/fontaine-tui/tests/plugins_live.rs`
- `docs/tui.md`, `docs/extensions.md`, `docs/plugins.md`, `CHANGELOG.md`

## Decisions

- User call (2026-12-15): `/skills trust <plugin>` (bare plugin name) is required, not optional, alongside `<plugin>:*`.
- 2026-12-15: `/plugin install` keeps asking per skill; changing it is out of scope.
- 2026-12-15: Plugin names come from the session's loaded plugins, not a fresh read of `plugins.toml`.

## Documentation

- `docs/tui.md`, `/skills` row: `[trust <skill>|<plugin>|<plugin>:*]`. Explain that a plugin
  name or `<plugin>:*` lists every skill of that installed, enabled plugin not yet trusted at its
  current version in one dialog, and records them together.
- `docs/extensions.md`, "Trusted skills": add `fontaine plugin trust dev-skills:*` to the example
  block. State that `/skills trust` accepts the same forms as `fontaine plugin trust`, that
  `untrust` accepts `<plugin>:*`, and that a name that is both a plugin and a skill is resolved
  with `<plugin>:<skill>` or `<plugin>:*`.
- `docs/plugins.md` (trust forms, ~lines 281-282): add a one-line mention of `<plugin>:*` for
  trust and untrust.

## Testing Strategy

Unit tests in `skill_trust.rs` for `trust_targets`, built from `Extensions` with hand-made `Skill`
values:

- `p:*` gives every `Scope::Plugin` skill prefixed `p:`, including a multi-segment `p:sub:x`;
- a `Scope::Project` skill named `p:evil` is never included in `p:*` or `p`;
- `p` with `p` in `plugin_names` gives the same set as `p:*`;
- `p:*` when `p` is also a user skill name succeeds, while `p` gives `Ambiguous`;
- `nope:*` gives `UnknownPlugin`; a plugin with no skills gives `PluginWithoutSkills` for both
  forms;
- `*` gives `Unknown`; a project skill name gives `ProjectSkill`; a user skill name resolves to
  itself.

Unit tests in `skill_trust_prompt.rs`:

- `new_many` heading counts the skills, and each skill's name and allowed-tools appear;
- the intent note and the footer appear exactly once;
- a stale skill in the list shows its `+`/`-` diff.

TUI tests in `fontaine-tui/tests/plugins_live.rs`, using a new two-skill plugin (`pair`) added
to the `marketplace()` fixture, with `allowed-tools` on both skills; the existing `tools` plugin
stays unchanged. `pair` is installed with `/plugin install pair@local` with both per-skill trust
questions declined:

- `/skills trust pair:*` opens one dialog (`Honour the allowed-tools of these 2 skills?`) listing
  both; `n` writes no `skill-trust.toml`; `y` records both names in one file, and the ledger has
  two `skill_trust` entries;
- `/skills trust pair` (bare plugin name) behaves the same;
- after trusting one skill directly, `/skills trust pair:*` opens the single-skill dialog for the
  other skill only; after trusting both, it gives the "every skill … already trusted" notice and
  no dialog;
- `/skills trust nope:*` shows the `no installed, enabled plugin` error.

CLI tests in `fontaine/tests/plugin.rs`:

- `plugin trust review:* --yes` records `review:review`;
- `plugin untrust review:*` removes it;
- the existing ambiguity test now also asserts `review:*` succeeds where `review` is ambiguous.

These also pin the permission-relevant property that the trust record holds exactly the
confirmed skills. That failure would be silent, so it is tested automatically.

## Open Questions

None.

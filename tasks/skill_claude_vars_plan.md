# Skill `${CLAUDE_*}` Substitution Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/879

## Overview

Claude Code replaces `${CLAUDE_SKILL_DIR}`, `${CLAUDE_PROJECT_DIR}`, `${CLAUDE_SESSION_ID}`,
`${CLAUDE_EFFORT}` and, in plugin skills only, `${CLAUDE_PLUGIN_ROOT}` and `${CLAUDE_PLUGIN_DATA}`. It
does this in a skill's text and in its `allowed-tools` Bash rules. It also starts the rendered
skill with `Base directory for this skill: <dir>`. Fontaine substitutes only the argument
placeholders, so a skill that finds a bundled file or a sibling skill gets a wrong relative path,
and the model falls back to `find /`. The guardian rightly sends that search to a human, which
stalls autonomous runs (`ship-auto`, AFK). This plan adds the same substitutions and the
base-directory line, so skills written for Claude Code work unchanged.

## Current State

- `rust/fontaine-sdk/src/core/skills.rs`: `substitute(body, arguments)` handles `$ARGUMENTS`,
  `$ARGUMENTS[N]` and `$N`. `SkillRuntime::expand` runs `lend_rules`, then `substitute`, then
  notes the `InvokedSkill` for the guardian, then cuts the text with `parts()` and runs each
  `!` command through the wrapped `shell` tool.
- `rust/fontaine-sdk/src/core/extensions.rs`: `Skill` carries `path` (the `SKILL.md` or command
  `.md` file), `scope`, `allowed_tools` (user scope only) and `declared_tools`. A plugin skill
  is built by `load_plugin_skills(plugin: &PluginDir)`, which knows `plugin.root` but does not
  keep it on the `Skill`.
- `rust/fontaine-sdk/src/core/plugins.rs::expand_plugin_dirs` already expands
  `${CLAUDE_PLUGIN_ROOT}`/`${CLAUDE_PROJECT_DIR}` for hooks and MCP servers, but not in skill text.
- `SessionState` (`core/gate.rs`) carries `session_id`, `effort()` and `scope().primary()` (the
  primary root), which is all the session-dependent data needed.
- Fontaine has no per-plugin persistent data directory.

### Observed Claude Code behavior (`claude -p`, user skill, 2026-12-05)

- `${CLAUDE_SKILL_DIR}`: the absolute directory of `SKILL.md`. `${CLAUDE_PROJECT_DIR}`: the
  project root. `${CLAUDE_SESSION_ID}`: the session UUID. `${CLAUDE_EFFORT}`: `medium`.
- `${CLAUDE_PLUGIN_ROOT}` in a non-plugin skill, and an unknown `${CLAUDE_FOO}`, stay literal.
- Argument `x${CLAUDE_SKILL_DIR}y $1` comes out as `x/abs/skill/diry $1`. A `${CLAUDE_*}` in an
  argument is substituted, and an argument placeholder in an argument is not.
- `` !`echo "[$CLAUDE_SKILL_DIR]"` `` prints `[]`. The bare form is **not** exported as an
  environment variable. Outside bypass mode, Claude Code refuses the command ("A variable in
  this command can't be checked before it runs").
- The rendered text starts with `Base directory for this skill: <dir>` and a blank line.

## Design

### Data

Add `plugin_root: Option<PathBuf>` to `Skill`. `load_plugin_skills` sets it to `plugin.root`. Every
other loader sets `None`. The skill directory is `skill.path.parent()`. For a plugin command
file (`commands/x.md`), that parent is the commands directory, which matches Claude Code's "the
directory containing the file".

### Substitution (`skills.rs`)

A new pure function in `skills.rs`:

```rust
pub struct SkillVars<'a> {
    pub skill_dir: &'a Path,
    pub project_dir: &'a Path,
    pub session_id: &'a str,
    pub effort: Option<Effort>,
    pub plugin_root: Option<&'a Path>,
}
pub fn substitute_vars(text: &str, vars: &SkillVars<'_>) -> String
```

It does one left-to-right scan for `${NAME}` and replaces only these names:
`CLAUDE_SKILL_DIR`, `CLAUDE_PROJECT_DIR`, `CLAUDE_SESSION_ID`, `CLAUDE_EFFORT` (only when
`effort` is `Some`), and `CLAUDE_PLUGIN_ROOT` (only when `plugin_root` is `Some`). Everything
else is left byte-for-byte, including `${CLAUDE_PLUGIN_DATA}`, unknown names and an unclosed
`${`. A single scan means a substituted value is never re-scanned. Paths render with
`Path::display()`.

`SkillRuntime::expand` becomes:

1. `lend_rules`, which now substitutes the rules (below).
2. `body = substitute_vars(&substitute(&skill.body, arguments), &vars)`. Arguments go first, then
   the variables, matching the observed order. `substitute` already never re-expands argument
   text, so `$1` inside an argument stays literal.
3. The `InvokedSkill` note uses this substituted body, which is what the user's typed skill
   actually says.
4. `parts()` and the `!` commands run on the substituted body, so a command sees absolute paths.
5. The returned text is `Base directory for this skill: <skill_dir>\n\n` followed by the
   rendered body. The prefix goes outside the `InvokedSkill` excerpt, which keeps that excerpt
   about the skill's own words.

`vars` is built from `skill.path.parent()`, `self.state.scope().primary()`,
`self.state.session_id`, `self.state.effort()` and `skill.plugin_root`.

### `allowed-tools` rules

In `lend_rules`, before granting, map each rule's `specifier` through `substitute_vars`. This
applies to user-scope `allowed_tools` and to a trusted plugin skill's specific rules, and to the
`declared` strings sent to the guardian as context, so the guardian sees the same text the
command will have. Trust is unchanged: a plugin skill still lends nothing until trusted, and the
digest still pins the file as written. One check comes first. If a substituted value contains a
`*`, Fontaine refuses to lend that rule and warns once through `state.warn`. A `*` in a path would
turn a specific rule into a wildcard.

### No environment export

Bare `$CLAUDE_SKILL_DIR` in a `!` command is not exported, as in Claude Code. The base-directory
line is what lets a model resolve a sibling file when a skill uses the bare form, as the dev-skills
loop skills do. With it, the model does not search the filesystem.

## Implementation Steps

1. `core/extensions.rs`: add `plugin_root: Option<PathBuf>` to `Skill`. Set it in
   `load_plugin_skills` and set `None` in `load_skill`'s default path. Update every struct literal
   in the tests (`fontaine-tui/src/{confirm_prompt,linear,reports,skill_trust_prompt}.rs` and any
   others the compiler finds).
2. `core/skills.rs`: add `SkillVars` and `substitute_vars` with unit tests. Wire them into `expand`
   and `lend_rules` as described in Design, and add the base-directory prefix.
3. Update existing tests that assert exact expanded text (`fontaine-sdk/tests/extensions.rs`,
   `trusted_skills.rs`) for the prefix.
4. Add the integration test (see Testing Strategy).
5. Docs (see Documentation). Add a Decisions line to the master plan's `### Extensibility`
   section.

## Files to Modify

- `rust/fontaine-sdk/src/core/skills.rs`
- `rust/fontaine-sdk/src/core/extensions.rs`
- `rust/fontaine-sdk/tests/extensions.rs`, `rust/fontaine-sdk/tests/trusted_skills.rs`
- `rust/fontaine-tui/src/{confirm_prompt,linear,reports,skill_trust_prompt}.rs` (struct literals)
- `rust/fontaine/tests/` (new headless test, in an existing skills/plugin test file)
- `docs/extensions.md`, `docs/plugins.md`
- `tasks/fontaine_harness_plan.md` (Decisions)

## Trade-offs

- **Export the bare form as environment variables (issue item 2)** was rejected. Claude Code
  does not do it (observed above), and doing it would make Fontaine-only skills that break in
  Claude Code. The base-directory line covers the stall the issue reports.
- **Substituting at load time** (in `extensions.rs`) was rejected. The project dir, session id
  and effort are session state, and a `/reload-plugins` or a `/effort` change would leave them
  stale. Substituting in `expand` costs one string scan per invocation.
- **Reusing `expand_plugin_dirs`** was rejected. It uses chained `replace`, which re-scans
  substituted values and does not know the skill-only names. One small scanner keeps the
  single-pass guarantee.

## Decisions

- 2026-12-05: `${CLAUDE_PLUGIN_DATA}` stays literal. Fontaine has no persistent per-plugin data
  directory, and inventing one is out of scope.
- 2026-12-05: `${CLAUDE_EFFORT}` stays literal when the session has no effort set. Fontaine's
  "none" has no Claude Code word.
- 2026-12-05: A rule whose substituted specifier contains `*` is not lent. This is stricter than
  Claude Code, which keeps a path from widening a specific rule into a wildcard.

## Documentation

- `docs/extensions.md`, "Slash commands and arguments" and "Commands in a skill": list the
  `${CLAUDE_*}` variables, the ordering (arguments first), the plugin-only ones, that the bare
  shell form is not exported, and the base-directory line. In "`allowed-tools`", note that
  specifiers are substituted.
- `docs/plugins.md`: under the `${CLAUDE_PLUGIN_ROOT}` paragraph, note that it also expands in
  plugin skill text and rules, and that `${CLAUDE_PLUGIN_DATA}` is not supported.

## Testing Strategy

Unit tests in `skills.rs`:
- `substitute_vars` replaces every known name, leaves `${CLAUDE_PLUGIN_ROOT}` literal without a
  plugin root, leaves `${CLAUDE_PLUGIN_DATA}`, `${CLAUDE_FOO}` and an unclosed `${` alone, and
  does not re-scan a value that contains `${CLAUDE_SKILL_DIR}`.
- Argument order: `substitute_vars(substitute("$ARGUMENTS", "x${CLAUDE_SKILL_DIR}y $1"))` gives
  `x<dir>y $1`.
- A `!` command written with `${CLAUDE_SKILL_DIR}` reaches `parts()` with the absolute path.

SDK integration tests (`fontaine-sdk/tests/extensions.rs`, `trusted_skills.rs`, real pipeline):
- A plugin skill whose text has `${CLAUDE_SKILL_DIR}`, `${CLAUDE_PLUGIN_ROOT}` and a
  `` !`echo ${CLAUDE_SKILL_DIR}` `` expands to absolute paths, and its output starts with the
  base-directory line.
- A user skill whose `allowed-tools` has `Bash(echo ${CLAUDE_SKILL_DIR})` lends a rule that
  allows the substituted command with no prompt. A skill dir containing `*` lends nothing and
  warns.
- The `InvokedSkill` excerpt holds substituted text and no base-directory line.

Headless regression for the reported stall (`rust/fontaine/tests/`, through `fontaine -p` with
fixture models): a user skill `loop` whose `!` command reads its sibling,
`` !`cat "${CLAUDE_SKILL_DIR}/../sibling/SKILL.md"` ``, renders the sibling's text with no approval
requested. This pins the bug that happened in the wild end to end, through the real surface.
That covers what a unit test against `SkillRuntime` cannot: the `-p` wiring of the session's
project dir and session id.

## Open Questions

None.

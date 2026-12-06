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

`map_tool_entry` parses its entry, and `parse_rule` rejects a shell word holding a parameter
expansion. So for an entry that holds a `${CLAUDE_*}` name, `load_skill` replaces all six names
(`CLAUDE_SKILL_DIR`, `CLAUDE_PROJECT_DIR`, `CLAUDE_SESSION_ID`, `CLAUDE_EFFORT`,
`CLAUDE_PLUGIN_ROOT`, `CLAUDE_PLUGIN_DATA`) with a placeholder literal path and passes the result to `map_tool_entry` only to validate it (the
function itself is unchanged). The mapped text of the original entry, variable intact, is kept
unparsed as a string in a new `Skill` field `var_entries: Vec<String>`. `declared_tools` and
`allowed_tools` keep the parsed `Rule`s of entries without a variable.

The trust paths must see `var_entries` too, shown as written: `skill_trust.rs`
`untrusted_with_tools`, `split_tools` and `record_of` (the trust prompt and the stored record), and
the untrusted-plugin warning in `lend_rules`. The doc comment on `Skill.declared_tools` is updated.

`split_tools` (trust prompt, `fontaine plugin trust`, trust record) and `lend_rules` classify a
`var_entries` string as specific or wildcard by parsing its placeholder-substituted form, the form
`load_skill` validated, and applying `is_wildcard_shell`. The original text is shown in the chosen
list. The real substitution at lend time cannot move an entry between the lists: if the real
substituted rule's wildcard class differs from the placeholder's, the entry is refused like any
other bad substitution. The character refusal below should make that impossible.

In `lend_rules`, each `var_entries` string is substituted with `substitute_vars` and only then
parsed into a `Rule`. Only shell-class rules (`Specifier::Shell`: `Bash`, `Monitor`) are substituted. A variable
entry for any other specifier class (a path tool such as `Read(${CLAUDE_SKILL_DIR}/**)`, where a
leading `/` anchors to the workspace roots, not the filesystem) is refused at lend time with the
warning below; it is never rewritten to a `//` filesystem anchor. This applies to user-scope entries and to a trusted plugin skill's entries.
Each substituted rule is added to the parsed rules before the existing specific/wildcard split
runs: specific rules are lent, and wildcard rules go to `TrustedSkillNote.declared`, as for
`declared_tools` today. Trust is unchanged: a plugin skill still lends nothing until trusted, and
the digest still pins the file as written. Fontaine refuses to lend an entry, and warns through
`state.warn`, if any substituted value contains `*`, `?`, `[`, `]`, `\`, whitespace or a quote
character, or if the substituted text no longer parses with `parse_rule`. A name that cannot be
resolved at lend time (`CLAUDE_PLUGIN_DATA`, `CLAUDE_EFFORT` unset, `CLAUDE_PLUGIN_ROOT` in a
non-plugin skill) is refused the same way, not at load. It never panics. The warning is
deduplicated per skill and entry, the way `warn_skill_not_trusted` uses `skill_warned`.

On Windows every skill, project and plugin directory contains `\`, so the character refusal
means no rule naming a directory variable is ever lent there. There is no Windows exception for `\` and no `/`
rendering for rule text. Body and `!` command substitution is unaffected.

## Implementation Steps

1. `core/extensions.rs`: add `plugin_root: Option<PathBuf>` and `var_entries: Vec<String>` to
   `Skill`. Set `plugin_root` in `load_plugin_skills` and `None` in `load_skill`'s default path.
   Validate entries with variables against a placeholder path, as in Design. Update the doc
   comment on `declared_tools`. Update every struct literal in the tests (`fontaine-tui/src/{confirm_prompt,linear,reports,skill_trust_prompt}.rs` and any
   others the compiler finds).
2. `core/skills.rs`: add `SkillVars` and `substitute_vars` with unit tests. Wire them into `expand`
   and `lend_rules` (substitute `var_entries`, then `parse_rule`) as described in Design, and add
   the base-directory prefix. Add a `SessionState` method in `core/gate.rs`, next to
   `warn_skill_not_trusted`, that warns once per (skill, entry). Make `skill_trust.rs` (`untrusted_with_tools`, `split_tools`,
   `record_of`) and the untrusted-plugin warning in `lend_rules` cover `var_entries`.
3. Update existing tests that assert exact expanded text (`fontaine-sdk/tests/extensions.rs`,
   `trusted_skills.rs`) for the prefix.
4. Docs (see Documentation) and a `CHANGELOG.md` `[Unreleased]` entry for #879. Add a Decisions
   line to the master plan's `### Extensibility` section.

## Files to Modify

- `rust/fontaine-sdk/src/core/skills.rs`
- `rust/fontaine-sdk/src/core/extensions.rs`
- `rust/fontaine-sdk/src/core/skill_trust.rs`
- `rust/fontaine-sdk/src/core/gate.rs`
- `rust/fontaine-sdk/tests/extensions.rs`, `rust/fontaine-sdk/tests/trusted_skills.rs`
- `rust/fontaine-tui/src/{confirm_prompt,linear,reports,skill_trust_prompt}.rs` (struct literals)
- `docs/extensions.md`, `docs/plugins.md`, `docs/guardian.md`
- `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md` (Decisions)

## Decisions

- 2026-12-05: Bare `$CLAUDE_*` is not exported to `!` commands, matching Claude Code. The
  base-directory line covers the stall.
- 2026-12-05: Substitution happens in `expand`, not at load, because project dir, session id and
  effort are session state.
- 2026-12-05: A one-pass scanner is used, not `expand_plugin_dirs`, so substituted values are
  never re-scanned.
- 2026-12-05: Variable `allowed-tools` entries are not kept in `declared_tools` as
  placeholder-substituted `Rule`s, because the trust prompt would show placeholder paths.
- 2026-12-05: `${CLAUDE_PLUGIN_DATA}` stays literal. Fontaine has no persistent per-plugin data
  directory, and inventing one is out of scope.
- 2026-12-05: `${CLAUDE_EFFORT}` stays literal when the session has no effort set. Fontaine's
  "none" has no Claude Code word.
- 2026-12-05: A rule whose substituted value contains `* ? [ ] \`, whitespace or a quote, or
  whose substituted specifier fails `parse_rule`, is not lent (one warning). This is stricter than
  Claude Code, which keeps a path from widening a specific rule or breaking its parse.
- AFK: 2026-12-05: On Windows no `allowed-tools` rule naming a directory variable (`SKILL_DIR`,
  `PROJECT_DIR`, `PLUGIN_ROOT`) is lent, because every path holds `\` and the character refusal stands (fail closed); lending tests are `#[cfg(unix)]`.
- AFK: 2026-12-05: Variables are substituted only in shell-class `allowed-tools` rules; a
  variable entry in a path-class (or other non-shell) rule is refused at lend time with one
  warning, not rendered with a `//` anchor, which would widen grants outside the workspace.

## Documentation

- `docs/extensions.md`, "Slash commands and arguments" and "Commands in a skill": list the
  `${CLAUDE_*}` variables, the ordering (arguments first), the plugin-only ones, that the bare
  shell form is not exported, and the base-directory line. In "`allowed-tools`", note that
  shell-rule specifiers are substituted, that a variable in any other rule (such as
  `Read(${CLAUDE_SKILL_DIR}/**)`) is refused with a warning, and that on Windows no variable
  rule is lent.
- `docs/guardian.md`: the `invoked_skill` text is the skill text after argument and `${CLAUDE_*}`
  substitution and before its `!` commands run; it excludes the base-directory line.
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
  allows the substituted command with no prompt, and such an entry loads without error
  (`#[cfg(unix)]`). A skill dir containing whitespace lends nothing and warns (both OSes).
- A user skill whose `allowed-tools` has `Read(${CLAUDE_SKILL_DIR}/**)` loads, lends nothing, and
  warns exactly once; a read of a file in the skill dir is not allowed by it.
- The `InvokedSkill` excerpt holds substituted text and no base-directory line.
- `${CLAUDE_PROJECT_DIR}` and `${CLAUDE_SESSION_ID}` expand to the rig's primary root and session
  id.
- Trust paths (`skill(...)` fixture in `fontaine-tui/src/skill_trust_prompt.rs`, the
  `trusted_skills.rs` setup):
  - `split_tools` and `record_of` list a variable entry as written, classified by its placeholder
    form.
  - `untrusted_with_tools` returns a plugin skill whose only `allowed-tools` entry has a variable.
  - A trusted plugin skill lends its substituted specific rule and notes its wildcard one
    (`#[cfg(unix)]`).
  - Each unresolvable name (`CLAUDE_PLUGIN_DATA`, `CLAUDE_EFFORT` unset, `CLAUDE_PLUGIN_ROOT` in a
    non-plugin skill) is refused with exactly one warning.

## Open Questions

None.

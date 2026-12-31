# Skills, agent files and output styles

Three kinds of file extend what Fontaine tells the model, and each has Claude Code's frontmatter, so
files from a `.claude/` directory work by copying. Skills, agent files and output styles are not
read from `.claude/`; instruction files are (see [Instruction files](instructions.md)).

| Kind | File | What it is |
|---|---|---|
| Skill | `skills/<name>/SKILL.md` | Instructions for a kind of task, loaded when asked for. Also a `/name` command. |
| Agent file | `agents/<name>.md` | A [subagent type](agents.md#agent-types). |
| Output style | `output-styles/<name>.md` | A change to how the agent writes, chosen with `/output-style`. |

They live under two roots: `<config dir>/` (yours, loaded in every session) and
`<root>/.fontaine/` (the repository's, from the primary workspace root only). Extra roots added
with `--add-dir` contribute nothing. Installed [plugins](plugins.md) load between the two, under
namespaced `plugin:name` names. These files are prompt content, so they load whether or not
you trust the workspace; what they may *do* is limited as described below.

## Frontmatter

A file starts with a `---` block of `key: value` lines, then the body. Values can be plain or quoted
text, a list written `[a, b]` or one item per `- ` line, or a `|` / `>` text block. A key Fontaine
does not know is ignored, so files written for Claude Code load.

### Skills

| Key | Meaning |
|---|---|
| `name` | The skill's name; the directory name when absent. Letters, digits, `-` and `_`. |
| `description` | One line listed in the system prompt, so the model knows when to load the skill. The first line of the body when absent. |
| `allowed-tools` | Rules lent to the agent while the skill is active; see below. A plugin skill's count only after you [trust](#trusted-skills) it. |
| `disable-model-invocation` | `true` keeps the skill out of the model's skill list and refuses the `skill` tool; only you run it, as `/name`. |
| `user-invocable` | `false` hides the skill from the `/` menu and from `/name`; only the model loads it. Default `true`. |
| `argument-hint` | Shown after the name in the `/` menu, such as `[issue-number]`. |
| `model` | Checked and otherwise unused. |

### Agent files

| Key | Meaning |
|---|---|
| `name`, `description` | As above; the file name when `name` is absent. |
| `tools` | The tools of the type: a list or a comma-separated string. Absent means every tool the parent has. |
| `disallowedTools` | Tools taken away from that set. |
| `model` | `inherit` (no model: the session's), a [role](configuration.md#modelsroles) name (`sonnet`, `coding`), `$main`, `$guardian_default` or `<account>/<model>`. A role you have not defined is an error in your own file and a startup warning in a repository's or a plugin's, whose agent then runs on the session model. A skill's `model` is checked and not used. |
| `effort` | `inherit` (the session's level), `off`, `low`, `medium`, `high` or `max`. |
| `permissionMode` | `inherit`, `default` (that is, `manual`) or `dontAsk`. |

The body is the subagent's instructions.

### Output styles

`name` (the file name when absent) and `description`. The body is added to the system prompt.

## Tool names

The same names, with a Claude Code name first, are what [Agent SDK mode](agent-sdk.md) shows on
its wire and accepts in `--allowedTools`, `--disallowedTools` and `--tools`. Programmatic agent
types from an SDK host are a session-only origin: they are not files, and a plugin reload keeps them.

`tools`, `disallowedTools` and `allowed-tools` take Claude Code's tool names, renamed on load:

| Claude Code | Fontaine |
|---|---|
| `Read` | `read` |
| `Edit`, `MultiEdit` | `edit` |
| `Write` | `write` |
| `NotebookEdit` | `notebook_edit` |
| `Glob`, `Grep`, `LS` | `glob`, `grep`, `ls` |
| `Bash` | `shell` |
| `BashOutput`, `BashOutputTool`, `TaskOutput`, `AgentOutput`, `AgentOutputTool` | `job_output` |
| `KillShell`, `KillBash`, `TaskStop` | `job_cancel` |
| `Monitor` | `monitor` |
| `LSP` | `lsp` |
| `PowerShell` | `powershell` |
| `WebFetch` | `webfetch` |
| `WebSearch` | `websearch` |
| `Task`, `Agent` | `agent` |
| `Skill` | `skill` |
| `SendMessage` | `send_message` |
| `SubagentHandback` | `subagent_handback` |
| `AskUserQuestion` | `ask_user_question` |
| `TodoWrite` | `todo_write` |
| `CronCreate` | `cron_create` |
| `CronList` | `cron_jobs` |
| `CronDelete` | `cron_delete` |
| `ScheduleWakeup` | `schedule_wakeup` |

A `(specifier)` is kept as written, so `Bash(git *)` becomes `shell(git *)`, and the result must
be a valid [permission rule](permissions.md#rules). Fontaine's own names (`shell`,
`mcp__github__create_issue`) are accepted as they are. In an agent file, an entry with a specifier
limits that tool: the subagent may use `shell` only as `git status`, and a `disallowedTools` entry
with a specifier forbids just the calls it matches.

**Anything else is an error that stops startup with exit code 2 and names the file**: a Claude Code
tool Fontaine does not have (`REPL`, say), the colon form
`Bash(git add:*)`, which is not Fontaine's rule syntax, and a `model` that is neither a role name nor a
model reference (`two words`). So are keys that would run something or change permissions from
inside a file: `hooks` and `mcpServers` in an agent or skill file, and `permissionMode` in a
skill. Files load without workspace trust, so they carry no executables of their own.

## Skills

The names and descriptions of the skills go into the system prompt, between the instructions files
and the output style. The body loads through the `skill` tool, which takes the skill's name and
optional `args`, substituted as for `/name args`. Because it can load nothing but skill text,
`skill` is a read-only tool and needs no approval; what the skill then asks the model to do goes
through the permission pipeline like anything else. Arguments the model supplies can form `!`
commands just as typed ones do; those are still gated as `shell` (see [Commands in a
skill](#commands-in-a-skill)), and `allowed-tools` rules lent by a user-scope skill can apply to
them. A personal skill outranks a repository skill of the same name. In the terminal UI, `/skills`
lists every loaded skill with its scope.

### Reloading

Skills, agent files and output styles load when a session starts. To pick up added, edited and
removed ones in your user and project directories and in installed plugins without restarting,
run `/reload-plugins` between turns: the skill index in the system prompt, the `/` menu, the
`skill` tool and the agent types follow, the conversation stays, and a trust you recorded with
`/skills trust` takes effect. At each turn boundary Fontaine also checks the modification times
of these files (and of plugin manifests, `plugins.toml` and `skill-trust.toml`) and, when
something changed since the last load, says once: "skills/plugins changed on disk — run
/reload-plugins". It never applies a change by itself, so a stray edit cannot alter the toolset
or cost a prompt-cache miss unexpectedly. The system prompt is rebuilt only when what the model
sees changed; skill text it read earlier in the conversation is not rewritten, and the next turn
says which skills changed or went away so the model treats that text as possibly stale. See
[Plugins](plugins.md#in-the-terminal-ui) for the plugin side.

### Slash commands and arguments

A skill with `user-invocable` not `false` is the command `/name`. Typing `/` lists the commands
and skills with their `argument-hint`. `/name some arguments` runs the skill with the rest of the
line as its arguments:

- `$ARGUMENTS` is replaced by the whole argument string, `$ARGUMENTS[N]` and `$N` by the N-th
  argument counting from 0 (words, with single or double quotes keeping one together); one past the
  end is empty.
- A body with no such placeholder gets `ARGUMENTS: <arguments>` appended when there are arguments.
- Arguments are substituted first, then these variables, in the text, in `!` commands and in
  `allowed-tools` shell rules: `${CLAUDE_SKILL_DIR}` (the directory holding the skill file),
  `${CLAUDE_PROJECT_DIR}` (the primary root), `${CLAUDE_SESSION_ID}`, `${CLAUDE_EFFORT}` (only when
  the session has an effort set) and, in a [plugin](plugins.md) skill only, `${CLAUDE_PLUGIN_ROOT}`.
  A name with no value, an unknown name and `${CLAUDE_PLUGIN_DATA}` (Fontaine has no per-plugin data
  directory) stay as written. A substituted value is never scanned again, so a placeholder or
  variable inside an argument is not expanded a second time.
- The text the model reads starts with `Base directory for this skill: <dir>` and a blank line.

A built-in command wins over a skill of the same name or alias. The skill gets no `/` menu entry,
startup names it, and the model can still load it with the `skill` tool.

What you typed (`/name some arguments`) is recorded as your message; the skill's text is the
agent's prompt for that turn, not your words.

### Commands in a skill

A line `` !`git status` `` in a skill body, or a fenced block that starts with `` ```! ``, is a
command run when the skill loads, with its output put in its place. Arguments are substituted
first. Each command goes through the permission pipeline **as a `shell` call by the agent that
loaded the skill**: it asks, is judged by the guardian or is denied exactly as if the model had
called `shell`. A denied command's place shows `[command failed: ...]` and the skill still loads.
On Windows without Git Bash there is no `shell`, so each command is reported as not run
(`[command not run: the shell tool is not available]`) and the skill still loads.
The bare shell form `$CLAUDE_SKILL_DIR` is not exported to a command, as in Claude Code; write
`${CLAUDE_SKILL_DIR}` and it is replaced before the command runs.
A repository's skill commands run only when the workspace is trusted; a headless run
(`fontaine -p`) runs them without asking, as it does for hooks and MCP servers, unless
`[headless] require_trust = true` and the workspace is not trusted.

### `allowed-tools`

A skill from your own config directory can lend rules, in the `Tool(specifier)` grammar, to the
agent that runs it:

```yaml
---
description: Run the test suite
allowed-tools: Bash(cargo test), Read
---
```

They act like allow rules (after the floor and the mode, suspended in `auto` if broad) from the
moment the skill is loaded until the end of that user turn, whether it was loaded by `/name` or by
the `skill` tool. They belong to the invoking agent only: a subagent it starts does not get them.
A subagent that holds `skill` (a `worker`, or a `fork`) can load skills itself: its `!` lines run
only when it holds `shell`, and the `allowed-tools` it is lent last until the end of the user's
turn (not its own run) and never get it past its type's or an ancestor's restrictions. A
repository's skill cannot approve calls, so its `allowed-tools` is checked and then ignored, and
it can never be trusted. A [plugin](plugins.md) skill's `allowed-tools` is checked and ignored
until you trust it.

A skill may name `send_email` too, a Fontaine-only tool: it loads on any Fontaine that has the
tool, and a call is refused when `[email]` is absent, while an older Fontaine without the tool
refuses the skill at load.

The specifier of a shell rule (`Bash`, `Monitor`) may name the `${CLAUDE_*}` variables above, as in
`Bash(${CLAUDE_SKILL_DIR}/run.sh *)`; they are substituted when the skill is loaded. A rule is not
lent, with one warning, when a substituted value holds `*`, `?`, `[`, `]`, `\`, whitespace or a
quote, when the result no longer parses, or when a name has no value. This is stricter than Claude
Code. A variable in any other rule, such as `Read(${CLAUDE_SKILL_DIR}/**)`, is refused with a
warning, because a leading `/` in a path rule anchors to the workspace roots. On Windows every
directory holds a `\`, so no rule naming a directory variable (`${CLAUDE_SKILL_DIR}`,
`${CLAUDE_PROJECT_DIR}`, `${CLAUDE_PLUGIN_ROOT}`) is lent there.

### Trusted skills

Trusting a skill says that you have read its `allowed-tools` and want them honoured. It is for
your own skills and for plugin skills, whose `allowed-tools` would otherwise be ignored, so a
step the skill documents does not stall an unattended run.

```
fontaine plugin trust dev-skills:pr       # one skill, named as /skills shows it
fontaine plugin trust dev-skills          # every skill the installed plugin has now
fontaine plugin trust dev-skills:*        # the same, named explicitly
fontaine plugin untrust dev-skills:pr
fontaine plugin untrust dev-skills:*      # every trusted skill of the plugin
```

A bare name that is both an installed plugin and a skill is refused as ambiguous: name the skill
with `<plugin>:<skill>`, or the plugin's skills with `<plugin>:*`.

`trust` prints each skill's digest, its `allowed-tools` split as below, and the `!` commands it
runs, then asks for confirmation. Without a terminal it refuses unless you pass `--yes`, which
skips only the question. In the terminal UI, `/skills trust` accepts the same forms (`<skill>`, `<plugin>`, `<plugin>:*`), shows the same and asks once, the [`/plugins` dialog](plugins.md#in-the-terminal-ui) grants a
skill's `t`/`T` and revokes it with `x` after a confirmation, and
`/plugin install` asks it for each of the plugin's skills that declares `allowed-tools`, while
`fontaine plugin install` on a terminal asks once for all of them. A
trust or untrust applies from `/reload-plugins` in a running session, or from the next session
start. The record is
`<config dir>/skill-trust.toml`, [described here](configuration.md#skill-trust).

While the record matches the skill file, for the agent that runs the skill and until the end of
that user turn:

- a **specific** rule (a shell command with no wildcard such as `Bash(git status)`, and every
  non-shell tool such as `Read`) acts as an allow, after the floor, your deny and ask rules and
  hooks, like any other allow rule;
- a **wildcard** shell rule (`Bash(git *)`, `Bash(npm run *)`, a bare `Bash`) is never an allow, in
  any mode. The [guardian](guardian.md#trusted-skills) is told that the skill is running and which
  classes of command it declares, so a routine step of that class is easier to allow, while a
  force-push or a delete is still judged on its own, unless the skill's text prescribes that step
  and you ran the skill by typing its command (below).

Trusting a plugin skill also lets its text count as your instruction when you run it by typing its
command: the guardian reads the steps the text spells out, such as a `git push
--force-with-lease=<branch>:<tip>`, as if you had typed them (see
[the guardian](guardian.md#trusted-skills) for what stays judged on your own words). A skill in
your own skills directory counts without trust. A project skill never counts. A skill the model
loads on its own with the `skill` tool never counts.

A skill in your own skills directory keeps lending all of its rules as before, trusted or not;
trusting it adds the note for the guardian.

The record pins the skill file by digest. When the file changes (an edit, or a plugin
[update](plugins.md#auto-update)), the trust is suspended: a plugin skill's `allowed-tools` are
off, a skill of yours falls back to the behaviour above without the guardian note, and a notice at
the next start or reload says so. Run `/skills trust <skill>` to see what changed and trust the new version.
`/skills` marks each skill `(trusted)` or `(changed (re-trust))`. A headless run never asks: a
changed or untrusted plugin skill that declares `allowed-tools` lends nothing and warns once.

## Agent files

An agent file adds a type to the registry that `agent` offers; see
[Subagents](agents.md#agent-types) for how types combine. A file in your config directory follows
the rules of `[agents.types]`: `permissionMode` is `inherit`, `default` or `dontAsk`, and
`acceptEdits`, `auto` and `bypassPermissions` are errors.

A file in a repository can only narrow what its parent can do:

- `model` is `inherit`, a [role](configuration.md#modelsroles) name or `$main`, never an
  `<account>/<model>`, a list or `$guardian_default`: a role names no endpoint, because you define
  every role. A role you have not defined runs the agent on the session model, with a warning at
  startup that names the file and the role. The `agent` tool's per-call `model` is refused for it;
- no `effort`, other than `inherit`: it runs at the session's level;
- `permissionMode` is `default` (the default) or `dontAsk`, never `inherit`;
- every tool in `tools` is a tool the parent has: a built-in tool, or a tool of an MCP server that
  is configured for the session.

A plugin's agent files follow the same project rules. One relaxation: a plugin agent file that
names an MCP server neither the plugin ships nor the session has is skipped with a warning, not an
exit-2 startup error — whether that server exists is your configuration, not a defect in the
file.

A file that breaks these is an error that stops startup with exit code 2.

## Output styles

`/output-style` lists the styles, `/output-style <name>` switches to one for the next turn and
`/output-style none` removes it. The style's text is added to the agent's system prompt after the
skill list. It changes nothing the guardian sees: the guardian's request and prompt are the same
with and without a style.

## Porting from `.claude/`

Copy `skills/`, `agents/` and `output-styles/` into `<config dir>/` or `<root>/.fontaine/`, then:

- check the `tools`, `disallowedTools` and `allowed-tools` lines against the table above, and drop
  the colon form (`Bash(git add:*)` becomes `Bash(git add *)`);
- define the Claude Code model aliases your files use (`sonnet`, `opus`) as
  [roles](configuration.md#modelsroles), for example `sonnet = ["work/claude-sonnet-5"]`, or replace them in `model` with `inherit` or a
  `<account>/<model>`. A skill with `model: sonnet` loads either way; Claude Code's per-skill model override is not applied;
- remove `hooks` and `mcpServers` from the file and declare them in [settings](configuration.md)
  (`[[hooks.*]]`, `[mcp.servers.*]`), where they are subject to workspace trust;
- in a skill, remove `permissionMode`.

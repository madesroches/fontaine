# `fontaine doctor`

`fontaine doctor` answers "why isn't my setup doing what I wrote?". It reads the settings layers,
workspace trust, the models, the MCP servers, the instruction files, hooks and skills, and the
auto-memory store, and reports what loaded, what did not, and why. It starts no session, sends no
prompt, and changes nothing: it never repairs or deletes a file and writes none of your
configuration. The two exceptions are an expiring OAuth token, which resolving a model may refresh
and save, as any session would, and `--fix`, which rewrites the auto-memory index after you confirm
the edits (see [Curing memory findings](#curing-memory-findings)).

```
fontaine doctor [--fix] [--format text|json] [--connect yes|no] [--all]
```

| Flag | Meaning |
|---|---|
| `--fix` | Cure the mechanical [auto-memory](memory.md#curing) findings by rewriting `MEMORY.md`: a dangling or duplicate index line is removed and an orphan topic file is linked. Shows every edit and asks for confirmation on a terminal; refused without one. |
| `--format text\|json` | The report as text (the default) or as one JSON object. |
| `--connect=yes\|no` | Whether to start the MCP servers a session would start and count their tools. The default is `yes`; write `--connect=no` to skip the probe. |
| `--all` | Also list the settings no layer set. By default only the keys a layer set are listed. |

A prompt that is exactly `doctor` runs the subcommand under `fontaine -p`; write
`fontaine -p -- doctor` to send "doctor" as a literal prompt. The global flags that shape a
session (`--settings`, `--model`, `--effort`, `--cd`, `--add-dir`, `--allowed-tools`,
`--disallowed-tools`, `--in-container`) apply, so the report describes the session those flags would start.

## Exit code

`0` when no check failed (warnings are allowed), `1` when any finding is a `fail`. A settings file
that does not load is reported inside the report, not as a bare exit-2 error: diagnosing it is the
command's purpose.

`--fix` adds two more ways to exit `1`: a refusal — a plan with edits and no confirming terminal, an
index the repair could not read, or an edit that could not be applied — and an index that was written
whose audit record could not be appended afterwards. Both print the reason on stderr and leave the
report on stdout. A store the repair will not rewrite (a missing or unusable store, an unusable
index) is not a refusal: its plan is empty, so the exit code is the report's own.

Every finding has a level:

- `ok`: nothing to do.
- `warn`: worth knowing, but a session still works as configured, such as an untrusted workspace,
  an MCP server that failed to start, or a model notice.
- `fail`: something stops a session from working as configured, such as a settings file that does
  not load, a guardian model that is unavailable, an unreadable `trust.toml`, a plugin or skill
  file that fails to load, or a memory index that points at a file that does not exist.

## Sections

**Install.** The version, the config and data directories, and the workspace root. When the
directories cannot be determined, that is the only section and it fails.

**Config layers.** One row per layer: managed (reserved, shown as not supported), user, project,
project-local and `--settings`. Each is absent, loaded, or failed. Doctor reads each file on its
own, so a bad layer does not hide the others; every failing layer shows its first rejected key
with the reason, or its parse error with the file and position. A project key the scope policy
forbids is named, as in `permissions.default_mode cannot be set from project scope`. A
project-local file that loads as project settings (because git tracks it, or the workspace is not
trusted) shows why. If the settings as a whole still fail to load, the loader's own error follows
as a `load` row; it can come from a check across layers, such as a bad `--allowed-tools` rule or
an inconsistent `[network]` section. The sections that need the settings are then reported as
`skipped: config did not load`.

**Effective settings.** The keys the [`/config`](tui.md#settings-panel) panel shows, with the value
a session would use and the layers that supplied it. Values come from the same renderers as
`/config`: account credentials and `[env]` values are never printed, only names, and command settings
(`statusline.command`, `guardian.scanner_command`) print as `<program> (+N args)`, the composition
script as `set` (so is `statusline.script`) and its params as `<hidden>` (keys only).

**Trust.** Whether the workspace root is trusted (an untrusted one is a warning), whether
`trust.toml` can be read, and what the repository defines that would load: hooks, MCP servers and
skills. It states the two outcomes separately. A headless run loads all of it and starts every
server, unless `[headless] require_trust = true` and the workspace is not trusted. The interactive
UI loads it only for a trusted workspace and asks before starting an unapproved repository server.
See [workspace trust](configuration.md#workspace-trust).

**Guardian and models.** The resolved main model, the guardian model and how it was chosen
(`pinned`, `default` or `main model`), the guardian profile, and any startup notice. An
unavailable guardian model is a failure, because every call the guardian must judge would be
denied. A model that does not resolve (no main model, a missing credential, an unknown model, a
pinned guardian on an unknown account) is a failure that shows the full error chain. Doctor adds
no reachability probe of its own: an account with a static `models` list is not contacted, and a
listing account is asked for its models once, with a 10 second limit, as `fontaine models` does. Resolving a model refreshes an expiring OAuth token and saves it, as a
session would.

**MCP servers.** Each configured server with its origin (`local`, `project`, `user`, `project-local`,
`cli` or `plugin`; a repository's `.mcp.json` is `project`), transport and approval state, and whether
it connected (`connected (N tools)`), failed to start (a warning, since a session warns and
continues), or was not started with the reason. Doctor follows the interactive rule without the
prompt. User and plugin servers are started. A server from the repository is skipped when the
workspace is not trusted, and a repository-defined one is also skipped until you have approved it
in the interactive UI, so doctor never runs repository code a session would not. Each probe lasts
at most 10 seconds, makes one attempt without the retries a session makes, and is closed before
doctor exits. Doctor sends no tool call, and a server's request for input is answered `cancel`.
A `${VAR}` reference in a repository's `.mcp.json` that cannot be expanded (unset, or a credential
variable) is a failed server with the variable named. Problems loading `mcp-local.toml` or
`.mcp.json` are listed among the warnings of the instructions, hooks and skills section;
[`fontaine mcp list`](mcp.md#the-fontaine-mcp-command) prints the same probes as one line per server.

**Instructions, hooks, skills.** The instruction files loaded and where each came from, in load
order; the hook count per event and scope, with project hooks marked by what a headless and an
interactive run would do (an event a repository may not define is marked never run); the installed plugins' warnings; and the skill and agent-type counts. A
skill or agent file that fails to load is a failure naming the file.

**Memory.** Compares the project's [auto memory](memory.md) store with its index. The store checked
is the one for the current workspace, and an existing store is checked even with
`[memory] auto = false`. See [Integrity checks](memory.md#integrity-checks) for what is
reported.

### Curing memory findings

`--fix` cures the mechanical findings doctor has just reported, and only in the Memory section: no
other section's findings are cured and no configuration file is written. An index line names a
store file either as a Markdown link or as a hand-written `name.md` token with no subdirectory
part, URL or `..` (a leading `./` is normalized away, so `./name.md` counts as `name.md`), and
`--fix` treats both as that file's entry. It cures:

| Finding | What `--fix` does |
|---|---|
| An index line refers to a `*.md` file that does not exist | Removes the whole line, dropping its description with it. |
| Two index lines refer to the same file | Keeps the first line and removes each later one. |
| A topic file no index line refers to | Appends one index line linking it, with the file's stem as the link text and the file as the destination. |

An orphan is linked only when the line written is one the `memory` tool could have written and the
append keeps the index loadable. It is skipped, with the reason on stderr, when its name is not a
topic slug, when it would name the index or a Windows device name, when the name carries a Markdown
link delimiter, when the index ends inside an unclosed code fence, when a line beyond the prompt cap
already names it, and when the append would cross the 200-line or 25,000-byte cap. An appended line
that does not fit after the removals the same run makes is not written either.

Everything else is report-only: no store directory yet, an unusable store or index, an index past
the cap, a line that refers to something a session never loads, a link that leaves the store, and
two references to one file within a single line — that line is kept whole, so the finding stays. A
hand-written token counts wherever it sits on an index line, so naming another topic file in a
description makes that file a duplicate across lines and `--fix` removes the later one, even when
that line is the file's real entry. A skipped cure still shows as its own finding.

The edits are shown on stderr with the exact index line each removal drops and the first line of
each file an append links, then `--fix` asks `Apply these edits? [y/N]`; only `y` or `yes` applies
them. There is no flag that skips the confirmation: without a terminal to confirm on (`fontaine -p`,
a piped stdin) `--fix` refuses, prints why on stderr and exits 1. After the rewrite the Memory
section is rebuilt from the post-fix check, with one `[ok] fixed:` row per edit, and every edit is
appended to the audit log. See [Curing](memory.md#curing).

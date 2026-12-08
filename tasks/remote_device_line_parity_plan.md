# Remote Device Line Parity Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/903

## Overview

A line typed on a paired device (the Android app or `fontaine attach`) should behave as if it were
typed in the host terminal. Today it works the other way round: a device prompt is plain text for the
model, even when it starts with `!` or `/`, and a device slash line runs only if it is on an
allow-list. This plan has the host classify a device line with the terminal's own rules: `!` is a
user shell line, `/` is a command or skill, and anything else is a message. It also turns the slash
gate into an exhaustive list of named exceptions, each with a reason. Commands about the client's own
terminal run on the client. Commands whose bare form opens a host picker, panel or form stay refused
until #904–#907 mirror those modals.

## Current State

- **Protocol** (`rust/fontaine-remote/src/protocol.rs:172`): a device sends `ClientMsg::Prompt
  { message_id, text }` or `ClientMsg::Slash { message_id, line }`. There is no shell message.
  `server.rs::precheck` (~L582) checks the size and id of both.
- **Host surface** (`rust/fontaine-tui/src/remote/surface.rs:414-475`): `Prompt` is always queued as
  `Queued::Message(text)`; the comment says a `!`/`/` prompt is plain text. `Slash` is parsed with
  `parse_command`, gated by `Command::device_allowed()`, and queued as `Queued::Skill` (only for a
  name in the host's skill list) or `Queued::Command`. A refusal goes through `refused_command`,
  which writes an audit record (`command_refused`) and sends a warning notice.
- **Gate** (`rust/fontaine-tui/src/commands.rs:116-218`): each `Builtin` row has `device: bool`, and
  `device_allowed()` reads it. 11 rows are `true`: btw, clear, compact, context, cost, goal, help,
  init, recap, rename and status. Skills are allowed.
- **Replay** (`rust/fontaine-tui/src/ui/turn.rs:101-117, 851-1034`): `RemoteLine::into_submission`
  already maps `Queued::Shell` to `Submission::Shell`. The replay loop runs it with `self.shell`
  (`ui/commands/workspace.rs:31`), the same `run_user_shell` path that a typed `!` line takes.
  `current_remote` is set while a remote line runs. Before running a message, skill or expanded
  turn, the loop refuses it while AFK is stopped; it never checks this for a shell line.
- **User shell** (`ui/commands/workspace.rs:31-81`): it pushes a harness note, "the user ran this
  command in their own shell", into `pending_notices` and adds an `Entry::Shell`.
  `AgentRuntime::record_user_shell` (`fontaine-sdk/src/core/user_shell.rs:72`) writes
  `Record::UserShell { command, exit_code }` and a `Tier::Human` audit record with no device
  identity.
- **Defense in depth**: `guardian_disable`/`guardian_enable` (`ui/commands/guardian.rs:13,78`) and
  `remote_command` (`ui/remote.rs:118`) refuse when `current_remote` is set.
- **attach client** (`rust/fontaine-tui/src/remote/client_ui.rs:396-450`): `/exit` and `/detach`
  detach; `/todos` and `/transcript` toggle locally; other slash lines go out as `Slash`. `!` lines
  get the local refusal "shell lines run at the host terminal".
- **Android** (`rust/fontaine-android/src/app.rs:869-910`): `/` lines go out as `Slash`, everything
  else (including `!`) as `Prompt`, and a slash line in a subagent view is refused locally.
  `commands.rs::DEVICE_COMMANDS` is the picker list. A `fontaine-tui` test
  (`remote/event.rs:1053`, `the_device_command_picker_is_exactly_the_hosts_device_list`) pins it to
  the rows with `device: true`.
- **Status** (`remote/event.rs:200-212`) already uses additive `#[serde(default)]` fields (`modes`,
  `skills`) to advertise host capabilities; the Android model (`model.rs:195-201`) mirrors them.
- **Docs**: `docs/remote.md` "What a device sees and can do" (L199-L260) and "What stays at the
  host" (L262+). The plan's `### TUI` Decisions record the current rule (#627, #664, #746, #803,
  #832, #843).

## Design

### 1. Protocol: one classified line, advertised by the host

- Add `ClientMsg::Line { message_id: String, text: String }` (additive; protocol `VERSION` stays 1,
  as in #746). The host classifies it.
- `precheck` treats `Line` like `Prompt`: same id check and `MAX_MESSAGE_BYTES` cap.
- Add `Status.lines: bool` (`#[serde(default)]`), set `true` by this host. A client sends `Line` only
  to a host whose status says `lines`. Otherwise it falls back to today's `Prompt`/`Slash` and
  refuses `!` locally with "this host is too old to run shell lines from a device". An old host would
  reject an unknown variant as `Malformed` and drop the connection, so the client must not send one.
- **Old messages keep their meaning.** `Prompt` stays plain text for the model whatever it starts
  with. `Slash` goes through the new
  gate in §3, the same one a `/` `Line` uses. `fontaine attach --message` keeps sending `Prompt`: it
  is a message by its flag's name.

### 2. Host classification (`remote/surface.rs`)

A new private `fn classify(&self, from, message_id, text) -> Handled` holds the shared path. `Line`
calls it; `Slash` calls its `/` branch directly.

```
text.trim()
 ├─ starts with '!'  → rest empty?  → Rejected(Malformed)
 │                    else          → queue Queued::Shell(trimmed text)           audit "shell_accepted"
 ├─ parse_command(.) → Some(cmd)    → cmd.device_refused()? → refused_command(reason)
 │                                   Other{name} & skill?  → Queued::Skill
 │                                   Other{name} & MCP prompt → Queued::Command
 │                                   Other{name} neither   → refused ("unknown command /name")
 │                                   else                  → Queued::Command
 └─ None             → Queued::Message                                            audit "message_accepted"
```

The classification is the same as `App::enter`'s (`app.rs:2420-2445`): a `!` prefix, then
`parse_command`. It reuses `parse_command`; no second parser.

The surface keeps the MCP prompt names (`runtime.slash_prompts()`) in their own set, beside the skill
names (`runtime.slash_skills()`), and both are filled at the `set_skills` call sites (`ui/remote.rs:605`,
`:803`). A name in the skill set queues as `Queued::Skill`; a name only in the prompt set queues as
`Queued::Command` (skill first, like the dispatcher), and the replay's `Other` arm dispatches it. So an
`mcp__server__prompt` command that the host terminal runs also runs from a device. Because
`sync_remote` (`ui/remote.rs:802`) runs on every draw, the prompt-name set is refreshed only when
`runtime.slash_prompts_revision()` moves, following the `prompts_revision` pattern in
`ui/mod.rs:275-291`. The surface stores its own last-seen prompt revision on `RemoteSurface`, so
`lib.rs` and the `Ui` literal in `ui/tests.rs` stay unchanged.

`refused_command` takes the rendered reason text (the caller renders a §3 `DeviceRefusal`) and builds its notice from it, so the device
learns *why*, for example: "/model without an argument opens a picker, which a device cannot show yet
(#905)". A `HostOnly` refusal renders as "{name} can only be run at the host terminal: {reason}".

### 3. The gate: an exhaustive deny-list with reasons (`commands.rs`)

Remove `Builtin::device` and `device_allowed()`. Add:

```rust
pub enum DeviceRefusal {
    /// Never from a device: a security invariant or a host-presence decision.
    HostOnly(&'static str),
    /// About the device's own terminal; a client runs it locally.
    ClientLocal,
    /// Opens a host picker, panel or form a device cannot show yet, or awaits the trust decision the
    /// issue makes; the issue tracks it.
    NotMirrored { what: &'static str, issue: u32 },
}

impl Command {
    /// `None` when a device may run it. Exhaustive with no wildcard arm, so a new command fails to
    /// compile until it is classified.
    pub fn device_refused(&self) -> Option<DeviceRefusal>;
}
```

The table:

| Command | Device | Reason |
|---|---|---|
| `GuardianDisable`, `GuardianEnable` | HostOnly | security invariant: a device never switches the guardian |
| `Remote(_)` (every `/remote*` row) | HostOnly | a device must not authorize or revoke devices |
| `Afk(_)` | HostOnly | its report and review are host-presence decisions (#664) |
| `Exit`, `Vim`, `Keybindings`, `Theme(_)`, `Copy(_)`, `Todos`, `Transcript` | ClientLocal | about the client's own terminal |
| `Model(_)` | NotMirrored picker #905 | both forms: the argument form can move a main-fallback guardian, so it waits for #905's explicit call |
| `GuardianModel(_)` | NotMirrored picker #905 | both forms: it reconfigures the guardian, so it waits for #905's explicit call |
| `Resume(_)`, `Branch(_)`, `Rewind(_)` | NotMirrored #905 | session switches; #905 decides how a binding follows |
| `Agents`, `Denied` | NotMirrored panel #906 | |
| `Mcp(arg)` with arg, `Memory(arg)` with arg | NotMirrored #906 | per-row actions; `/memory n` opens a host editor |
| `Config`, `Login(_)`, `AutoModeSetup`, `Bug(_)`, `ReloadPlugins`, `Skills(arg)` with arg, `Plugin(arg)` with arg | NotMirrored form/flow #907 | each needs #907's trust call |
| `AddDir(_)`, `Export(_)`, `Loop(_)` | NotMirrored a trust decision #907 makes | they open no form; #907 holds them back for the trust call |
| everything else: `Btw`, `Cost`, `Recap`, `Clear`, `Compact`, `Context`, `Goal`, `Init`, `Rename`, `Help`, `Status`, `Effort(_)`, `OutputStyle(_)`, `Permissions`, `Hooks`, `Plugins`, bare `Mcp`/`Skills`/`Plugin`/`Memory`, `Other { .. }` | runs | `Other` is then a skill or an unknown command (§2) |

The newly allowed commands either print a read-only transcript notice, which the device already sees
through the mirror (`/permissions`, `/hooks`, `/plugins`, bare `/mcp`, `/skills`, `/plugin`,
`/memory`, bare `/effort`, bare `/output-style`), or change this session the way a host-typed line
would (`/effort <level>`, `/output-style <name>`). Their handlers stay as they are.
They are dispatched through the existing replay, so the `current_remote`-tagged audit and the
remote-sender plumbing already apply.

On the host, a `ClientLocal` command that arrives from a device (an old client, or Android, which has
no local terminal) is refused with "/vim is about the device's own terminal; it does nothing on the
host".

The existing `current_remote` checks in `guardian_disable`, `guardian_enable` and `remote_command`
stay as the second line of defense.

### 4. Running a device `!` line (`ui/turn.rs`, `ui/commands/workspace.rs`, sdk `user_shell.rs`)

The replay loop's `Submission::Shell` arm already runs it. Add these on top:

- **AFK refusal.** A remote shell line is refused while AFK is on or stopped. Its audit drop record
  says why ("an attached device is not human presence while AFK is on" / the stopped reason), and the
  host transcript shows a notice. This follows #664: an attached device is not human presence for
  AFK. It is the conservative answer to the issue's open AFK bullet. A typed host `!` line is
  unchanged.
- **Attribution.** `Ui::shell` reads `current_remote`. For a remote line:
  - the transcript shows `[remote <name>] !<command>` (through `show_user_line`'s naming,
    `device_name`) before the shell card;
  - the harness note reads "the user ran this command from their paired device <name>";
  - `record_user_shell` takes `remote: Option<RemoteSender>`. `Record::UserShell` gains
    `#[serde(default, skip_serializing_if = "Option::is_none")] remote: Option<RemoteSender>`, as
    other records carry it, and the audit record's explanation names the node.
- Everything else stays as a typed `!` line does: no guardian, no floor, output into the next message,
  interruptible from the host or the device (`Interrupt`).

### 5. Clients

- **attach** (`client_ui.rs`):
  - `line()` sends `ClientMsg::Line` when the host's status has `lines`, after handling the
    client-local commands. The local set is `/exit`, `/detach`, `/todos` and `/transcript` (today),
    plus `/vim` (toggles `app.input.mode`, unpersisted), `/keybindings` (the same table from
    `app.keymap`, as a local notice: the table text moves into a free function over `&Keymap`, called
    by both `Ui::keybindings` (`ui/commands/keybindings.rs`, which reads `self.user_config`) and the
    client, which leaves out the "edit them in …" path line), `/copy [n]` (the n-th latest assistant reply in the mirrored
    transcript, through `clipboard::copy`), and `/theme` (a local notice: "the theme is set in this
    terminal's own config", since the mirror carries no theme switch).
  - `Queued::Shell` and `Action::Shell` become a `Line` with the `!` text instead of the local
    refusal. They are refused locally only for an old host.
- **Android** (`app.rs::send_prompt`): with `status.lines`, send `Line` for all main-view text.
  Without it, keep today's `Prompt`/`Slash` split for non-`!` text and refuse a `!` line locally with
  "this host is too old to run shell lines from a device". Refuse a `!` line locally in a subagent
  view, as `/` is today.
  `DEVICE_COMMANDS` gains the newly runnable built-ins with their hints.
- **Picker parity test**: rewrite
  `the_device_command_picker_is_exactly_the_hosts_device_list` against
  `commands::device_offered(builtin)`: true when the bare or the argument form of the builtin has
  `device_refused() == None` (`ClientLocal` rows are then excluded automatically).

## Implementation Steps

1. **Protocol** — `fontaine-remote/src/protocol.rs`: add `ClientMsg::Line`. `server.rs::precheck`:
   add the `Line` arm. Add a serde round-trip test and a `precheck_tests` unit test in `server.rs`
   (`a_line_is_checked_like_a_prompt`: empty id, over `MAX_MESSAGE_BYTES`). Add a placeholder `Line` arm
   in `RemoteSurface::client_message` (`remote/surface.rs`) that rejects with `Malformed`; step 3
   replaces it, so each step builds.
2. **Gate** — `fontaine-tui/src/commands.rs`: add `DeviceRefusal` and `Command::device_refused`
   (exhaustive), remove `Builtin::device` and `device_allowed`, and add `device_offered`. Update the
   existing tests at L1472-1495 and L1837-1882 into table tests over §3. In the same step, switch the
   surface's existing `Slash` gate (`remote/surface.rs:446`) to `device_refused` and rewrite the
   parity test (`remote/event.rs:1056`) against `device_offered`, extending
   `fontaine-android/src/commands.rs::DEVICE_COMMANDS` so it passes, so the workspace builds.
3. **Surface** — `remote/surface.rs`: add `classify` and the `Line` arm, route `Slash` through the
   same gate, keep the MCP prompt names in their own set beside the skill names, filled at the `set_skills`
   call sites (`ui/remote.rs`), and make `refused_command` take the rendered reason text (the caller
   renders the `DeviceRefusal`; the "unknown command" refusal has none). Add
   `"shell_accepted"` audit. Keep `Prompt` plain text and update its comment. Replace the test
   `a_prompt_that_looks_like_a_command_or_a_shell_line_is_plain_text` with one for `Prompt` and one
   for `Line`.
4. **Status** — `remote/event.rs`: `Status.lines` (`serde(default)`), set from the host. Update the
   Android mirror `fontaine-android/src/model.rs` to match.
5. **Ledger** — `fontaine-sdk/src/core/ledger.rs`: `UserShell.remote`, and update the
   `Record::UserShell` struct literals in its tests (L1365-1381). `user_shell.rs`:
   `record_user_shell(.., remote)` with the node in the audit explanation. Update the callers in
   `ui/commands/workspace.rs`.
6. **Replay** — `ui/turn.rs` `Submission::Shell` arm: refuse a remote line under AFK on or stopped,
   through `audit_remote_drop` plus a transcript notice. `ui/commands/workspace.rs::shell`: show the
   remote marker and use the device-specific harness note.
7. **attach client** — `remote/client_ui.rs`: the local commands, `Line` sending, the old-host
   fallback. `ui/commands/keybindings.rs`: move the table text into a free function over `&Keymap`.
8. **Android** — `app.rs::send_prompt`: send `Line` when `lines`; without it refuse `!` locally; `!` is
   main-only.
9. **Docs and Decisions** — `docs/remote.md`, `docs/android.md`, `docs/permissions.md`, `docs/afk.md`, `SECURITY.md`,
   `CHANGELOG.md`, and the master plan's `### TUI` Decisions (see below).

## Files to Modify

- `rust/fontaine-remote/src/protocol.rs`, `rust/fontaine-remote/src/server.rs`
- `rust/fontaine-tui/src/commands.rs`
- `rust/fontaine-tui/src/remote/surface.rs`, `rust/fontaine-tui/src/remote/event.rs`,
  `rust/fontaine-tui/src/remote/client_ui.rs`
- `rust/fontaine-tui/src/ui/turn.rs`, `rust/fontaine-tui/src/ui/remote.rs`,
  `rust/fontaine-tui/src/ui/commands/workspace.rs`,
  `rust/fontaine-tui/src/ui/commands/keybindings.rs`,
  `rust/fontaine-tui/src/ui/tests.rs`, `rust/fontaine-tui/tests/remote.rs`
- `rust/fontaine-sdk/src/core/ledger.rs`, `rust/fontaine-sdk/src/core/user_shell.rs`
- `rust/fontaine-android/src/app.rs`, `rust/fontaine-android/src/commands.rs`,
  `rust/fontaine-android/src/model.rs`
- `docs/remote.md`, `docs/android.md`, `docs/permissions.md`, `docs/afk.md`, `SECURITY.md`,
  `CHANGELOG.md`, `tasks/fontaine_harness_plan.md`

## Trade-offs

- **`Line` vs an added `ClientMsg::Shell`.** `Line` keeps classification on the host with the
  terminal's own parser; `Shell` would keep client-side classification, the divergence that caused
  the trigger bug.
- **Device `!` as a user shell line vs a gated `shell` tool call.** Terminal parity; pairing is
  host-confirmed and a device can already pick `auto` (#803), so a gate adds no real boundary.
- **Old `Prompt` stays plain text** rather than being reclassified: a `!` line from an old client
  would otherwise become remote execution its sender never opted into.

## Decisions

- AFK: `/model <ref>` stays refused for a device until #905, because it can move a main-fallback guardian, which is the reason `/guardian-model` is held back.

## Documentation

- `docs/remote.md`, "What a device sees and can do" (L198): replace the "A prompt is plain text … never a
  shell line or a command" bullet with the classification rule. Add a `!` bullet (user shell line,
  refused under AFK, attributed in the transcript and ledger). Rewrite the slash-line bullet as "runs
  unless it is one of the exceptions below". List the client-local commands. Drop "shell lines" from the host-side local-only features sentence
  (L201-203).
- `docs/android.md` (L141, L151-152): the `/` message no longer runs "only if the command is on the
  device list"; describe the `!` behaviour and the classification rule, and that `!` as well as `/` is
  main-only in a subagent view.
- `SECURITY.md` (L19-21): reword "to run a command outside the device allow-list" for the deny-list,
  and list device shell lines as a trust surface.
- `docs/remote.md`, "What stays at the host" (L266): regroup the table by `DeviceRefusal` kind, each row
  with its reason and, for not-mirrored rows, the tracking issue.
- `docs/remote.md`, "## Trust model" (L329): a paired device can run shell commands on the host as the
  user, and pairing is the trust boundary; add `shell_accepted` to the list of audited device events
  (L351-354).
- `docs/remote.md`, "### What the floor still does" (L290-294): a device `!` line, like a typed one, is
  the user's own action outside the floor and guardian; every tool call a device induces still crosses
  them.
- `docs/afk.md` (device-input paragraph, L51) and `docs/remote.md` "### AFK" (L282-288): a device `!`
  line is dropped, with an audit record, while AFK is on or stopped.
- `CHANGELOG.md`: device `!` lines and host-side classification, the slash deny-list, and a
  **Breaking:** note for `Record::UserShell.remote` and the new `record_user_shell` parameter.
- `docs/permissions.md`, "Your own shell commands" (L299-305): device `!` lines run as user shell
  lines, and the ledger's `remote` field on `UserShell`.
- Master plan `### TUI` Decisions, appended at the end of the subsection:
  - (#903) device lines are classified on the host like terminal lines through `ClientMsg::Line`,
    advertised by `Status.lines`; `Prompt` stays plain text for older clients; reverses the
    "never a shell line or a command" part of #627/#664.
  - (#903) a device `!` line runs as a user shell line (no guardian, no floor), attributed with
    `remote` on `Record::UserShell`; reason: terminal parity, pairing is host-confirmed, and a device
    can already choose `auto` and approve any call (#803).
  - (#903) a device `!` line is refused while AFK is on or stopped; reason: an attached device is not
    human presence (#664).
  - (#903) the device slash gate is an exhaustive `device_refused()` deny-list (`HostOnly`,
    `ClientLocal`, `NotMirrored`) that replaces the `device` allow-list; read-only notice commands
    and the argument forms of `/effort` and `/output-style` now run from a device;
    `/model` and `/guardian-model` stay refused until #905.

## Testing Strategy

All of the following are unit or crate-integration tests with no network beyond the in-process iroh
loopback the crate already uses.

- `server.rs` (`precheck_tests`): `a_line_is_checked_like_a_prompt` (empty id and over
  `MAX_MESSAGE_BYTES` are rejected), next to the serde round-trip.
- `commands.rs`: a table test asserting `device_refused` for every row of §3, both bare and argument
  forms. Plus a test that `GuardianDisable`, `GuardianEnable`, every `/remote*` row and `Afk` are
  `HostOnly`, pinning the security invariant.
- `surface.rs`: `Line` classification: `!ls` → `Queued::Shell("!ls")`; a bare `!` → `Malformed`;
  `/cost` → `Command`; a known skill → `Skill`; an unknown name → refused with an audit record;
  `/guardian-disable` → refused with an audit record; a listed MCP prompt (`/mcp__server__prompt`) →
  `Command`; `hello` → `Message`. `Prompt("!rm x")` and
  `Prompt("/guardian-disable")` are still `Message`. `Slash("/model")` and `Slash("/model x")` are refused with the #905
  reason.
- `ui/tests.rs` (replay): a remote `Queued::Shell` runs through `run_user_shell` and produces the
  device-attributed harness note and a `UserShell` ledger record with `remote` set. With AFK on, it is
  dropped with a `message_dropped` audit record and not run. A typed `!` line under AFK still runs.
- `ledger.rs`: `UserShell` without `remote` still decodes (an older ledger), and with `remote` it
  round-trips.
- `client_ui.rs`: `!ls` with `lines` → `Outcome::Send(Line)`; without `lines` → a local refusal;
  `/vim`, `/keybindings` and `/copy` are handled locally and nothing is sent; `/vim` flips
  `app.input.mode` and returns `Outcome::Nothing`; `/cost` → `Line`.
- Android `app.rs`: `send_prompt` sends `Line` when `lines`; `Slash`/`Prompt` otherwise; `!` without `lines`
  is refused locally with the too-old-host notice; `!` in a subagent view is refused locally.
- `event.rs`: the rewritten picker parity test; `Status` without `lines` decodes as `false`.
- **Regression for the trigger bug** (`fontaine-tui/tests/remote.rs`, the existing end-to-end
  harness): a device sends `Line { text: "!echo hi" }` to a real host session over the loopback. The
  host transcript gets a shell card with `hi`, and no model turn starts. The bug happened in the wild
  (the `!git reset-branches` round through the model), and only this tier exercises the
  protocol-to-replay wiring that caused it.

## Manual Verification

1. On a host, run `fontaine` then `/remote-control-session`, pair the Android app, and send
   `!git status` from the phone. Expected: the host shows `[remote <phone>] !git status` and the
   shell card at once, with no model turn. This is not automated because it needs a real phone and
   the Android build.

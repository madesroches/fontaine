# Remote control

Remote control lets a second machine drive a live terminal session. `fontaine attach <ticket>` opens
a full terminal UI on that machine that mirrors the session and lets you prompt it, answer its
approvals and questions, interrupt it and run a few commands, while the session itself keeps running
where it started.

Nothing enables it but you. You turn it on with `fontaine --remote` or, in a running session,
`/remote on` or `/remote-control`. It is off by default, no setting turns it on, a project file cannot turn it on, a
headless run cannot turn it on, `--resume` never turns it back on, and the model has no tool for it.

## Enabling it and pairing a device

```text
fontaine --remote                       start with remote control on and a ticket shown
/remote on [--ttl <duration>]           turn it on and show a ticket
/remote-control [--ttl <duration>]      turn it on, or mint a new ticket, and show it as a QR code
                                        (`/remote control` does the same)
/remote ticket [--ttl <duration>]       mint a new ticket (revokes the previous one)
/remote status                          whether it is on, how many devices are attached, whether a ticket is live
/remote devices                         list the paired devices
/remote revoke <label|node-prefix>      remove a paired device and close its connection
/remote off                             turn it off
```

The ticket is shown once, in a dialog over the input. `c` copies it and Enter dismisses it for good; the dialog also closes
when a device presents the ticket and the pairing confirmation opens. Closing the dialog redraws
the transcript, so rows that scrolled away while it was open are not left as a gap.
A ticket lives 10 minutes unless you give `--ttl` (for example `--ttl 2h`), and at most 24 hours. The
status bar says `remote: ticket live`, `remote: no live ticket` or `remote: N device(s)`.

On the other machine:

```sh
fontaine attach fontaine-attach1…
```

The first connection of a device pairs it. The ticket's one-time secret only lets the device ask: the
session then opens a **confirmation dialog in the host terminal** showing the device's node id and the
label it gave itself, and only a local `y` stores the device. A device cannot confirm its own pairing,
and the dialog cannot be answered from any attached device. An explicit `n` refuses the device
(`pairing_declined`); no answer within 60 seconds is `pairing_timeout`; a device that disconnects
while the dialog is open closes it with no reply. In every case the secret is consumed.

`fontaine attach --name <NAME>` sets the label the host's confirmation dialog shows; without it the
device uses `COMPUTERNAME` or `HOSTNAME`, else `device`. `--host-name <LABEL>` sets the label the
device stores the host under when pairing, so a later `fontaine attach <LABEL>` finds it; without it
select the host by a node-id prefix.

A paired device is stored by node id in `paired_devices.json` in your user-scope data directory.
After that it reattaches with no ticket:

```sh
fontaine attach work-laptop        # the label or a node-id prefix of at least 4 characters of a paired host
```

The device keeps its own key (`attach_device.key`) and the hosts it paired with
(`attach_hosts.json`) in its data directory. Both files, and the host's key (`remote_host.key`) and
`paired_devices.json`, are owner-only; project scope can never read or write them.

The ticket on the command line stays in your shell history and is visible in the process list. To
keep it out of both, pass it in the environment for an interactive attach, or on stdin for a
one-shot `--message` (an interactive attach needs stdin for keys, so `--ticket-stdin` without
`--message` is refused):

```sh
FONTAINE_TICKET="$TICKET" fontaine attach
printf '%s' "$TICKET" | fontaine attach --ticket-stdin --message "hello"
```

## Pair a phone with a QR code

`/remote-control [--ttl <duration>]` turns remote control on, or, when it is already on, mints a new
ticket and revokes the previous one, and shows the ticket as a QR code in the ticket dialog. A phone
app scans it instead of you typing the ticket. `/remote on`, `/remote ticket` and `fontaine --remote`
show the code too; `/remote-control` is the one that always ends at it.

The code carries a link, `fontaine://pair/<body>`, where `<body>` is the ticket's base32 text without
the `fontaine-attach1` prefix, uppercased so the code stays small. The system camera can open the
link in the [Android app](android.md), which also scans the code itself. `fontaine attach` accepts the
link, the prefixed ticket (the text the dialog shows) and the bare body, in any case, so a link pasted
from a phone works. Nothing else changes: the device still pairs through the
confirmation in the host terminal, the ticket still lives 10 minutes unless you give `--ttl` and is
good for one pairing, and the ticket and code are never recorded.

The ticket is small because it holds little. On the default relay the host publishes its node id to
iroh's address lookup, so the ticket carries the id and the one-time secret and the device finds the
host by lookup; the code is about 41 columns wide and 21 rows tall. A custom relay is not published, so its ticket
also carries the relay URL, and a host with the relay disabled keeps its direct addresses, which make
the code larger (for example 57 columns by 29 rows for a relay and three addresses). Resizing redraws the dialog. The code is always drawn
whole: if the dialog is too short for it, a line above the code says by at least how many rows to
enlarge the window (a minimum, since an expanded todo or agent list can absorb added height). Only a
terminal too narrow for the code gets the text ticket, with a line saying at least how many more
columns it needs. `c` copies the text ticket either way. The screen-reader renderer and a terminal
with `NO_COLOR` set always print the text ticket only: the code is drawn in fixed black on white and
would not scan without those colors.

A link only asks to pair: any app or page can open it, and the ticket in it is a bearer secret. The
confirmation in the host terminal is what authorizes a device, and the Android app asks "Pair with
`<host id>`?" before it connects.

## The Android app

The [Android app](android.md) is a device like `fontaine attach`: it sends the same prompts, slash
lines, approval and question answers, interrupts and mode changes, subject to the same device command list, and is
attributed by its node id. It scans the code, pairs through the host confirmation and reattaches to a
paired host without a new ticket. The status the host mirrors also carries the names and argument
hints of its user-invocable skills, so the app can offer them after `/`; an older host sends none and
the app offers the built-in device commands only.

## Revoking a device

`/remote revoke <label|node-prefix>` removes the entry and closes that device's live connection with
`revoked`. `fontaine remote devices` and `fontaine remote revoke <device>` do the same offline against
the file; a running host re-reads the file on every device message and every keepalive and closes a
now-revoked connection. A revoked node id needs a new pairing: its `Resume` gets `not_paired`.

## What a device sees and can do

The device runs a terminal UI with no agent, no provider credentials and no project config. It paints
the host's transcript, status bar, todo list and the one dialog that wants an answer, with the same
renderers the host uses. Local-only features (editor handoff, clipboard images, `/config`, shell
lines) say they are host-side.

The mirrored status also carries the host's computer name, the session's primary root, its name and
a line from its first prompt since the last `/clear`, for the device to name the session by; a device
that pairs with several hosts uses them to tell the hosts apart.

Host notices (a device attaching or detaching, who answered an approval) name the device by its
paired label; the audit log and the ledger keep the node id.

A device sends a prompt, a slash line, a message to a subagent, a stop for one, or a permission mode:

- A **prompt** is plain text for the model. A line that starts with `!` or `/` is still plain text,
  never a shell line or a command. It queues like a line you typed during a turn, but it never enters
  your draft, your queued input or your prompt history; the transcript marks it `[remote <name>]`, where the name is the device's paired label (the short
  node id when the device is not paired, `label · id` when two paired devices share a label), and
  the ledger records `remote: { node, message_id }`.
- A **slash line** runs only if the command is on the device list: `/btw`, `/cost`, `/recap`,
  `/compact`, `/context`, `/goal`, `/init`, `/rename`, `/help`, `/status` and skills. Every
  other command is refused with a notice to the device, an audit record, and never reaches the
  dispatcher. That includes `/loop`, `/guardian-disable` and `/guardian-enable`, every `/remote` subcommand, `/remote-control`,
  `/afk`, `/theme`, `/export`, `/config`, `/clear`, `/resume`, `/branch`, `/rewind`, `/model`,
  `/effort`, `/login`, `/exit`, `/add-dir`, `/plugin`, `/mcp` and every panel, toggle or picker of the
  host.
- **Interrupt** (Esc on the device) interrupts the main turn when one is running, and does nothing
  otherwise. It is main-only.
- An **agent message** goes to one subagent, named by the id the host lists for it, the way typing in
  that agent's view at the host does: a running agent reads it with its next tool result and a
  finished one that can be resumed starts another run. It is audited with the device's node id and
  never enters your input history or the transcript you are looking at. An unknown agent, or one that
  cannot be resumed, is refused with a notice to that device. A **stop** ends a running or idle
  subagent, like `x` on its row, and is audited too. Neither is judged by the guardian: they are
  inputs a person gives, and every call the agent then makes still crosses the floor and guardian.
- A **mode change** picks any mode on the Shift+Tab cycle (manual, accept edits, auto, AFK; the host
  lists them, so an older host shows the mode and offers no control). The host applies it through the
  same path as Shift+Tab, so the same refusals hold: AFK is refused while the guardian is disabled,
  while a temperature stop waits for a review, or when the ledger cannot be written, and the device
  is told why. Unlike Shift+Tab a refused pick does not skip ahead to the next mode, and `dontAsk`
  and unknown names are refused. Asking for the mode already set does nothing. A change is announced
  in the host transcript with the device's name, audited as a `mode_change` or `mode_change_refused`
  record, and carries the device's node id on the ledger's AFK records. The floor and guardian
  still gate every call in the new mode.
- **Approvals and questions** can be answered from the device. An approval takes one of the choices the
  dialog offered: allow once, allow for the session, or deny with an optional reason of at most 1 KiB.
  A device cannot choose "always allow", which writes a permanent rule to your user settings: it is
  not shown and an answer naming it is refused. A question reply names the sub-question and the options
  it saw; a reply for a question the panel has moved past is refused. A device gives one option per
  question: a multi-select answer with several options is refused with a notice, and is answered at the host. The first answer wins, whether
  it comes from the host or any device; the others see the dialog close. A device answer is refused,
  with a notice to that device, while you are typing a denial reason or have a question panel
  half-answered, so it never discards your input.
- Elicitations, the guardian-unavailable dialog, the usage pause, MCP server and skill trust prompts,
  `/afk review`, the pairing confirmation and `/guardian-disable` are the host's alone. A device sees
  "the host is waiting on …" and an answer naming one is refused, audited, and leaves the dialog
  pending.

The host publishes every agent of the session, not only the ones its own list shows, and each
agent's whole transcript, so a device can switch between them without asking. A device keeps its own
view: it never moves the agent you are looking at. Agent controls appear only when the host lists
agents, so an older host that does not is unaffected. A subagent's approval or question shows which
agent asked and is answered like any other.

### What stays at the host

| Feature | Why |
|---|---|
| `/resume`, `/branch`, `/rewind`, `/clear` | They replace or rewrite the session the device is attached to |
| `/model`, `/effort`, `/config`, `/permissions`, `/mcp`, `/hooks`, `/plugin`, `/login`, `/theme`, `/output-style`, `/guardian-model`, `/add-dir`, `/export`, `/copy`, `/memory`, `/bug`, `/exit`, `/loop` | They change permissions, credentials, host files or host UI |
| `/afk` | Its report and review are read and confirmed at the host; the mode itself is a device's to set |
| `/guardian-disable`, `/guardian-enable`, every `/remote` subcommand | Security invariants |
| `/agents` panel jobs and the board | Agents are covered by the agent list; killing a background job stays at the host |
| Multi-select questions, elicitations, trust prompts, the usage pause, pairing | Answered at the host |
| Image paste, `@` file mentions, editor handoff | No host file or image path from a device |

The device that answered an approval or question is recorded: its node id is in the ledger
(`Approval`, `Denial` and the dialog's user message carry `remote`, with the dialog id as
`message_id`) and in the audit explanation. A dropped connection never approves anything.

### AFK

An attached device is not human presence. While [AFK mode](afk.md) is on, every approval and question
is still answered unattended on the host (denied or unavailable) and no device is asked. Devices get a
notice when AFK turns on or off, and on attach while it is on. A device may turn AFK on or off with
its mode control, as Shift+Tab does, which still makes it no one's presence: a device that can approve
each call gains nothing by choosing a mode whose calls the floor and guardian still gate.

### What the floor still does

Every tool call a device induces crosses the same deterministic floor, guardian, workspace scope and
result pipeline as a call you typed. The guardian and the floor stay host-side, and no device can turn
either off.

## Reconnecting and leaving

If the connection drops, the device shows `reconnecting…` and retries with backoff. It resumes from
the last event it applied: the host keeps a ring of recent events (4096 events or 16 MiB, whichever
comes first) under a stream epoch, replays the gap, and falls back to a full snapshot when the gap fell
out of the ring or the epoch changed (after `/clear`, `/resume`, `/branch` or a re-enable). Each
device has a bounded outbound queue; a device that falls too far behind is disconnected with a notice
and reconnects. Both sides ping every 15 seconds and call the connection lost after 45 seconds of
silence.

Leave with Ctrl+D at an empty idle prompt or `/detach`; the session continues. A second connection
from the same device supersedes the first (`superseded`); several different paired devices can be
attached at once.

`/clear`, `/resume`, `/branch` and quitting say goodbye to every device and take the endpoint down.
Paired devices survive in `paired_devices.json` and reattach after the next `/remote on`,
`/remote-control` or `fontaine --remote`. One session at a time is the remote host: a second session's `/remote on` is
refused while another holds `remote_host.lock`.

## One message, no screen: `attach --message`

```sh
fontaine attach <ticket|host> --message "run the tests again and tell me what failed"
echo "check the build" | fontaine attach work-laptop --message -
```

This attaches, sends one prompt, waits until the host has queued it, prints `accepted msg-…` and
exits. `--message` waits long enough for a pairing confirmation before it waits for the
acknowledgement. `accepted` means **queued**: not read by the model, not run and not finished. The
queue holds at most 16 remote messages of at most 8 KiB each.

`fontaine send` and `/remote-inbox` are removed; this replaces them, and a `fontaine-send1…` ticket
fails to parse with an error saying so.

## Trust model

A ticket is a bearer secret that only lets a device **ask to pair**; you decide, at the host
terminal, whether to pair it. Authentication of a paired device is the node id of its iroh
connection, never something the device writes. Pairing is the real authorization, and it is
revocable. The secret is one-time, expires, is compared in constant time, and is checked before
expiry or reuse, so a wrong secret learns nothing. After five bad attempts from one node id within 30
seconds, that node gets `locked` for 30 seconds.

Keep a ticket short-lived and treat it like a password. It is never written to the transcript, the
ledger, the audit log, the prompt history, an export or telemetry. The audit log records, as tool
`remote`, each enable, disable, ticket mint, pairing confirmation or refusal, attach, detach, refused
connection, message, refused command, interrupt, device answer, mode change, refused mode change and revoke, with the node id and ids
but never the secret. In the line-oriented screen-reader renderer the ticket dialog is printed once
like any dialog, outside the transcript; the terminal's scrollback keeps that one print.

## Direct and relayed connections, and rediscovery

Devices connect over [iroh](https://www.iroh.computer/): QUIC with end-to-end encryption to the host's
endpoint, directly when the two machines can reach each other and through a relay when they cannot.
The host's endpoint key is persistent, so a paired device finds it again by node id.

By default (`[remote] relay = "default"`) the host uses the iroh project's public relays **and
publishes its node id and home relay URL to iroh's address-lookup service** under that persistent
key, so a paired device can find it even when its addresses changed. The attaching device only
resolves; it never publishes its own node id or relay. That publication is metadata exposure beyond
relay use: anyone who knows your host's node id can look up where to reach it, though not read
anything. A relay sees connection metadata such as the two node ids and when they connect, never
content.

```toml
[remote]
relay = "disabled"
```

With `disabled`, nothing is published, the host listens for direct connections only, and a device
dials the addresses it stored at its last attach and queries no lookup service. Direct-only users
reattach through those stored addresses; a self-hosted lookup service is not supported. `relay` is
user-scope only, and a project file that sets it is refused. The first pairing of a host on the
default relay finds it by lookup from the ticket's node id; with a custom or disabled relay the
ticket carries the addresses. `fontaine attach` reads only the user-scope `[remote] relay`.
A device with `relay = "disabled"` cannot use a default-relay host's ticket, which has no addresses:
`fontaine attach` refuses it and says to enable the default relay for that first pairing.

## Errors and exit codes

`fontaine attach --message` prints one line and exits nonzero on failure:

| Exit | Reasons |
|---|---|
| 0 | `accepted` |
| 2 | `bad_ticket`, `expired`, `reused`, `locked`, `not_paired`, `pairing_declined`, `pairing_timeout`, `revoked`, a malformed or retired ticket, or a usage error |
| 3 | `inbox_full`, `too_large` |
| 4 | the session could not be reached, the request timed out, `closed`, or `superseded` |
| 5 | `unsupported_version`, `malformed` (a protocol mismatch) |

An interactive `fontaine attach` that ends because the host turned remote control off or exited prints
a line and exits 0.

## Limits

- Real network behavior (NAT traversal, relay fallback, address-lookup rediscovery) is verified by
  hand on two machines, not in the automated tests, which use loopback and a local relay.
- Typed answers to a question's "Other" row, attachments and clipboard images are host-side.
- A session whose transcript is too large to send as one snapshot (over 32 MiB) cannot be attached
  to: the device is refused with `too_large` (exit code 3). Starting a new session or `/clear`
  makes it attachable again.
- The device paints from the host's events, so a surface the host adds without a mirror event does
  not appear on a device until the mirror covers it.

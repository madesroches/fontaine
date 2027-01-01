# Remote control

Start a long task at your desk and steer it from your phone or a laptop elsewhere. The connection runs
peer to peer over iroh, through NAT and most firewalls, with no port forwarding, VPN or account, and
falls back to a relay that cannot read the session.

Remote control lets a second machine drive a live terminal session. `fontaine attach <ticket>` opens
a full terminal UI on that machine that mirrors the session and lets you prompt it, answer its
approvals and questions, interrupt it and run a few commands, while the session itself keeps running
where it started.

Nothing but you enables it; the one standing switch is a project binding you create at the host
terminal. You turn it on with `fontaine --remote` or, in a running session, `/remote-control-session`
or `/remote-control-project`. It is off by default, no setting turns it on, a project file cannot
turn it on, a headless run cannot turn it on, and the model has no tool for it. A project binding
turns it on by itself in every interactive session in that project (see
[Bind a project](#bind-a-project)); without one, `--resume` does not turn it back on.

## Enabling it and pairing a device

```text
fontaine --remote                         start with remote control on and a ticket shown
/remote-control-session [--ttl <dur>]     turn it on, or mint a new ticket, and show it as a QR code; a
                                          phone that pairs becomes this session's controller
/remote-control-project [--ttl <dur>]     the same, and the phone becomes the controller of every session
                                          in this project
/remote-control-project off                remove this project's binding
/remote ticket [--ttl <dur>]              mint a new ticket (revokes the previous one)
/remote status                            whether it is on, the bindings and their state, attached
                                          terminals, whether a ticket is live
/remote devices                           list this session's bindings and terminals, and your project
                                          bindings
/remote revoke <label|id-prefix|node-prefix>  remove a binding or a controller and close its connection
/remote off                               turn it off for this session
```

`/remote-control`, `/remote control` and `/remote on` are gone, with no alias.

The ticket is shown once, in a dialog over the input. `c` copies it and Enter dismisses it for good; the dialog also closes
when a device presents the ticket and the pairing confirmation opens. Closing the dialog redraws
the transcript, so rows that scrolled away while it was open are not left as a gap.
A ticket lives 10 minutes unless you give `--ttl` (for example `--ttl 2h`), and at most 24 hours.

The status bar says:

| Situation | Text |
|---|---|
| Off | (no segment) |
| Starting | `⇄` |
| On, no binding and no live ticket, or a binding waiting for its controller | `⇄` |
| A binding connected | `⇄ <label>` |
| A live ticket | `ticket` as a word: `⇄ ticket`, or `⇄ Pixel 6a · ticket` beside bindings |
| A binding the app no longer knows, or one you removed | `⇄ <label> unbound` |
| A binding replaced by a newer pairing | `⇄ <label> restart` |
| Several bindings | each word joined with ` · `, for example `⇄ Pixel 6a · Pixel 8` |
| Terminal devices attached | `N device(s)` comes after the words, for example `⇄ Pixel 6a · 2 devices` or `⇄ 1 device`; controllers are not counted |
| A broken binding (`unbound` or `restart`) | the segment is drawn in the warning colour |

The `project` scope word and the `waiting for` verb are gone: a binding waiting for its controller
contributes no word, so its label appears only when it can answer, and session and project
bindings read the same.

Remote control is never on silently: a session that turns it on by a binding says so in the
transcript and the status bar.

On another terminal:

```sh
fontaine attach fontaine-attach1…
```

`fontaine attach` takes a ticket, and only a ticket: there is no stored host to reattach to. The first
connection of a device pairs it. The ticket's one-time secret only lets the device ask: the
session then opens a **confirmation dialog in the host terminal** showing the device's node id and the
label it gave itself, and only a local `y` accepts the device. A device cannot confirm its own pairing,
and the dialog cannot be answered from any attached device. An explicit `n` refuses the device
(`pairing_declined`); no answer within 60 seconds is `pairing_timeout`; a device that disconnects
while the dialog is open closes it with no reply. In every case the secret is consumed.

`fontaine attach --name <NAME>` sets the label the host's confirmation dialog shows; without it the
device uses `COMPUTERNAME` or `HOSTNAME`, else `device`.

The host's key lives in memory for as long as remote control's endpoint does, so a terminal device
is remembered by that endpoint only: it reconnects after a dropped connection within the
endpoint's lifetime with no new ticket, and needs a new one after `/remote off`. The
device keeps its own key (`attach_device.key`) in its data directory, owner-only; project scope can
never read or write it. The files remote control keeps in the user-scope data directory are the
host's `remote_bindings.json` (project bindings, signing keys included) and, on the app, `controller_bindings.json` (public keys only), both
owner-only. A stale `attach_hosts.json`, `paired_devices.json`, `remote_host.key` or
`remote_host.lock` from an earlier build is left on disk and ignored.

The ticket on the command line stays in your shell history and is visible in the process list. To
keep it out of both, pass it in the environment for an interactive attach, or on stdin for a
one-shot `--message` (an interactive attach needs stdin for keys, so `--ticket-stdin` without
`--message` is refused):

```sh
FONTAINE_TICKET="$TICKET" fontaine attach
printf '%s' "$TICKET" | fontaine attach --ticket-stdin --message "hello"
```

## Pair a phone with a QR code

`/remote-control-session [--ttl <duration>]` and `/remote-control-project [--ttl <duration>]` turn
remote control on, or, when it is already on, mint a new ticket and revoke the previous one, and
show the ticket as a QR code in the ticket dialog. A phone app scans it instead of you typing the
ticket. `/remote ticket` and `fontaine --remote` show the code too, and a phone that pairs on either
of them becomes the controller of this session only.

The code carries a link, `fontaine://pair/<body>`, where `<body>` is the ticket's base32 text without
the `fontaine-attach1` prefix, uppercased so the code stays small. The system camera can open the
link in the [Android app](android.md), which also scans the code itself. `fontaine attach` accepts the
link, the prefixed ticket (the text the dialog shows) and the bare body, in any case, so a link pasted
from a phone works. Nothing else changes: the device still pairs through the
confirmation in the host terminal, the ticket still lives 10 minutes unless you give `--ttl` and is
good for one pairing, and the ticket and code are never recorded.

The ticket is small because it holds little. On the default relay the host publishes its node id to
iroh's address lookup while remote control is on, so the ticket carries the id and the one-time secret and the device finds the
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

## Bind a project

The Android app is a **controller**: a stable node id that sessions dial, rather than a client that
dials a host. Pairing a phone as a controller makes a **binding**, and a session that holds a binding
dials the phone for as long as the app is open.

1. `/remote-control-session` or `/remote-control-project` shows the QR code.
2. The app scans it and pairs through the confirmation in the host terminal. The dialog says
   which scope you are confirming: "as the controller for this session" or "as the controller for
   every session in `<project>`".
3. The host hands the app a public key made for that binding, then ends the pairing connection.
4. The session dials the app's node id and proves itself by signing a challenge the app sends
   with the binding's private key. The app knows only the public key.

`/remote-control-session` keeps the binding in memory, for this session: it ends when the session
ends, on `/remote off` here, or when you Forget it in the app. `/remote-control-project`
saves it, under the project's canonical path, in `remote_bindings.json` in your user-scope data
directory. From then on **every interactive session in that project turns remote control on by
itself**, `--resume` and `--continue` included, and keeps dialing the app while it is open. The key
is the exact canonical path, so a subdirectory, a worktree or the same repository at a new path
starts unbound. A project has one binding: pairing again replaces it, and its old key is gone.
Session bindings and project bindings need no setting beyond the ones below, and any number of
sessions can be remote-controlled at once: each runs its own endpoint.

A headless run and ACP never read the file. A project file cannot create, change or point to a
binding: the file lives only in your data directory, and no config key reads it.

`/remote-control-project off` removes the project's binding, closes its connection and leaves remote
control on only if something else still uses it (a session binding, an attached terminal or a live
ticket). After `/remote off` nothing turns the binding back on within that session; restart the
session to bring it back. `/clear` keeps remote control running: the endpoint, its bindings and
every attached device carry on, and each device's view empties to the new conversation.

Controllers need address lookup, because the app's endpoint gets a new port on every resume and the
session finds it by node id alone. That means `[remote] relay = "default"`. With `disabled`, a
controller pairing is refused at the host (the app shows "this host has the relay disabled;
controller pairing needs it"), and a project binding found at startup is not dialed: a warning says
why and remote control stays off. `fontaine attach` with a ticket still works either way.

A session that finds its project's binding was replaced by a newer pairing (another session in the
project paired again) goes inert with a notice and the status text `⇄ <label> restart`; restart it
to use the new binding. A binding the app no longer knows (you pressed Forget) makes the dialer
stop with a notice, and the file is not deleted automatically: remove it with
`/remote-control-project off` or `fontaine remote revoke`.

## The Android app

The [Android app](android.md) is a controller: sessions it is bound to dial it while it is open, and
it sends the same prompts, slash
lines, approval and question answers, interrupts and mode changes as `fontaine attach`, and also
messages with images (see [Images from a device](#images-from-a-device)), subject to the same device command list, and is
attributed by its node id. It scans the code, pairs through the host confirmation and from then on
the session reaches the app through its binding, with no new ticket. The app lists each bound
project with its sessions and their state on its home screen. The status the host mirrors also carries the names and argument
hints of its user-invocable skills, so the app can offer them after `/`; an older host sends none and
the app offers the built-in device commands only.

## Revoking a binding

`/remote revoke <label|id-prefix|node-prefix>` closes the connection at once. An id prefix (at least
4 characters) removes that one binding. A label or a node-id prefix names a **controller**: every
project binding for that controller node, in every project, is removed from the file, this session's
binding for it is dropped, and a matching attached terminal leaves the paired set. A label two
different controllers share is an ambiguity error.

`fontaine remote devices` lists the project bindings, and `fontaine remote revoke
<project-path|id-prefix|label|node-prefix>` removes them offline. A running session re-reads the
file on every frame and every keepalive while its project binding is connected or waiting, and
closes a binding that is gone, so revoking a controller closes its connections to every running
session with no cross-process signal. A session binding in another running session is in memory
only and is not reached: it ends with that session, on `/remote off` there, or when you
Forget it in the app. A file that cannot be read counts as revoked.

After re-pairing a project, restart its other running sessions to use the new binding.

## What a device sees and can do

The device runs a terminal UI with no agent, no provider credentials and no project config. It paints
the host's transcript, status bar, todo list, the [welcome screen](tui.md#the-welcome-screen) of a
fresh conversation and the one dialog that wants an answer, with the same renderers the host uses.
Local-only features (editor handoff, clipboard images, `/config`) say they are host-side.

The mirrored status also carries the host's computer name, the session's primary root, its name and
a line from its first prompt since the last `/clear`, for the device to name the session by; a device
that pairs with several hosts uses them to tell the hosts apart.

The mirror carries no update state, so a device's welcome has no update row and
[`/update`](#what-stays-at-the-host) is refused there: the host's own binary is its host's to
replace.

The session snapshot carries the project's GitHub repository (`owner/repo`) when its `origin` remote
is on github.com, so a device can resolve a bare `#123` in prose.

Host notices (who answered an approval) name the device by its label, a controller by its binding's
label; the audit log and the ledger keep the node id. A device attaching or detaching is recorded in
the audit log only, so a flaky connection does not fill the transcript; the status bar shows the
attached count.

A device sends a line, a prompt, a slash line, a message to a subagent, a stop for one, or a permission mode:

- A **line** is classified by the host the way the host terminal classifies what you type: a `!` is
  a shell line, a `/` is a command or a skill, and anything else is a message. A host that
  predates lines gets the older prompt and slash messages instead, below, and `fontaine attach`
  and the Android app refuse a `!` line for it with "this host is too old to run shell lines from a
  device". A message queues like a line you typed during a turn, but it never enters your draft, your
  queued input or your prompt history; the transcript marks it `[remote <name>]`, where the name is the device's paired label (the short
  node id when the device is not paired, `label · id` when two paired devices share a label), and
  the ledger records `remote: { node, message_id }`.
- A **`!` line** runs on the host as your own shell command, the way a `!` line you typed does: in the
  session's primary root, outside the guardian and the floor, its output going into your next
  message. The transcript marks it `[remote <name>] !command` before the shell card, the harness
  note says the command came from a paired device, and the ledger's `UserShell` record carries the
  device in `remote`. It is audited as `shell_accepted`. Esc on the host or the device interrupts
  it. It runs while [AFK mode](afk.md) is on; after a temperature stop it is dropped with a
  `message_dropped` audit record and a transcript notice. A bare `!` is malformed.
- A **slash line** runs unless it is one of the exceptions in [What stays at the host](#what-stays-at-the-host).
  A refused command gets a notice to the device saying why, and an audit record, and never reaches
  the dispatcher. A name that is no built-in runs when it is a skill or an MCP prompt, and is refused as
  an unknown command otherwise. `/vim`, `/keybindings`, `/copy`, `/theme`, `/todos`, `/transcript`,
  `/exit` and `/detach` are about the device's own terminal: `fontaine attach` runs them
  on the device and sends nothing, and the Android app has no such terminal, so a host that gets one
  refuses it.
- A **prompt** (an older client, and `fontaine attach --message`) is plain text for the model. A
  line that starts with `!` or `/` is still plain text, never a shell line or a command.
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

Every command not listed here runs from a device. The list is the one the host enforces: a new
command is refused until it is classified.

**Host only**, never from a device:

| Command | Why |
|---|---|
| `/guardian-disable`, `/guardian-enable` | Security invariant: a device never switches the guardian or the floor |
| every `/remote` subcommand, `/remote-control-session`, `/remote-control-project` | A device must not authorize or revoke devices |
| `/afk` | Its report and review are decisions for whoever is at the host (the mode itself is a device's to set) |
| `/update` | A device never replaces the host's own binary |

**About the device's own terminal**, which a client runs locally:

| Command | Why |
|---|---|
| `/exit`, `/vim`, `/keybindings`, `/theme`, `/copy`, `/todos`, `/transcript` | They act on the terminal the person is typing in |

**Not mirrored yet**, which open a host picker, panel or form a device cannot show, or wait for a
decision about trust:

| Command | Why | Tracked |
|---|---|---|
| `/model` | A picker; the argument form can move the guardian | #905 |
| `/resume`, `/branch`, `/rewind` | They switch the session; how a device follows is not decided | #905 |
| `/agents`, `/denied`, `/mcp <argument>`, `/memory <n>` | A host panel, or a row action in one | #906 |
| `/config`, `/accounts`, `/roles`, `/guardian-model`, `/plugins`, `/login`, `/logout`, `/auto-mode-setup`, `/bug`, `/reload-plugins`, `/skills <argument>`, `/plugin <argument>` | A form or flow | #907 |
| `/add-dir`, `/export`, `/loop` | They wait for a trust decision about devices | #907 |

Also host-side: the `/agents` panel jobs and the board (agents are covered by the agent list; killing a
background job stays at the host), multi-select questions, elicitations, trust prompts, the usage pause
and pairing (answered at the host), and clipboard image paste, `@` file mentions and editor handoff (no host
file path from a device; the Android app can send picked images as described below).

The device that answered an approval or question is recorded: its node id is in the ledger
(`Approval`, `Denial` and the dialog's user message carry `remote`, with the dialog id as
`message_id`) and in the audit explanation. A dropped connection never approves anything.

### AFK

An attached device is not human presence. While [AFK mode](afk.md) is on, every approval and question
is still answered unattended on the host (denied or unavailable) and no device is asked. A `!` line
from a device runs while AFK is on; a temperature stop drops it with a `message_dropped` audit
record and a transcript notice. Devices get a
notice when AFK turns on or off, and on attach while it is on. A device may turn AFK on or off with
its mode control, as Shift+Tab does, which still makes it no one's presence: a device that can approve
each call gains nothing by choosing a mode whose calls the floor and guardian still gate.

### What the floor still does

Every tool call a device induces crosses the same deterministic floor, guardian, workspace scope and
result pipeline as a call you typed. A device `!` line is not a tool call: like one you typed, it is
the user's own action and runs outside the floor and the guardian. The guardian and the floor stay
host-side, and no device can turn either off.

## Reconnecting and leaving

If the connection drops, the device shows `reconnecting…` and retries with backoff. It resumes from
the last event it applied: the host keeps a ring of recent events (4096 events or 16 MiB, whichever
comes first) under a stream epoch, replays the gap, and falls back to a full snapshot when the gap fell
out of the ring or the epoch changed (after `/resume`, `/branch` or a re-enable). Each
device has a bounded outbound queue; a device that falls too far behind is disconnected with a notice
and reconnects. Both sides ping every 15 seconds and call the connection lost after 45 seconds of
silence.

Leave with Ctrl+D at an empty idle prompt or `/detach`; the session continues. A second connection
from the same device supersedes the first (`superseded`); several different paired devices can be
attached at once.

`/resume`, `/branch` and quitting say goodbye to every device and take the endpoint down,
and the next endpoint has a new key and node id: attached terminals and session bindings need a new
ticket, and only a project binding comes back. Any number of sessions can be remote hosts at once.

## One message, no screen: `attach --message`

```sh
fontaine attach <ticket> --message "run the tests again and tell me what failed"
echo "check the build" | fontaine attach <ticket> --message -
```

This attaches, sends one prompt, waits until the host has queued it, prints `accepted msg-…` and
exits. `--message` waits long enough for a pairing confirmation before it waits for the
acknowledgement. `accepted` means **queued**: not read by the model, not run and not finished. The
queue holds at most 16 remote messages of at most 8 KiB of text each; images are saved on disk, so
a queued image message holds only paths.

## Images from a device

A host whose status says `images` takes messages with images from a device. The Android app uses
this; `fontaine attach` does not. A device sends each image as `image_part` messages of at most
32 KiB of raw bytes (base64 in the frame, so each stays under the 64 KiB device frame cap), in order,
then an `image_prompt` with the text and the number of images. A message carries at most 4 images
of at most 5 MiB each; the text may be empty and is never read as a command. A device sends these
only when the host's status says `images`, because an older host closes the connection on a message
it does not know.

The host checks every part (order, offsets, sizes, base64) and replies `prompt_rejected` once for
the first failure, with `malformed` or `too_large`. Each image must be a PNG, JPEG, GIF or WebP; the
host saves it as `remote-<millis>-<n>.<ext>` in the session's scratch directory, which is removed
when the session ends, and queues the message. It runs when the turn ends, like a terminal message
with pasted images: the transcript shows `[remote <device>] <text>` and
`[image attached: … · <size>]`, and a model without image support gets the core's text note. The
queue list shows such a message as its text plus `[N images]`. A session with no scratch directory
rejects the message with `prompt_rejected` and shows a warning at the host.

`fontaine send` and `/remote-inbox` are removed; this replaces them, and a `fontaine-send1…` ticket
fails to parse with an error saying so.

## Trust model

A ticket is a bearer secret that only lets a device **ask to pair**; you decide, at the host
terminal, whether to pair it. A paired device can run shell commands on the host as you, through `!`
lines, so pairing is the trust boundary. Authentication of a device is the node id of its iroh
connection, never something the device writes. Pairing is the real authorization, and it is
revocable.

A binding is a credential in both directions. A session reaches the app only by signing the
app's fresh nonce, bound to both node ids and the binding id, with the binding's private key, which
the app never holds: a fake session cannot reach the app, a proof cannot be replayed on another
connection or to another controller, and a stolen app store cannot impersonate a session. The session
dials the node id it stored at pairing and QUIC authenticates it, so a fake controller cannot reach
the session. Only the person at the host terminal creates a binding: the pairing confirmation is
host-only, no device can run `/remote-control-session` or `/remote-control-project`, and the model
has no tool for them. The signing key and signatures are never logged or audited; the audit log
records the binding id and both node ids (`binding_created`, `binding_removed`, `auto_enabled`,
`controller_connected`, `controller_disconnected` and `binding_inert`). The secret is one-time, expires, is compared in constant time, and is checked before
expiry or reuse, so a wrong secret learns nothing. After five bad attempts from one node id within 30
seconds, that node gets `locked` for 30 seconds.

Keep a ticket short-lived and treat it like a password. It is never written to the transcript, the
ledger, the audit log, the prompt history, an export or telemetry. The audit log records, as tool
`remote`, each enable, disable, ticket mint, pairing confirmation or refusal, attach, detach, refused
connection, message, shell line, refused command, interrupt, device answer, mode change, refused mode change,
revoke and binding event, with the node id and ids
but never the secret. In the line-oriented screen-reader renderer the ticket dialog is printed once
like any dialog, outside the transcript; the terminal's scrollback keeps that one print.

## Direct and relayed connections, and rediscovery

Devices connect over [iroh](https://www.iroh.computer/): QUIC with end-to-end encryption to the host's
endpoint, directly when the two machines can reach each other and through a relay when they cannot.
The host's endpoint key is fresh for each remote-control endpoint and lives in memory only, so
its node id changes whenever the endpoint restarts. A session dials its controller on a second
protocol (`fontaine/control/1`); the host's endpoint accepts only the attach protocol.

By default (`[remote] relay = "default"`) both sides use the iroh project's public relays **and
publish their node ids to iroh's address-lookup service**: the host its per-endpoint node id while
remote control is on, so an id-only ticket resolves, and the app its permanent node id while it is
open, so a session can find it. Nothing is published once the app is closed or remote control is
off. `fontaine attach` only resolves; it never publishes. That publication is metadata exposure
beyond relay use: anyone who knows a node id can look up where to reach it, though not read
anything. A relay sees connection metadata such as the two node ids and when they connect, never
content.

```toml
[remote]
relay = "disabled"
```

With `disabled`, nothing is published, the host listens for direct connections only and a terminal
device dials the addresses in its ticket; controller bindings are unavailable (a controller
pairing is refused and a project binding is not dialed), and `fontaine attach` still works. A
self-hosted lookup service is not supported. `relay` is
user-scope only, and a project file that sets it is refused. The first pairing of a host on the
default relay finds it by lookup from the ticket's node id; with a custom or disabled relay the
ticket carries the addresses. `fontaine attach` reads only the user-scope `[remote] relay`.
A device with `relay = "disabled"` cannot use a default-relay host's ticket, which has no addresses:
`fontaine attach` refuses it and says to enable the default relay for that first pairing.

When remote control starts, the host waits up to 5 seconds to reach its relay. If it cannot, the
transcript shows a warning that a device will probably not be able to connect: the network is down,
or a firewall blocks Fontaine. iroh sends its own DNS queries and much of its traffic over UDP, so a
firewall that lets Fontaine's HTTPS calls to the model through can still block remote control.

## Errors and exit codes

`fontaine attach --message` prints one line and exits nonzero on failure:

| Exit | Reasons |
|---|---|
| 0 | `accepted` |
| 2 | `bad_ticket`, `controller_needs_relay`, `expired`, `reused`, `locked`, `not_paired`, `pairing_declined`, `pairing_timeout`, `revoked`, a malformed or retired ticket, or a usage error |
| 3 | `inbox_full`, `too_large` |
| 4 | the session could not be reached, the request timed out, `closed`, or `superseded` |
| 5 | `unsupported_version`, `malformed` (a protocol mismatch) |

An interactive `fontaine attach` that ends because the host turned remote control off or exited prints
a line and exits 0.

## Limits

- Real network behavior (NAT traversal, relay fallback, address-lookup rediscovery) is verified by
  hand on two machines, not in the automated tests, which use loopback and a local relay.
- Typed answers to a question's "Other" row, attachments and clipboard images are host-side; only the Android app's picked images reach the host from a device.
- A session whose transcript is too large to send as one snapshot (over 32 MiB) cannot be attached
  to: the device is refused with `too_large` (exit code 3). Starting a new session or `/clear`
  makes it attachable again.
- The device paints from the host's events, so a surface the host adds without a mirror event does
  not appear on a device until the mirror covers it. An attached terminal shows an entry kind from a
  newer host as a notice instead of disconnecting. The welcome screen is not one of those surfaces:
  it is drawn by the device's own live area from its renderer, so it appears at once.

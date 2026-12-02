# IDE integration (ACP)

`fontaine acp` serves the [Agent Client Protocol](https://agentclientprotocol.com) (version 1) on
stdin and stdout, so an editor that speaks it, such as Zed, can run Fontaine as an external agent.
It is a third stdio surface beside [`fontaine -p`](headless.md) and [Agent SDK mode](agent-sdk.md):
the editor is the person, and every call still passes the same [permission
pipeline](permissions.md), including the deterministic floor and the [guardian](guardian.md).

One process serves any number of sessions, each with its own settings, workspace roots, model and
history. Stdout carries only protocol lines; what Fontaine would print elsewhere goes to stderr,
which the editor keeps as the agent's log.

## Setting it up

In Zed, add an entry to `settings.json`:

```json
{
  "agent_servers": {
    "Fontaine": {
      "command": "fontaine",
      "args": ["acp"]
    }
  }
}
```

Then start a Fontaine thread from the agent panel. Any other ACP client launches `fontaine acp` as
a subprocess and talks to it over its stdin and stdout.

`fontaine acp` takes no flags of its own. The model, effort and mode come from the settings
(`[model]`, `[permissions] default_mode`) and from the client's session options. A run flag such as
`--afk` or `--model` given beside `acp` is a usage error (exit 2) rather than something silently
ignored. The process exits 0 when the client closes its input, and ends every session first.

## What is supported

| Capability | Status |
|---|---|
| Text prompts, resource links and embedded text resources | Supported. A link becomes an `@path` reference. |
| Images, audio, binary resources | Refused with an invalid-params error; the agent does not advertise them. |
| `session/new`, `session/load`, `session/resume`, `session/list`, `session/close` | Supported. `load` replays the stored text and tool calls; `resume` does not. |
| `session/cancel` | Supported. It ends the turn, answers any pending permission as a denial, and the prompt returns `cancelled`. |
| Modes and config options | `manual`, `acceptEdits`, `auto`, `dontAsk`; model and effort. See below. |
| MCP servers from the client | stdio and http servers are connected for that session. SSE is refused. |
| Extra workspace directories | `additionalDirectories` become workspace roots, as `--add-dir` does. |
| Elicitation (`ask_user`, MCP forms) | Supported when the client advertises `elicitation.form`; without it the questions are unavailable, as in a headless run. URL elicitations are cancelled. |
| Client `fs/*` and `terminal/*` | Never used. Fontaine does the I/O itself, because workspace containment, protected paths, checkpoints and the ledger all depend on it. |

## Approving calls

When the pipeline would ask a person, Fontaine sends `session/request_permission`. The card says why
it is asked (for a guardian denial, the rule and the guardian's explanation) and, for `edit` and
`write`, carries the change as diffs. The options are:

- **Allow once**.
- **Allow for this session**, only when a rule can act on the call. It adds a session-scoped allow;
  nothing the editor answers is written to your settings or outlives the session.
- **Deny**.

Dismissing the card, a client error and a disconnect are all a denial. The editor cannot loosen
anything the floor or the guardian refuses: a call a hook, a deny rule or a hard
guardian deny stops never reaches it. An edit to a protected path is a forced ask: in `manual` and
`acceptEdits` it reaches the editor like any other approval, and in `auto` the guardian judges it. A guardian soft deny is put to you as in the terminal UI, with
the guardian's explanation on the card.

## Modes, models and effort

The session offers `manual`, `acceptEdits`, `auto` and `dontAsk`, both as ACP modes and as the
`mode` config option; a change sends both notifications. [AFK mode](afk.md) is not offered: a client
cannot turn it on, and a configured `default_mode = "afk"` starts the session in `auto`.

The `model` option lists the configured model roles and the model the session is on; a change takes
effect when the session is idle. The `effort` option lists the effort levels and `default`, which
leaves the model's own default.

## Sessions

`session/list` shows the stored sessions, optionally for one directory, newest first and in pages.
Loading a session continues it in the directory the client gives, replays its text and tool calls to
the client, and keeps the same session id. A session ends with `session/close` or when the client
disconnects; a usage limit that ends a run ends the session too.

The workspace-trust and project-executable rules of [`fontaine -p`](headless.md) apply to the
directory each session opens in, but not to MCP servers the editor sends, which load as the user's
own. Session notes (a finished background job or a woken subagent) reach
the model with the next prompt, because ACP version 1 has no agent-initiated turn.

## Troubleshooting

- Nothing appears in the editor: run `fontaine acp` by hand and check that it starts and waits;
  anything it writes to stderr shows in the editor's agent log.
- A session fails to start with a sign-in line: the model's or the guardian's account is not signed
  in; run the command the message names.
- A permission card never appears for a call: it was allowed by a rule, the mode or the guardian,
  or refused by the floor. `fontaine -p` with the same settings and `--output-format stream-json`
  shows the decision.

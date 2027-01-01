# Fontaine {.visually-hidden}

<div class="hero">
  <img class="hero-light" src="assets/logo/fontaine-horizontal-light.svg" alt="Fontaine">
  <img class="hero-dark" src="assets/logo/fontaine-horizontal-dark.svg" alt="">
  <p class="tagline">A coding agent you can walk away from.</p>
</div>

Fontaine is a terminal coding agent that works with any model. A guardian model checks every risky
move before it happens, so it can run unattended without YOLO, and you can check in on it from your
phone.

- **Leave it running.** Auto and AFK modes put a guardian model between the agent and anything
  risky, and a deterministic floor beneath it that cannot be argued with. Go to lunch; when you
  return, a report shows everything the agents tried. See [AFK mode](afk.md) and
  [the guardian](guardian.md).
- **Drive it from your phone.** Scan a QR code and the app connects peer to peer, end-to-end
  encrypted, through NAT and firewalls, with no port forwarding, VPN, account or cloud service.
  Approve, redirect or stop a session from anywhere. See the [Android app](android.md) and
  [remote control](remote.md).
- **Any model.** Claude, GPT, Gemini, Kimi, OpenRouter, local Ollama, or a Claude subscription.
  Switch with one line of config. See [providers](providers.md).
- **Your Claude Code setup just works.** `CLAUDE.md`, skills, hooks, plugins and agents carry
  over. See [instructions](instructions.md), [extensions](extensions.md) and
  [plugins](plugins.md).

<img alt="The Fontaine terminal UI in AFK mode, with a subagent running and the session bound to a phone" src="assets/screenshots/tui-afk.png">

## Get started

1. [Install Fontaine](installing.md).
2. Pick a model: [providers](providers.md) has a minimal example for each.
3. Pair your phone with the [Android app](android.md).

## Use it

- [Installing Fontaine](installing.md): the one-line installer for Linux, what it writes,
  its prerequisites and caveats, the manual archive and source installs, updating with
  `fontaine update`, and uninstalling.
- [Configuration](configuration.md): every settings key, the settings scope stack and its merge
  rules, workspace trust, model accounts, where files live, and the command-line flags that affect
  configuration.
- [Providers](providers.md): every account kind side by side, how to choose between them, the
  easily confused pairs, and a minimal example for each.
- [The terminal UI](tui.md): keys, the status bar, approval prompts, the guardian's denials,
  `/denied`, `/accounts`, `/roles`, `/login`, `/logout`, `/model`, `/effort`, `/guardian-model` (a shortcut into `/roles`), `/guardian-disable`, `/guardian-enable`, `/auto-mode-setup`, `/add-dir`, `/output-style`, `/help`,
  `/status`, `/permissions`, `/mcp`, `/hooks`, `/skills`, `/plugins`, `/plugin`, `/reload-plugins`, `/copy`, `/memory`, `/init`,
  `/clear`, `/compact`, `/btw` (side questions), `/recap` (session report),
  `/cost` and `/usage` (token usage and spend by source and by model), `/context`, `/config`, `/theme`, `/update`, `/loop` and scheduled prompts, `/goal`, `/resume`, `/branch`,
  `/rename`, `/export` and `/rewind`, `/afk report`, the agents panel and the workspace trust prompt.
- [Terminal setup](terminal.md): newline keys for each terminal, tmux, Option as Meta on macOS,
  colour themes and `NO_COLOR`, notifications for pending prompts, and screen-reader mode.
- [Checkpoints and /rewind](checkpoints.md): what `write` and `edit` save before they change a
  file, `/rewind` and Esc Esc, restoring code, the conversation or both, and what is not tracked.
- [Instruction files](instructions.md): `FONTAINE.md`, `CLAUDE.md` and `AGENTS.md` from your
  config, every parent directory and nested directories, `@path` imports, rules scoped by path,
  what the guardian reads, `/memory` and `/init`.
- [Auto memory](memory.md): the per-project notes store, how its writes are gated, what the
  guardian does with them, and how to audit and clear it.
- [`fontaine doctor`](doctor.md): the check of the settings layers (including project keys
  the scope policy refused), effective values and their source, workspace trust, guardian and model
  availability, MCP servers, instruction files, hooks and skills, and auto-memory integrity; `--fix`
  cures the mechanical auto-memory findings behind a terminal confirmation.

## Run it unattended, safely

- [Permissions](permissions.md): the modes, the deterministic floor, the `Tool(specifier)` rules and
  allow rules, and the shell pre-classifier.
- [AFK mode](afk.md): the permission mode after `auto` for working while you are away: every would-prompt outcome becomes a denial with
  recovery guidance, the report of everything the agents tried, the session temperature and the
  stop that follows it, and `--afk` for headless runs.
- [The guardian](guardian.md): what `auto` mode asks a separate model, what it sees, how every
  failure becomes a denial, how to choose the guardian model, and the container-mode profile.
- [Tools](tools.md): the built-in tools, their risk classes, workspace roots and what earns the
  read-only fast path, the shell and web fetch settings.
- [Subagents](agents.md): the `agent` and `send_message` tools, asynchronous subagents, agent types
  and agent files, the agent lifecycle (idle, wake, retire, resume), task boards (any agent can own
  one, with `board_show` and `board_update`), the permission-mode rules, budgets, and the agents panel.

## From your phone or another machine

- [Remote control](remote.md): `fontaine --remote`, `/remote-control-session`, `/remote-control-project`
  and `fontaine attach`, a full terminal UI on another machine that drives a live session over iroh,
  binding a project to the Android app, pairing and revoking, what a device can and cannot do,
  reconnecting, `attach --message`, relay privacy and the exit codes.
- [Android app](android.md): the sideloaded phone app that scans the host's QR code, pairs through the
  host confirmation, and drives the sessions bound to it; install, pairing, sessions and bindings, and limits.

## Extend it

- [Skills, agent files and output styles](extensions.md): the extension files, their
  frontmatter, slash commands and porting from `.claude/`.
- [Plugins and marketplaces](plugins.md): Claude Code's plugin bundles installed from
  git-hosted catalogs, the tighten-only rules they load under, the `fontaine plugin` CLI and
  `/plugin` and `/reload-plugins` for managing them from a running session.
- [User hooks](hooks.md): the tool, prompt, turn, subagent, compaction, session and notification
  events, the `command`, `http` and `prompt` handlers, their JSON input and output, and what a
  hook can and cannot decide.
- [MCP servers](mcp.md): declaring stdio and streamable-HTTP servers in local, project
  (`.mcp.json`) and user scope, the `fontaine mcp` command, workspace trust and per-server
  approval, and how MCP tools are gated.

## Integrate it

- [IDE integration (ACP)](ide.md): `fontaine acp`, the Agent Client Protocol server that lets Zed and other
  editors drive Fontaine with the same permission pipeline, modes, sessions and MCP servers.
- [Headless runs](headless.md): `fontaine -p`, its flags, exit codes, and the versioned JSON output
  that CI and the eval runner consume.
- [Embedding in a Rust program](embedding.md): the `fontaine-sdk` crate: a session builder, host
  tools and hooks, an approval callback and a typed event stream that is `headless-v1`, and how the
  Rust, stdio and Claude Agent SDK routes relate.
- [Claude Agent SDK compatibility](agent-sdk.md): using `fontaine` as the executable of an unmodified
  TypeScript or Python Agent SDK application, what is supported, how `canUseTool` stays below the
  permission rules, and the differences from Claude Code.
- [Claude subscription](claude-subscription.md): the account kind that runs your
  installed Claude Code CLI as the model transport on a Max or Ultra plan, its checks, limits and
  billing caveats.
- [Telemetry](telemetry.md): enabling export, the micromegas and OTLP backends, what is exported,
  and the privacy defaults.

## Reference

- [Architecture](architecture.md): the workspace layout, what each crate is responsible for, and
  how the pieces depend on each other.
- [Verifying releases](verifying-releases.md): what is signed on the `release` and `dev` channels,
  the public keys, and how to verify an archive with `minisign` and `sha256sum`.

## Evaluating the guardian

- [Guardian scorecard](evals.md): catch rate, false-deny rate and latency per guardian model, and
  the inclusion bar for the default-guardian list.
- [Golden dataset and eval runner](https://github.com/madesroches/fontaine/blob/main/evals/README.md): the case format, the categories, and how to
  run the offline scoring and the live guardian mode.

## Project

- [Contributing](https://github.com/madesroches/fontaine/blob/main/CONTRIBUTING.md): build and test commands, branch and commit rules, and how to
  submit golden-dataset cases.
- [Security policy](https://github.com/madesroches/fontaine/blob/main/SECURITY.md): how to report a vulnerability.
- [Changelog](https://github.com/madesroches/fontaine/blob/main/CHANGELOG.md): what changed in each release.

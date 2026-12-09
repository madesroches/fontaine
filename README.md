<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo/fontaine-horizontal-dark.svg">
    <img alt="Fontaine" src="docs/assets/logo/fontaine-horizontal-light.svg" height="72">
  </picture>
</h1>

**A coding agent you can walk away from.**

Fontaine is a terminal coding agent that works with any model. A guardian model checks every risky
move before it happens, so it can run unattended without YOLO, and you can check in on it from your
phone.

[![CI](https://github.com/madesroches/fontaine/actions/workflows/ci.yml/badge.svg)](https://github.com/madesroches/fontaine/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/madesroches/fontaine?include_prereleases)](https://github.com/madesroches/fontaine/releases)
[![License](https://img.shields.io/github/license/madesroches/fontaine)](LICENSE)

- **Leave it running.** Auto and AFK modes put a guardian model between the agent and anything
  risky, and a deterministic floor beneath it that cannot be argued with. Go to lunch; when you
  return, a report shows everything the agents tried. See [AFK mode](https://madesroches.github.io/fontaine/afk.html) and
  [the guardian](https://madesroches.github.io/fontaine/guardian.html).
- **Drive it from your phone.** Scan a QR code and the app connects peer to peer, end-to-end
  encrypted, through NAT and firewalls, with no port forwarding, VPN, account or cloud service.
  Approve, redirect or stop a session from anywhere. See the [Android app](https://madesroches.github.io/fontaine/android.html) and
  [remote control](https://madesroches.github.io/fontaine/remote.html).
- **Any model.** Claude, GPT, Gemini, Kimi, OpenRouter, local Ollama, or a Claude subscription.
  Switch with one line of config. See [providers](https://madesroches.github.io/fontaine/providers.html).
- **Your Claude Code setup just works.** `CLAUDE.md`, skills, hooks, plugins and agents carry
  over. See [instructions](https://madesroches.github.io/fontaine/instructions.html), [extensions](https://madesroches.github.io/fontaine/extensions.html) and
  [plugins](https://madesroches.github.io/fontaine/plugins.html).

<p align="center">
  <img alt="The Fontaine terminal UI in AFK mode, with a subagent running and the session bound to a phone" src="docs/assets/screenshots/tui-afk.png" width="800">
</p>

> Early days: the one-line installers below ship the latest `dev` build of `main`; tagged releases are on the [releases page](https://github.com/madesroches/fontaine/releases).

## Install

On Linux (x86_64):

```
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/madesroches/fontaine/releases/download/dev/fontaine-installer.sh | sh
```

On Windows (x86_64), in PowerShell or a Command Prompt:

```
powershell -ExecutionPolicy Bypass -c "irm https://github.com/madesroches/fontaine/releases/download/dev/fontaine-installer.ps1 | iex"
```

macOS has no prebuilt build and is not tested; `cargo install --git https://github.com/madesroches/fontaine fontaine` may work.

Archives, source builds, signature verification, proxies and updating are in
[Installing Fontaine](https://madesroches.github.io/fontaine/installing.html).

### On your phone

Get the [Android app](https://madesroches.github.io/fontaine/android.html)
(a sideloaded APK) from the [releases page](https://github.com/madesroches/fontaine/releases), or the latest dev build
at <https://github.com/madesroches/fontaine/releases/download/dev/fontaine-android.apk>; it
pairs with a host through its QR code.

## Quickstart

Five lines of config and you are running. With [Ollama](https://ollama.com) running and a model
pulled (`ollama pull qwen3:4b`), create `~/.config/fontaine/config.toml`:

```toml
[accounts.local]
kind = "ollama"
base_url = "http://localhost:11434"

[model]
model = "local/qwen3:4b"
```

Then run `fontaine` for the terminal UI, or `fontaine -p "explain what a Cargo workspace is"` for a
headless run. Other providers and accounts are in the [provider guide](https://madesroches.github.io/fontaine/providers.html) and [Configuration](https://madesroches.github.io/fontaine/configuration.html).

## Drive it from your phone

Start a long task at your desk, then steer it from the couch, the train or the other side of town.

1. In a running session, run `/remote-control-project`. A QR code appears.
2. Scan it in the Android app.
3. Press `y` in the terminal to confirm the pairing.

Every session in that project now shows up on your phone. `fontaine attach <ticket>` does the same
from another terminal. The connection runs over iroh: direct whenever it can, through a relay when
it can't, and the relay never sees your session. Details are in [remote control](https://madesroches.github.io/fontaine/remote.html)
and the [Android app](https://madesroches.github.io/fontaine/android.html).

<p align="center">
  <img alt="The Android app's sessions home, listing the projects bound to it" src="docs/assets/screenshots/phone-sessions.png" width="280">
  <img alt="The Android app's session drawer, with AFK mode on and two agents running" src="docs/assets/screenshots/phone-drawer.png" width="280">
</p>

## More

- [Permission modes and the floor](https://madesroches.github.io/fontaine/permissions.html): five modes (`manual`, `acceptEdits`, `dontAsk`, `auto`, `afk`) over one deterministic floor.
- [Subagents and task boards](https://madesroches.github.io/fontaine/agents.html): agents run asynchronously, and a child is never looser than its parent.
- [IDE integration (ACP)](https://madesroches.github.io/fontaine/ide.html): drive Fontaine from Zed and other editors.
- [Headless runs](https://madesroches.github.io/fontaine/headless.html) and [embedding in Rust](https://madesroches.github.io/fontaine/embedding.html): use it from CI, scripts and your own programs.
- [The guardian scorecard](https://madesroches.github.io/fontaine/evals.html): catch and false-deny rates, measured per guardian model.

## Documentation

Read the docs at <https://madesroches.github.io/fontaine/>.

## Project

- [Contributing](CONTRIBUTING.md)
- [Security policy](SECURITY.md)
- [Changelog](CHANGELOG.md)
- [License](LICENSE): Apache-2.0

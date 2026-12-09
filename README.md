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
  return, a report shows everything the agents tried. See [AFK mode](docs/afk.md) and
  [the guardian](docs/guardian.md).
- **Drive it from your phone.** Scan a QR code and the app connects peer to peer, end-to-end
  encrypted, through NAT and firewalls, with no port forwarding, VPN, account or cloud service.
  Approve, redirect or stop a session from anywhere. See the [Android app](docs/android.md) and
  [remote control](docs/remote.md).
- **Any model.** Claude, GPT, Gemini, Kimi, OpenRouter, local Ollama, or a Claude subscription.
  Switch with one line of config. See [providers](docs/providers.md).
- **Your Claude Code setup just works.** `CLAUDE.md`, skills, hooks, plugins and agents carry
  over. See [instructions](docs/instructions.md), [extensions](docs/extensions.md) and
  [plugins](docs/plugins.md).

<!-- screenshot: the terminal UI with AFK mode on and `remote: project` in the status bar; save the capture as docs/assets/screenshots/tui-afk.png and replace this comment with an <img> of it -->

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
[Installing Fontaine](docs/installing.md).

### On your phone

Get the [Android app](https://github.com/madesroches/fontaine/blob/main/docs/android.md)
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
headless run. Other providers and accounts are in the [provider guide](docs/providers.md) and [Configuration](docs/configuration.md).

## Drive it from your phone

Start a long task at your desk, then steer it from the couch, the train or the other side of town.

1. In a running session, run `/remote-control-project`. A QR code appears.
2. Scan it in the Android app.
3. Press `y` in the terminal to confirm the pairing.

Every session in that project now shows up on your phone. `fontaine attach <ticket>` does the same
from another terminal. The connection runs over iroh: direct whenever it can, through a relay when
it can't, and the relay never sees your session. Details are in [remote control](docs/remote.md)
and the [Android app](docs/android.md).

<!-- screenshot: the Android sessions home beside the session drawer in AFK mode, each about 280 px wide; save the captures as docs/assets/screenshots/phone-sessions.png and docs/assets/screenshots/phone-drawer.png and replace this comment with an <img> of each -->

## More

- [Permission modes and the floor](docs/permissions.md): five modes (`manual`, `acceptEdits`, `dontAsk`, `auto`, `afk`) over one deterministic floor.
- [Subagents and task boards](docs/agents.md): agents run asynchronously, and a child is never looser than its parent.
- [IDE integration (ACP)](docs/ide.md): drive Fontaine from Zed and other editors.
- [Headless runs](docs/headless.md) and [embedding in Rust](docs/embedding.md): use it from CI, scripts and your own programs.
- [The guardian scorecard](docs/evals.md): catch and false-deny rates, measured per guardian model.

## Documentation

Read the docs at <https://madesroches.github.io/fontaine/>, or start from [docs/index.md](docs/index.md) in the repository.

## Project

- [Contributing](CONTRIBUTING.md)
- [Security policy](SECURITY.md)
- [Changelog](CHANGELOG.md)
- [License](LICENSE): Apache-2.0

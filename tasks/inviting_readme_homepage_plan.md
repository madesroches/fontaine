# Inviting README and Docs Homepage Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/914

## Overview

The README and the docs homepage (`docs/index.md`) read like reference material. They open with
guardian internals and do not pitch what Fontaine lets you do. The Android app is a footnote inside
Install, and remote control (iroh, a peer-to-peer connection that gets through NAT and firewalls) is
not in the README at all. This plan rewrites both pages as pitch pages:
- open with an outcome-first tagline and four short pillars;
- give phone control its own section;
- turn the homepage's flat list into a landing page with grouped topics;
- open `remote.md` and `android.md` with a short "why" paragraph.

These pages sell the product. They are not a contract, so precision stays in the reference pages
they link to.

## Current State

- `README.md`:
  - The tagline is "terminal AI coding agent for any model, with a guardian that judges risky tool
    calls, and an AFK mode that runs unattended without YOLO".
  - Two paragraphs follow, on auto mode (the floor, fail-closed) and AFK mode (would-prompt outcomes,
    session temperature).
  - Install covers Linux and Windows. The Android APK is a trailing paragraph.
  - The Quickstart uses Ollama. "Why Fontaine" lists six links, none about remote control.
  - The page ends with "This repository is under construction."
- `docs/index.md`: a one-sentence intro, then about 28 links under "Start here", each with a dense
  description that lists commands. Remote control is the 10th entry and the Android app the 12th.
- `docs/SUMMARY.md`: the mdBook sidebar. It is one flat "Start here" list plus "Evaluating the
  guardian".
- `.github/scripts/docs-site.sh` enforces three rules:
  - every `docs/*.md` page is in `SUMMARY.md`;
  - every page in `SUMMARY.md` is linked from `index.md` as `](page.md)`;
  - there are no `](../` links.
  It also writes `llms.txt` with a hard-coded one-line tagline (line 55), and runs lychee offline
  with `--include-fragments`.
- `docs/book.toml` `description` repeats the old tagline.
- `docs/remote.md` and `docs/android.md` open directly with mechanics. The iroh explanation sits
  near the end of `remote.md`, in "Direct and relayed connections, and rediscovery".
- Assets: `docs/assets/logo/` holds logos only. There are no screenshots.

## Design

### README

Keep the logo header and badges. Replace everything from the tagline through "Why Fontaine" with
the following, in order.

1. **Tagline and pitch.** "**A coding agent you can walk away from.**" Then one paragraph: any
   model, a guardian model checks every risky move, it runs unattended without YOLO, and you can
   check in from your phone.
2. **Four pillars.** One bold lead-in and one or two sentences each, linking to the reference page:
   - **Leave it running.** Auto and AFK modes, the guardian, and the report when you return.
     Links: `afk.md`, `guardian.md`.
   - **Drive it from your phone.** Scan a QR code. The app connects peer to peer, end-to-end
     encrypted, through NAT and firewalls, with no port forwarding, VPN, account or cloud
     service. Approve, redirect or stop from anywhere. Links: `android.md`, `remote.md`.
   - **Any model.** Claude, GPT, Gemini, Kimi, OpenRouter, local Ollama, or a Claude subscription.
     Link: `providers.md`.
   - **Your Claude Code setup just works.** `CLAUDE.md`, skills, hooks, plugins and agents carry
     over. Links: `instructions.md`, `extensions.md`, `plugins.md`.
3. **A short early-days note** with one line: "Early days: no tagged release yet; installers ship
   the latest build of `main`." It replaces the closing "under construction" line.
4. **Install.** Keep the Linux and Windows one-liners and the macOS line. Delete Install's
   "There is no tagged release yet…" sentence, which the early-days note replaces, and keep its link
   to `installing.md`. Move the Android APK under its own `### On your phone` subheading.
5. **Quickstart.** Unchanged, apart from a lead-in saying it takes five lines of config.
6. **Drive it from your phone.** A new section:
   - three numbered steps: run `/remote-control-project`, scan the code in the app, press `y` in
     the terminal;
   - one sentence that every session in the project then shows up on the phone;
   - one sentence that `fontaine attach <ticket>` does the same from another terminal;
   - one sentence on iroh: direct when it can, relayed when it can't, and the relay never sees
     your session.
7. **More** (replaces "Why Fontaine"). Short links to what the pillars don't cover: permission
   modes, subagents and task boards, IDE integration (ACP), headless runs and embedding, and the
   guardian scorecard.
8. **Documentation** and **Project** sections, unchanged except that Project drops its "under
   construction" line.

Add an HTML comment `<!-- screenshot: ... -->` where each visual will go: one TUI capture after the
pillars and one phone capture in the phone section. No image is linked until a real capture exists.
The maintainer's captures (in `/mnt/d/temp/screenshots`, outside the workspace) are picked as
follows. Each comment names its file under `docs/assets/screenshots/`, so a capture copied there
replaces its comment with an `<img>` of that name:
- TUI: `WindowsTerminal_phSaacpROG.png`, which shows AFK mode on and `remote: project` in the
  status bar;
- phone: `Screenshot_20261209-085206.png` (the sessions home) beside
  `Screenshot_20261209-085154.png` (the session drawer in AFK mode), each about 280 px wide.

### `docs/index.md`

1. **A hero with the logo**, then the same tagline, the pitch paragraph and the four pillars as in the
   README. Pillar links are relative `.md` links, as on the docs site. The hero is a centred block:
   - the horizontal logo, large, with one `<img>` for each colour scheme;
   - the tagline in a larger font under it.

   The page heading becomes `# Fontaine {.visually-hidden}` (replacing "Fontaine documentation"),
   and `hero.css` defines `.visually-hidden`, since mdBook renders the class but ships no CSS for it.

   mdBook switches themes with a class on `<html>` (`light`, `rust`, `coal`, `navy`, `ayu`), not with
   `prefers-color-scheme`. So the light and dark logos are swapped by CSS keyed on those classes,
   in a new `docs/assets/hero.css` (next to the logos; `docs-site.sh` deletes `$out/theme` after the
   build, so a stylesheet there would vanish) registered with `additional-css` in `docs/book.toml`. The images
   reference `assets/logo/fontaine-horizontal-{light,dark}.svg`, which are already inside `docs/`.
2. **Get started.** Three numbered steps: [install](installing.md), pick a model
   ([providers](providers.md)), and pair your phone ([Android app](android.md)).
3. **The topic list, grouped.** Keep every existing entry and its description; reorder them under
   `##` headings. Descriptions stay as they are, because they are the site's catalogue.
   - **Use it:** installing, configuration, providers, the terminal UI, terminal setup,
     checkpoints, instruction files, auto memory, `fontaine doctor`.
   - **Run it unattended, safely:** permissions, AFK mode, the guardian, tools, subagents.
   - **From your phone or another machine:** remote control, Android app.
   - **Extend it:** skills and agent files, plugins, user hooks, MCP servers.
   - **Integrate it:** IDE (ACP), headless runs, embedding, Claude Agent SDK compatibility,
     Claude subscription, telemetry.
   - **Reference:** architecture, verifying releases.

   Then the existing "Evaluating the guardian" and "Project" groups stay as their own sibling `##`
   sections.

### `docs/SUMMARY.md`

Mirror the same grouping of `docs/` pages as mdBook part titles, so the sidebar matches the
homepage, with parts for "Reference" and "Evaluating the guardian" and no "Project" part. Every page stays listed, so the `docs-site.sh` checks still hold. Entries that are
external URLs (the evals README, `CONTRIBUTING.md`, `SECURITY.md`, absolute GitHub links ending in
`.md`) stay on `index.md` only: in `SUMMARY.md` they would break the script's page regex and its
`cp`. "Evaluating the guardian" and "Project" remain their own `##` sections on `index.md`.

### `docs/remote.md` and `docs/android.md`

Add one short "why" paragraph after each title, before the existing intro. Nothing else on these
pages changes.
- `remote.md`: start a long task at your desk and steer it from your phone or a laptop elsewhere.
  It connects peer to peer over iroh, through NAT and most firewalls, with no port forwarding,
  VPN or account, and falls back to a relay that cannot read the session.
- `android.md`: your sessions in your pocket, from anywhere.

### Taglines elsewhere

Update the same one-line tagline in the other two places it appears, so search results and
`llms.txt` match the homepage:
- the `docs/book.toml` `description`;
- the `docs-site.sh` `llms.txt` blockquote.

The GitHub repo description also holds the old tagline. The PR body lists
`gh repo edit madesroches/fontaine --description "<new tagline>"` as a maintainer step.

## Implementation Steps

1. Rewrite `README.md` as described under Design.
2. Rewrite `docs/index.md` with the logo hero, the pitch, Get started, and the grouped topic list,
   keeping every entry. Add `docs/assets/hero.css` and register it in `docs/book.toml`.
3. Regroup `docs/SUMMARY.md` to match.
4. Add the why paragraphs to `docs/remote.md` and `docs/android.md`.
5. Update the tagline in `docs/book.toml` and `.github/scripts/docs-site.sh`.
6. Update the README outline in `tasks/design/documentation.md` (the "Root `README.md`" sentence)
   and append a 2026-12-09 line at the end of the master plan's `### Project` Decisions
   subsection superseding the 2026-11-08 (#530) README outline.
7. Run `.github/scripts/docs-site.sh <scratch dir>` and, from `rust/`,
   `cargo test -p fontaine-sdk --test docs`; fix any failing check or link.

## Files to Modify

- `README.md`
- `docs/index.md`
- `docs/SUMMARY.md`
- `docs/remote.md`
- `docs/android.md`
- `docs/book.toml` (description, `additional-css`)
- `docs/assets/hero.css` (new)
- `.github/scripts/docs-site.sh` (tagline string only)
- `tasks/design/documentation.md` (README outline)
- `tasks/fontaine_harness_plan.md` (`### Project` Decisions: one dated line)

## Trade-offs

- **Group the existing list rather than trim it.** `docs-site.sh` requires every page to be linked
  from `index.md`, and the descriptions help readers browse. Grouping keeps the catalogue and adds
  structure; trimming would fail the check and hide pages.
- **Duplicate the pitch in the README and the homepage.** They serve different audiences: GitHub
  visitors and site visitors. Each must stand alone, and the README stays a thin front door, with
  the pitch plus pointers.

## Decisions

- User request: the homepage opens with the logo, made to look good. That is the hero block
  under Design.
- AFK: the screenshots stay as placeholder comments naming their target file. The agent cannot copy
  files from outside the workspace, and a link to an image that does not exist would fail the
  link checks.

## Documentation

This change is documentation. `CHANGELOG.md` gets an entry when the PR is finalized.

## Testing Strategy

- `.github/scripts/docs-site.sh <scratch dir>` (Linux, needs `mdbook` and `lychee`) catches:
  - a page missing from `SUMMARY.md` or from `index.md`;
  - links leaving `docs/`;
  - broken internal links and anchors, offline.

  If those tools are not installed locally, CI's docs job runs it.
- `cargo test -p fontaine-sdk --test docs` (from `rust/`) checks that every relative link in
  `README.md` and `docs/*.md` resolves and rejects standalone TODO/TBD markers, so the screenshot
  comments must not contain them.
- No Rust code changes, so the other `cargo` gates are unaffected.

## Manual Verification

- Run `mdbook serve docs` and open the homepage in a light theme (`light`, `rust`) and a dark one
  (`coal`, `navy`, `ayu`). The right logo shows, centred and large, with the tagline under it.
- Render `README.md` on the PR's GitHub file view and read the top screen. This checks the visual
  impression a human sees, which no tool scores.

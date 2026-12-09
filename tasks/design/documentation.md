# Documentation Plan

Part of the Fontaine design; the master plan `tasks/fontaine_harness_plan.md` holds the Phase Tracker, workspace layout and `## Decisions`.

## Documentation

All product documentation lives under `docs/` — a standalone directory, one topic per page,
relative cross-links (links that leave `docs/` are absolute `https://github.com/madesroches/fontaine/blob/main/...` URLs, `tree/main/...` for directories), current behavior only (no plan/phase citations in the docs themselves).
`docs/` is published as an mdBook site on GitHub Pages (`docs/book.toml`, `docs/SUMMARY.md`,
`.github/scripts/docs-site.sh`, `.github/workflows/docs.yml`) with `llms.txt` and `llms-full.txt`
for coding agents; every page is listed in both `SUMMARY.md` and `index.md`, and the script fails
otherwise. Root `README.md` is the thin front door (outcome-first tagline, four pillars, install,
quickstart with the installed binary, a phone-control section, more links) that links into `docs/`, not a second copy of
it; its quickstart leads with the local setup — an Ollama agent model run with the installed
binary, no cloud key. Each page is
delivered (or extended) by the docs step of the phase named with it — see the phase plans.

- `docs/index.md`: landing page / TOC (Phase 0).
- `docs/architecture.md`: workspace map, agent-loop and permission-pipeline diagrams, surfaces
  (TUI + headless), workspace roots, session ledger vs model context, session persistence/resume/fork
  (skeleton Phase 0; grown in Phases 1, 2, 3, 5).
- `docs/configuration.md`: every config key, the settings scope stack and per-key scope table,
  trust asymmetry, workspace trust, account and provider setup examples — seeded from the `config.md` §Config schema (Phase 0) and documenting every key from Phase 0; a key that is parsed but not yet active says "accepted and validated; not yet active".
- `docs/tools.md`: built-in tool inventory, risk classes, the containment fast path, shell
  hardening (Phase 2).
- `docs/permissions.md`: mode table, deterministic floor, the `Tool(specifier)` rule grammar and
  allow rules (incl. suspension in `auto`), Tier-0.5 pre-classifier, `auto` and the `[auto_mode]`
  prose lists (Phases 3–4).
- `docs/headless.md`: `fontaine -p`, the CLI flag table, exit codes, denial semantics, and the
  versioned `json`/`stream-json` event schema (Phase 1; grown in Phases 2–5 as flags land).
- `docs/telemetry.md`: enabling telemetry (the required ingestion URL and ingestion key — env-var
  name or stored credential, never inline; enabled without either is a config error), both backends
  with recipes for micromegas native (span trees via async span events, queried through
  `process_spans`) and micromegas over OTLP, the full metric/event/span table, privacy defaults and
  opt-in keys, the scope rule (project may only set `enabled = false`), and telemetry vs the audit
  log (Phase 1; grown in Phases 2–6).
- `docs/guardian.md`: threat model, request/verdict schema, rule precedence, prompt-versioning
  policy, how to choose a guardian model, known limits (latency, injection surface, eval results),
  result scanning, and attribution of Anthropic-derived rule prose (and MIT-licensed
  LlamaFirewall prompts if mined) (Phase 4; scanning in Phase 6).
- `docs/tui.md`: keybinds, slash commands, approval + denial UX, background-agents panel
  (Phases 3–5).
- `docs/terminal.md`: newline keys per terminal, tmux `extended-keys`, Option as Meta, themes and
  `NO_COLOR`, OSC 52, and screen-reader mode with its known limitations (#50).
- `docs/evals.md`: the published guardian scorecard — per model, per profile (Phase 4).
- `docs/mcp.md`: MCP server config + trust model (Phase 5).
- `docs/agents.md`: parallel subagents, budgets, mode inheritance, agent files and project-agent
  narrowing (Phase 5).
- `docs/hooks.md`: user hooks — events, handler I/O, place in the pipeline, composition, failure
  semantics, scopes and trust (Phase 5).
- `docs/extensions.md`: skills, custom slash commands, output styles, file layout and frontmatter,
  porting from `.claude/` (Phase 5).
- `docs/sandboxing.md`: sandbox-interop integration path (srt/bubblewrap spike — Phase 5 roadmap
  slot); sandbox = blast radius, guardian = intent, complementary. Documents the srt/bubblewrap
  escape-detection test suite — the escape classes minimal must still deny under a sandbox.
- `evals/README.md`: golden-dataset format + runner usage (Phase 0) — the dataset is a public
  asset, so its format doc ships with it.
- `CONTRIBUTING.md` (repo root, Phase 0): build/test commands, branch and commit rules, how to submit
  golden-dataset cases; guardian-bypass reports are routed to `SECURITY.md`.
- `SECURITY.md` (repo root, Phase 0): private reporting via GitHub private vulnerability reporting (Needs a human: enable it in the repository settings), 90-day coordinated disclosure window.
- `CHANGELOG.md`: release notes in Keep a Changelog format — created in Phase 0 with an `## [Unreleased]`
  section; every phase appends an entry there in its docs step (plan/phase citations belong here, not
  in the docs pages); at release, `[Unreleased]` moves under the new version heading.
- README install section: the two one-line installers; archives and `cargo install --git` are in
  `docs/installing.md` (Phase 4).

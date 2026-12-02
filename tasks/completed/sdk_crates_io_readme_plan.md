# fontaine-sdk crates.io README and Metadata Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/818

## Overview
The crates.io page for `fontaine-sdk`, the one crate the project publishes, shows no README, has no
`homepage` link and lists a single category. For most Rust users it is the first view of the
project. Add a short SDK README that is packaged with the crate and doubles as the crate-level
rustdoc, so the crates.io and docs.rs front pages cannot drift. Also set `homepage` and widen the
categories. The fix only shows on crates.io once the next version is published.

## Current State
- `rust/fontaine-sdk/Cargo.toml` sets `repository` (from the workspace), `documentation =
  "https://docs.rs/fontaine-sdk"`, `description`, five `keywords` and `categories =
  ["development-tools"]`. It sets no `readme` and no `homepage`, and `rust/fontaine-sdk/` holds no
  `README.md`, so nothing is packaged (`/api/v1/crates/fontaine-sdk/0.1.0/readme` is 404).
- `rust/fontaine-sdk/src/lib.rs:1-31` is the crate-level rustdoc: one-line summary, how a session is
  built, which surface is stable, and a `no_run` `SessionBuilder` example that compiles as a doctest.
  It uses intra-doc links (`[`SessionBuilder`]`, `[`permissions`]`, …).
- `docs/embedding.md` is the long-form embedding guide. The docs site is
  `https://madesroches.github.io/fontaine/` (mdBook, `docs/book.toml`, `site-url = "/fontaine/"`,
  so a page `docs/embedding.md` is served at `…/fontaine/embedding.html`).
- The PromptGuard 2 license caveat is in `docs/guardian.md` ("PromptGuard 2 and the Llama 4
  Community License").
- `rust/fontaine-sdk/tests/docs.rs` checks links in `docs/*.md`, `README.md` and `evals/README.md`
  (`checked_files`). Absolute `https://github.com/madesroches/fontaine/blob/main/…` and `…/tree/main/…`
  links must name an existing path, and `TODO`/`TBD` markers are rejected.
- `CONTRIBUTING.md` release step 7 runs `cargo publish -p fontaine-sdk --dry-run`, then publishes.

## Design

### `rust/fontaine-sdk/README.md` (new)
A short front door (roughly 50–70 lines). Every link is absolute. The README has
these parts:

1. Title `# fontaine-sdk` and the one-line summary: an embeddable, guarded coding agent another Rust
   program runs in process.
2. **Guarded by design** (3–5 lines): every consequential tool call passes a deterministic floor
   (deny → ask → protected paths) that no mode reaches past, then a guardian model that judges it;
   the guardian is fail-closed. Link to the guardian docs page on the site.
3. **Example**: the `lib.rs` example verbatim, as ```` ```rust,no_run ```` with its `# ` hidden
   wrapper lines (rustdoc and crates.io hide them; GitHub shows them, which is acceptable for a
   crate-directory README). It names types in plain code spans, not intra-doc links.
4. **Stability**: the crate root and the `permissions`, `config` and `error` modules, plus `Event`,
   its payload serialization and `SCHEMA_VERSION`, are the stable surface. `core`, `tools`, `agents`,
   `guardian`, `assemble` and `run` are public for the `fontaine` binary and carry no promise. The
   crate is `0.x`. The `events` builder functions take core types and are not stable.
5. **Features**: `pg2` enables the PromptGuard 2 tool-result scanner. Its weights are Meta's, under
   the Llama 4 Community License, a gated Hugging Face download that Fontaine never bundles. Link
   to the guardian page's license section.
6. **Links**: the docs site (`https://madesroches.github.io/fontaine/`), the embedding guide
   (`…/embedding.html`), docs.rs (`https://docs.rs/fontaine-sdk`), the repository, and the license
   (Apache-2.0, absolute blob link to `LICENSE`).

### Single source for crates.io and docs.rs
Replace the `//!` block in `src/lib.rs` with `#![doc = include_str!("../README.md")]`. This keeps
the example compiling as a doctest, and a broken example fails `cargo test --doc`. Section 6's docs.rs link,
and the item list rustdoc renders under the crate page, stand in for the lost intra-doc links. `RUSTDOCFLAGS="-D warnings" cargo doc` must stay clean:
the README has no `[`Foo`]`-style brackets that rustdoc would treat as broken intra-doc links, and
every URL in it is a markdown link `[text](url)` or an autolink `<url>`, never bare
(`rustdoc::bare_urls`).

### `Cargo.toml`
```toml
readme = "README.md"
homepage = "https://madesroches.github.io/fontaine/"
categories = ["development-tools", "artificial-intelligence", "security"]
```
`artificial-intelligence` covers "AI agents" by its crates.io definition, and `security` fits the
guardian. `command-line-utilities` stays out, because this is a library. The keywords are unchanged
(five is the crates.io maximum).

## Implementation Steps
1. Write `rust/fontaine-sdk/README.md` as designed.
2. In `rust/fontaine-sdk/Cargo.toml`, add `readme` and `homepage`, and extend `categories`.
3. In `rust/fontaine-sdk/src/lib.rs`, replace lines 1–31 (`//!` block) with
   `#![doc = include_str!("../README.md")]`.
4. In `rust/fontaine-sdk/tests/docs.rs`, add `rust/fontaine-sdk/README.md` to `checked_files`, so
   its GitHub links are checked and placeholder markers rejected.
5. `CHANGELOG.md`: add an entry at the end of `[Unreleased]` → `### Added` → `#### Build and release`
   (create that subject section in its alphabetical place if missing): the SDK crate ships a README
   and homepage link on crates.io (#818).
6. Run `cargo package -p fontaine-sdk --list --allow-dirty` from `rust/` and confirm `README.md` is
   listed.

## Files to Modify
- `rust/fontaine-sdk/README.md` (new)
- `rust/fontaine-sdk/Cargo.toml`
- `rust/fontaine-sdk/src/lib.rs`
- `rust/fontaine-sdk/tests/docs.rs`
- `CHANGELOG.md`

## Trade-offs
- **`include_str!` vs a separate README**: two copies of the same front door drift, and the issue
  names exactly that risk. One source, with the example doctested, is worth losing intra-doc links
  on the crate page.
- **README in the crate dir vs pointing `readme` at the root `README.md`**: the root README is
  about the `fontaine` binary (install, TUI), which is the wrong front door for a library.
- **Absolute vs relative links**: relative links resolve against the repo root on crates.io and
  against the crate directory on GitHub, so no single relative form works in both.

## Documentation
- The new `rust/fontaine-sdk/README.md` is itself the deliverable. `docs/embedding.md` needs no change.
  It already links crates.io, and the README links back to it.

## Testing Strategy
- The README example is the crate doctest: `cargo test -p fontaine-sdk --doc` compiles it
  (`no_run`).
- `tests/docs.rs` link and placeholder checks now cover the SDK README.
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace` catches broken intra-doc links or
  malformed rustdoc from the included README.
- `cargo package -p fontaine-sdk --list` (step 6) confirms the README is packaged. It is not a CI
  gate: CI does not package.

## Manual Verification
1. At the next release, after `cargo publish -p fontaine-sdk`, open
   https://crates.io/crates/fontaine-sdk and check that the README renders, its hidden doctest lines
   are hidden, and the homepage link and three categories show. This cannot be checked before
   publishing, and a rendering defect is obvious at a glance.

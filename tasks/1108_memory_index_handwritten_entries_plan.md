# Auto-Memory Index: Read Hand-Written File References Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1108

## Overview

`fontaine doctor` reads the auto-memory index only for Markdown links, so a hand-written entry such
as ``- `workflows.md` — a topic`` is invisible: a missing file it names reports `[ok] index: the
index and the topic files agree` and exits 0, a file named once by hand and once as a link is not a
duplicate, a file named only by hand is reported as an orphan that `doctor --fix` then links a second
time, and `memory::save` appends a link line beside the hand-written one. This gives the index one
definition of a reference — a `[text](target)` link, or a `name.md` token written by hand — and uses
it everywhere the index is read, so the check, the repair and the save agree.

## Current State

All of the index reading lives in `rust/fontaine-sdk/src/core/memory.rs`:

- `link_targets` (`:677`) is the only line reader: `check` (`:863`), `tracked_targets` (`:985`, the
  targets a repair's `Remove` edit carries) and `scan_index` (`:1045`, the orphan guard over the full
  post-removal text) each call it.
- `matching_link_spans` (`:377`) is a second, near-identical link walker for `save` (`:529`),
  returning the link-text and destination byte spans it rewrites.
- `classify_target` (`:747`) sorts every target into Web / Escaping / Untracked / Tracked(name);
  `check` turns a missing tracked target into `DanglingEntry`, a non-single-regular-file one into
  `UnloadedTarget`, a repeated one into `DuplicateEntry`, an unreferenced store file into
  `OrphanFile`, an escaping one into `EscapingLink`.
- `doctor_report::memory_finding` (`core/doctor_report.rs:616`) words each finding ("line 1 links to
  gone.md …"); `doctor_cmd.rs`'s `fixed_row` and `audit_parts` word a removed line "removed index
  line 1 (linked gone.md)".
- `save` rewrites the first link whose normalized destination is the topic's file; with none it
  appends `- [topic](file)`.
- `docs/memory.md` `## Integrity checks` / `## Curing` and `docs/doctor.md` `### Curing memory
  findings` describe every finding in terms of links.

## Design

### One reference reader

Replace `link_targets` and `matching_link_spans` with one scanner, so the check, the repair and the
save cannot disagree:

```rust
/// How an index line names a store file, with the byte spans a save rewrites.
enum ReferenceKind {
    /// `[text](target)`: the link text and the destination path, as `matching_link_spans` had
    /// them, so a `#fragment`, a title or `<…>` around the path stay in place when a save
    /// rewrites the path.
    Link { text: Range<usize>, dest: Range<usize> },
    /// A hand-written token: the whole inline code span, backticks included, or the bare run.
    Token { span: Range<usize> },
}

struct Reference {
    /// The target as the line writes it, without a title or `#fragment`.
    target: String,
    kind: ReferenceKind,
}

/// Every reference on one index line, in the order the line makes them.
fn references(line: &str) -> Vec<Reference>;
```

One left-to-right pass over the line takes three things whole, so none is read a second time inside
another:

- **A link** `[text](target)`: `[`, `]`, `(`, to `)`, a `<…>` destination or the first
  whitespace-delimited token, the `#fragment` cut, and the text and destination spans a save
  rewrites. A `](` with no closing `)` is not a link, and scanning continues after the `(`. Its
  destination is not scanned again as a token and its text is not scanned at all, so
  `- [Commands](commands.md)` and `- [commands.md](commands.md)` are one reference each, not two.
- **An inline code span**: a run of n backticks to the next run of exactly n backticks; a run with
  no matching closing run is literal text and scanning continues after it, as
  `instructions/markdown.rs:96` reads an unmatched run. When its trimmed content passes
  `token_target` it is a token reference; anything else in a code span is ignored, so
  `` `cp a.md b.md` `` names nothing and a `[text](target)` written inside a code span is not a link
  (it is not one in Markdown either).
- **A bare token**: a maximal run of name characters — ASCII alphanumerics plus `. - _ / \` — that
  passes `token_target`. Taking the whole run is what keeps `docs/guide.md` and `../x.md` one rejected
  path instead of a false `guide.md` or `x.md`, and keeping `* : ~` and space out of the run keeps
  `logs/*.md`, `https://x/a.md` and `README.md.` from splitting into names.

```rust
/// The store file a hand-written token names, or `None` when it names none: read the way a link
/// target is (`./` away, `\` as `/`), the whole token must consist only of the bare run's name
/// characters (no whitespace or other punctuation), and be one plain file name — no directory
/// part, no scheme, no `..` — whose suffix is `.md` ignoring ASCII case, with something that is
/// not a dot before the extension.
fn token_target(token: &str) -> Option<String>;
```

`.md` alone, `..md` and `foo.mdbar` name nothing. A token's `Reference.target` is
the token as the line writes it — the trimmed span text, backticks excluded — so a finding reports
`./gone.md`; `token_target`'s returned name is only the accept check that `classify_target` and
`save`'s match then repeat on `target`.

`classify_target` then reads a token the way it reads a link target, and an accepted token is always
`Tracked`, so the findings built on a tracked target apply to it unchanged: `DanglingEntry` (the
file is missing), `UnloadedTarget` (a link or a directory is named `x.md`), `DuplicateEntry` and
`linked` (no `OrphanFile`). `EscapingLink` stays link-only, since no accepted token can escape.
`./gone.md` normalizes to `gone.md`, so it collides with a link to `gone.md` as a duplicate.
`DanglingEntry`, `UnloadedTarget` and `EscapingLink` report the target as written (`./gone.md`), as
they do for a link; a duplicate reports the normalized name, as it does for links today.

Callers:

- `check`, `tracked_targets` and `scan_index` read `references(line)` where they read
  `link_targets(line)`.
- `save` takes the first reference whose `normalized_target(target)` equals its file ignoring case
  and rewrites it:
  - `Link { text, dest }` — exactly today's splice: the topic as the text and the generated file as
    the destination, the line keeping its place (`LineState::Updated(line)`, or `Unchanged` when the
    line already reads that way).
  - `Token { span }` — the span replaced with `[topic](file)`, so
    ``- `commands.md` — build and test`` becomes `- [Commands](commands.md) — build and test`: the
    entry is normalized in place, its description kept, and `Updated(line)` reported. A token match
    is always `Updated`, since `[topic](file)` never equals the token it replaces.

### Wording

A finding now covers both styles, so the messages stop saying "links to" where a hand-written token
can raise them (`doctor_report::memory_finding`):

- `DanglingEntry`: `line {line} refers to {target}, which does not exist`
- `UnloadedTarget`: `line {line} refers to {target}, which is a link and is never loaded` /
  `…, which is not a topic file in the store`
- `OrphanFile`: `no index line within the prompt cap refers to this file`
- `DuplicateEntry`: `lines {n} all refer to {target}`

`EscapingLink` keeps "links to", the only way to raise it. `doctor_cmd::fixed_row` and
`audit_parts` say `removed index line {line} (named {targets})`: a removed hand-written line named
its file rather than linking it. The repair's skip reason for an orphan a later line already
references becomes `a line beyond the prompt cap already names it`.

### What does not change

The finding set, the levels, the cure table (a dangling line is removed whole, a duplicate keeps its
first line, an orphan gets a link line appended), the audit record shape, and the confirmation. An
appended line is still one `save` could have written. The system prompt's `SAVING_GUIDE` still asks
for a link per topic; it need not change, since a hand-written line now counts as that link.

## Implementation Steps

1. `rust/fontaine-sdk/src/core/memory.rs`: add `Reference`, `ReferenceKind`, `token_target` and
   `references`; delete `link_targets` and `matching_link_spans`; point `check`, `tracked_targets`,
   `scan_index` and `save` at `references`; reword the skip reason above. Update the doc comments
   that say "link" where a reference now means either style (`MemoryFinding` variants,
   `classify_target`, `check`, `Edit::Remove.targets`, `LineState`, `tracked_targets`, `save`,
   `scan_index`, `normalized_target`); and the existing
   `an_orphan_a_line_beyond_the_cap_links_is_skipped` (`:2334`), which pins the reworded skip
   reason. Unit tests below.
2. `rust/fontaine-sdk/src/core/doctor_report.rs`: reword all five format strings (four findings)
   above.
3. `rust/fontaine/src/doctor_cmd.rs`: `fixed_row` and `audit_parts` say `(named …)`, and the unit
   test that asserts the removed-line row and its audit explanation follows.
4. `rust/fontaine/tests/doctor_cmd.rs`: the three assertions on `line N links to gone.md` become
   `refers to`; add the integration tests below.
5. `tasks/fontaine_harness_plan.md` `## Decisions`, `### Core`, at the end of the subsection: one
   dated line — an index line names a store file either as a Markdown link or as a hand-written
   `name.md` token that is a single store file name, and doctor, `--fix` and `memory::save` read both
   as that file's reference; a path with a directory part, a URL or `..` is not an entry.
6. Docs and changelog (below): `docs/memory.md`, `docs/tools.md`, `docs/doctor.md`,
   `CHANGELOG.md`.

## Files to Modify

- `rust/fontaine-sdk/src/core/memory.rs` — the reference reader, `save`'s rewrite, unit tests.
- `rust/fontaine-sdk/src/core/doctor_report.rs` — finding wording.
- `rust/fontaine/src/doctor_cmd.rs` — fixed-row and audit wording.
- `rust/fontaine/tests/doctor_cmd.rs` — integration tests.
- `tasks/fontaine_harness_plan.md` — one Decision line.
- `docs/memory.md`, `docs/tools.md`, `docs/doctor.md`, `CHANGELOG.md`.

## Trade-offs

- **Read hand-written names as references (the issue's option 1) rather than add an
  `UnlinkedReference` finding (its option 2).** One rule for every reader means a hand-written
  dangling line is the `DanglingEntry` doctor already cures, and a two-style duplicate is the
  `DuplicateEntry` `--fix` already collapses, with no new finding, edit kind or cure row. Option 2
  would warn on every correct hand-written line until `--fix` rewrote it.
- **A token must be one store file name.** A description that mentions `docs/guide.md`,
  `../README.md` or a URL is prose, not an entry; only a bare name like `README.md` is read as a
  reference, the same rule a link gets for its single-component target. The cost is that a
  hand-written `../x.md` is not an `EscapingLink`; the benefit is that no description naming a path
  with a directory part, a `..` or a URL turns doctor red. A bare repository file name mentioned in
  prose is read as a reference — dangling unless the store holds that file.
- **A token anywhere on the line counts.** A line such as
  ``- [build](build.md) — `build.md` holds the commands`` is a within-line duplicate, report-only,
  exactly as two links on one line already are: a reference is read wherever it sits on the line, as
  `save` already reads links. A description that names another topic file — line 1
  ``- [tests](tests.md) — see `build.md` for commands`` beside line 2
  `- [build](build.md) — builds` — makes that file a cross-line `DuplicateEntry` whose cure removes
  the later line, which may be the file's real entry rather than a report-only duplicate.

## Decisions

- 2026-12-30: A hand-written token counts wherever it sits on an index line, so naming another topic
  file in a description makes that file a cross-line `DuplicateEntry` whose `--fix` cure removes the
  later line, even when that line is the file's real entry; accepted.

## Documentation

- `docs/memory.md`: `## The store`'s "one line per topic file, linking to it" gains that a
  hand-written `name.md` line is that file's line too and that the `memory` tool rewrites it as a
  link when it next saves the topic; `## The memory tool`'s "replacing the line's link text in
  place" covers the token; `## Integrity checks` states the rule (a link, or a hand-written token
  that is a single store file name; a path with a directory part, a URL or `..` is not an entry; a
  link inside an inline code span is not a link), its table rows say "refers to", and its
  "ignores links inside fenced code blocks and `http(s)` links" names a hand-written token inside a
  fence too; `## Curing`'s two tables, its report-only row "Two links to one file within a single
  line" (which now also covers a link and a token on one line), its "linked a live topic" sentence
  and its beyond-the-cap sentence follow the new wording, and `## Curing` states that naming another
  topic file in a description makes that file a cross-line duplicate whose cure removes the later
  line.
- `docs/tools.md` `## Memory`: the sentence saying the tool keeps the index line "replacing the
  line's link text in place when the topic already has one or appending an index line that links
  the topic file when it does not" covers a hand-written `name.md` line being normalized into a
  link in place.
- `docs/doctor.md`: the `--fix` cure table, the report-only paragraph and the skip-reason sentence
  say "refers to" / "names" and name the hand-written style, and state that naming another topic
  file in a description makes that file a cross-line duplicate whose cure removes the later line.
- `CHANGELOG.md` `## [Unreleased]` `### Fixed`: one entry — doctor and `doctor --fix` read a
  hand-written `name.md` index entry as a reference, so a dangling or duplicated hand-written entry
  is reported and cured, and the `memory` tool rewrites a hand-written line as a link instead of
  appending a second line for the same file.

## Testing Strategy

Unit tests in `core/memory.rs`, in the existing `mod tests`, over temp stores:

- `references`: a link keeps the parse and spans the existing save tests pin — the existing
  `link_extraction_handles_titles_angles_and_several_per_line` becomes a `references` test keeping
  its two link targets plus the `x.md` token reference the bare-token rule now yields from its
  leftover ` text](x.md)`; `` `gone.md` ``, `gone.md`,
  `` `./gone.md` `` and `` `Gone.MD` `` are references to that text; a link's destination is not read
  twice and its text is not read as a token; `` `cp a.md b.md` ``, `` `docs/guide.md` ``,
  `../README.md`, `https://x/a.md`, `.md`, `..md`, `notes.txt` and `foo.mdbar` are not references; a
  link inside an inline code span is not a reference; an unterminated backtick run is literal text
  and the scan continues past it; two tokens on one line are two references.
- `check`: ``- `gone.md` — a topic`` yields `[DanglingEntry { line: 1, target: "gone.md" }]`; a bare
  `- gone.md — a topic` the same; a hand-written line and a link line for one file yield
  `DuplicateEntry { lines: [1, 2] }`; a hand-written mention of an existing store file yields no
  findings (no `OrphanFile`); a hand-written mention of a store link (unix) yields
  `UnloadedTarget { is_link: true }`; a hand-written token inside a fenced block is ignored.
- `save`: a topic whose only index line is hand-written is rewritten in place to
  `- [Topic](topic.md)`, `Updated(1)`, with no second line and `check` returning `[]`; the same for a
  bare token, for a token on a later line (its own line number reported), and for a token whose name
  differs in case (its destination rewritten to the generated file); a token inside a fenced block is
  left alone and a link line is appended.
- `plan_repair`: a hand-written dangling line yields `Edit::Remove` with the line's exact text and
  `targets == ["gone.md"]`; a hand-written line and a link line for one file remove the later line
  and keep the hand-written first; an orphan named only by a hand-written line yields no `Edit::Link`;
  an orphan named only by a hand-written line beyond the prompt cap is skipped with the
  beyond-the-cap reason (`scan_index`).

Unit tests in `doctor_report.rs` and `doctor_cmd.rs`: the five reworded format strings — a wording
assertion for each of the four findings and both `UnloadedTarget` forms, in the existing
`memory_findings_map_to_levels` — and the `(named …)` removed-line row and its audit explanation.

Integration tests in `rust/fontaine/tests/doctor_cmd.rs` (the sandbox's stdin is a pipe):

- `doctor` on a store whose `MEMORY.md` holds ``- `gone.md` — a topic`` exits 1 and prints
  `line 1 refers to gone.md, which does not exist`, never `the index and the topic files agree`;
- `doctor --fix` on that store refuses without a terminal, exits 1, prints the refusal
  (`without a terminal to confirm on`) on stderr and `line 1 refers to gone.md, which does not
  exist` on stdout, and leaves every store file byte-identical with no audit record;

Manual verification is not needed: every behavior above is reached by a unit test or through the
`doctor` binary in the sandbox.

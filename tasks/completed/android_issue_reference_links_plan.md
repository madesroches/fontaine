# Android Issue Reference Links Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1107

## Overview

A GitHub issue or PR reference in the Android app's transcript — `#1106` or `acme/proj#1106` — is
plain text today, while in the host terminal the same reference opens
`https://github.com/<owner>/<repo>/issues/<n>`. This plan makes those references tappable in the
phone: the shared scanner already finds them, the phone resolves `owner/repo#123` itself and a bare
`#123` against the project's GitHub repository, and the host sends that repository (`owner/repo`)
with the session snapshot it already builds from the same `origin` lookup the terminal's own links
use.

## Current State

- **Shared scanner** (`rust/fontaine-remote/src/hyperlink.rs`): `scan(text, kinds)` returns
  `(range, Ref)` for `Ref::Url(String)`, `Ref::Issue { repo: Option<(String, String)>, number }` and
  `Ref::Path(String)` (:8-95). `Kinds::ISSUE` already detects a bare `#123` at a word start (1–9
  digits, `#0` refused) and `owner/repo#123` (`issues`, :200). `Kinds::PROSE` is `URL | ISSUE | PATH`
  ("Assistant prose"); `Kinds::OUTPUT` is `URL | PATH` ("Tool and shell output: issue references
  there are rarely issues").
- **Host terminal** (`rust/fontaine-tui/src/hyperlink.rs`): `Links` resolves `Ref::Issue` in
  `target` (:161-167) to `https://github.com/{owner}/{name}/issues/{number}` from `repo` when the
  reference carries one, else from its `github: Option<(String, String)>` field — `git_origin(root)`
  through `project_env::discover::github_slug` in `set_context` (:119-130), where `root` is the
  session's primary root (`App::set_link_root`, `rust/fontaine-tui/src/app.rs:1033`).
- **Host snapshot** (`rust/fontaine-remote/src/mirror.rs`): `Snapshot { entries, agent_entries,
  status, dialog }` (:447) — the whole state a device receives when it attaches. The host builds it
  in `MirrorTracker::snapshot` (`rust/fontaine-tui/src/remote/event.rs:376`) after `diff(&app)`
  (`rust/fontaine-tui/src/ui/remote.rs:1010-1016`); it carries no GitHub repository.
- **Android transcript** (`rust/fontaine-android/src/select.rs`): `links_in` (:70-80) keeps only
  `Ref::Url` whose `web_url` succeeds and drops every other `Ref`. `blocks` (:174) scans an
  assistant paragraph with `Kinds::URL | Kinds::MARKDOWN` (:104), an assistant fence with
  `Kinds::URL | Kinds::WHOLE` (:116) and every other part with `Kinds::URL` — `Kinds::ISSUE` is
  never requested.
- **Android session model** (`rust/fontaine-android/src/mirror.rs`): `Mirror` (:46) keeps what the
  host's `ClientEvent::Snapshot` and events said; `Mirror::view` (:513) hands the UI a `View<'a>`
  (`rust/fontaine-android/src/app.rs:240`). `ui/session.rs:42` calls
  `select::blocks(view.entries, …, &view.tails)` and draws the `LinkBox`es the scan produced;
  `live.rs:53` calls `select::blocks` for a `job_output` tail.
- **Tap path** (shipped by #1098): `Tap::OpenLink` → `Input::tap` validates through `web_url` →
  `Effect::OpenUrl` → `jni_bridge::open_url`. Nothing there needs to change for a GitHub URL.
- **Docs**: `docs/android.md` (:203-208) states that "issue references and host file paths stay
  plain".

## Design

### One URL builder for issue references

`fontaine-remote/src/hyperlink.rs` gains:

```rust
/// The URL an issue reference opens, for a PR number too: GitHub redirects `issues/<n>`.
pub fn issue_url(owner: &str, name: &str, number: u64) -> String {
    format!("https://github.com/{owner}/{name}/issues/{number}")
}
```

`Links::target` in `fontaine-tui/src/hyperlink.rs` calls it instead of formatting its own string,
so the host and the phone cannot drift.

### The snapshot carries the project's repository

`fontaine_remote::mirror::Snapshot` gains one field:

```rust
/// The project's GitHub repository as `owner/repo`, when its `origin` remote is on github.com;
/// `None` from a host without one or an older host.
pub github: Option<String>,
```

The struct already has `#[serde(default)]`, so a snapshot from an older host decodes with `None`
and an older device ignores the new key. `apply_snapshot` destructures `Snapshot`; it ignores the
field (`github: _`) because it is session context, not transcript state.

`MirrorTracker` (`fontaine-tui/src/remote/event.rs`) gains `github: Option<(String, String)>`,
set from the terminal's own `Links` at the start of `diff(&mut self, app: &App)` when it differs
from what was last seen, and `snapshot()` emits `owner/name` from it. The terminal's `Links` gets
one accessor for that:

```rust
/// The project's GitHub repository `(owner, name)`, when the session's root has a github.com
/// `origin`.
pub(crate) fn github(&self) -> Option<(&str, &str)>
```

The value is therefore the same one the host's own transcript resolves `#82` against, read once
per root by the existing `set_context` and never re-read per frame. `publish_remote` runs `diff`
before it builds a requested snapshot, and `Ui::draw` calls `set_link_root` before
`publish_remote`, so a device that attaches always gets the current repository.

### The phone resolves issue references

`fontaine-android/src/select.rs`:

- `links_in(text, kinds, github: Option<(&str, &str)>)` maps every scanned `Ref`:

  | `Ref` | result |
  |---|---|
  | `Ref::Url(url)` | `web_url(&url)` |
  | `Ref::Issue { repo, number }` | `issue_url(owner, name, number)` from `repo`, else from `github`; plain text when neither is set |
  | `Ref::Path(_)` | dropped |

  The range a `Link` carries is the whole reference text the scanner reported.
- `part`, `assistant_blocks` and `blocks` take the `github` pair and pass it down. `blocks`'s
  signature becomes `blocks(entries, expanded, tails, github)`; the only callers are
  `ui/session.rs` (passes `view.github`), `live.rs` (a subagent's `job_output` tail: passes `None`)
  and the tests.
- Which parts ask the scanner for issues:

  | part | kinds |
  |---|---|
  | assistant paragraph | `Kinds::URL \| Kinds::MARKDOWN \| Kinds::ISSUE` |
  | assistant fence | `Kinds::URL \| Kinds::WHOLE` |
  | `Entry::User` | `Kinds::URL \| Kinds::ISSUE` |
  | `Entry::Notice` headline | `Kinds::URL \| Kinds::ISSUE` |
  | error, attachment, tool header/args/reason/output/tail, shell command/output, reasoning | `Kinds::URL` |

  Prose gets issues; code fences, tool calls and shell lines do not, matching the scanner's
  `PROSE`/`OUTPUT` split; the phone additionally links issue references in user messages and
  notices, where the host terminal links nothing in user messages and only URLs in notices.

### The phone keeps the repository

- `fontaine-android/src/mirror.rs`: `Mirror` gains `github: Option<String>`, assigned from
  `snapshot.github` in `on_client_event`'s `ClientEvent::Snapshot` arm before `apply_snapshot`
  consumes the snapshot — every snapshot replaces it, so a host without an origin clears it. Events
  leave it alone.
- `View<'a>` (`rust/fontaine-android/src/app.rs`) gains `pub github: Option<(&'a str, &'a str)>`,
  filled by `Mirror::view` from `self.github.split_once('/')` with both sides non-empty. A snapshot
  value without a `/` or with an empty side resolves no bare reference; `owner/repo#123` still
  resolves, since it needs nothing from the host.

## Implementation Steps

1. `rust/fontaine-remote/src/hyperlink.rs`: add `issue_url` with a unit test.
2. `rust/fontaine-remote/src/mirror.rs`: `Snapshot.github`; `apply_snapshot` ignores it; tests in
   the module (a snapshot with `"github": "acme/proj"` parses, one without parses as `None`, and
   the field is serialized); the exhaustive `Snapshot` literal in the `fontaine-tui` test
   `a_snapshot_replaces_the_state_and_asks_for_a_full_redraw`
   (`rust/fontaine-tui/src/remote/client_ui.rs`) and in the module's own test
   `a_snapshot_replaces_everything_and_drops_agents_it_lacks` gain `github: None`.
3. `rust/fontaine-tui/src/hyperlink.rs`: `Links::github()`, and `Links::target` builds the issue
   URL with `issue_url`. Existing tests stay green.
4. `rust/fontaine-tui/src/remote/event.rs`: `MirrorTracker.github`, updated in `diff`, emitted by
   `snapshot`; tests that `tracker.snapshot().github` follows `host.links` (configure it directly
   with `app.links.configure(Path::new("/w"), Some(("o", "r")))`, as the `hyperlink` tests do).
5. `rust/fontaine-android/src/select.rs`: `links_in` and the `github` parameter through `part`,
   `assistant_blocks` and `blocks`; the kinds table above; the two existing tests that assert issue
   references stay plain (`other_parts_link_bare_urls_and_leave_issue_refs_and_paths_plain`,
   `issue_references_paths_and_other_schemes_stay_plain`) and the module's `blocks` test helper are
   updated with the new signature and behaviour; new tests beside the link tests.
6. `rust/fontaine-android/src/mirror.rs`: `Mirror.github` from the snapshot; `View.github` with the
   split and the non-empty check; `Mirror::view` fills it.
7. `rust/fontaine-android/src/app.rs`: `View.github` field and doc.
8. `rust/fontaine-android/src/ui/session.rs` and `rust/fontaine-android/src/live.rs`: the two
   `select::blocks` call sites; `rust/fontaine-android/src/ui/tests.rs` fixes its direct call.
9. Tests: `rust/fontaine-android/src/mirror/tests.rs` and `ui/tests.rs` as under Testing Strategy.
10. Docs: `docs/android.md` transcript section; `docs/remote.md` "What a device sees"; `CHANGELOG.md`
    through the `pr` step.

## Files to Modify

- `rust/fontaine-remote/src/hyperlink.rs`
- `rust/fontaine-remote/src/mirror.rs`
- `rust/fontaine-tui/src/hyperlink.rs`
- `rust/fontaine-tui/src/remote/event.rs`
- `rust/fontaine-tui/src/remote/client_ui.rs`
- `rust/fontaine-android/src/select.rs`
- `rust/fontaine-android/src/mirror.rs`
- `rust/fontaine-android/src/mirror/tests.rs`
- `rust/fontaine-android/src/app.rs`
- `rust/fontaine-android/src/ui/session.rs`
- `rust/fontaine-android/src/ui/tests.rs`
- `rust/fontaine-android/src/live.rs`
- `docs/android.md`
- `docs/remote.md`
- `CHANGELOG.md` (through the `pr` step)

## Trade-offs

- **The repository in the snapshot** vs **in `Status`**: the status is republished as a diffed
  event and is where `cwd` lives, but the repository is session context like the transcript a
  device receives whole on attach, and it changes at most when the session's root changes — the
  host's own `Links` reads it once per root. Every device gets a snapshot when it attaches, so the
  phone has it from its first frame.
- **Carry `owner/repo` on the wire** vs **let the host send rendered URLs**: the phone already
  resolves `owner/repo#123` by itself, and sending the slug keeps the wire value small and the URL
  formatting in one shared `issue_url`.
- **Issue references in prose only** vs **in every part**: tool and shell output holds `#123` for
  colours, `#` comments and line counts far more often than issues; this is what the scanner's
  `PROSE`/`OUTPUT` split and the host terminal already assume. Raw markdown is scanned as text (the
  app has no markdown parser), so an issue reference inside an inline code span links like one in
  prose, as a URL there already does on the phone.
- **Validating the host's slug** vs **using whatever arrives**: the phone turns the value into a
  URL it opens, so a value without a `/` or with an empty side is rejected and the reference stays
  plain; `owner/repo#123` needs no host value and is unaffected.
- **The attached terminal's links** stay as they are: the attach client's `Links` has no context at
  all (the attach loop only sets its `enabled` flag), so bare `#N` and file paths already stay
  plain there and only `owner/repo#123` resolves; this change is phone-only, and the snapshot
  field now makes feeding the attached terminal the host's repository a later one-line change.

## Decisions

## Documentation

- `docs/android.md`, transcript section (:203-208): GitHub issue and PR references in prose —
  assistant text, user messages and notices — are drawn as links: `owner/repo#123` opens
  `https://github.com/owner/repo/issues/123` and a bare `#123` opens the project's repository when
  the host reports one from its `origin` remote, staying plain text otherwise; references in tool
  and shell output stay plain.
- `docs/remote.md`, "What a device sees and can do": the session snapshot carries the project's
  GitHub repository (`owner/repo`) when its `origin` remote is on github.com, so a device can
  resolve a bare `#123` in prose.

## Testing Strategy

All the logic is reachable with constructed inputs, so unit tests cover it:

- `fontaine-remote/src/hyperlink.rs`: `issue_url("acme", "proj", 7)` is
  `https://github.com/acme/proj/issues/7`.
- `fontaine-remote/src/mirror.rs`: a snapshot JSON with `"github": "acme/proj"` parses to
  `Some("acme/proj")`; one without the key parses to `None`.
- `fontaine-tui/src/remote/event.rs`: after `host.links.configure(dir, Some(("o", "r")))` and
  `tracker.diff(&host)`, `tracker.snapshot().github` is `Some("o/r")`; a changed pair updates it; an
  app with no repository yields `None`.
- `fontaine-android/src/select.rs`:
  - `owner/repo#123` in an assistant paragraph is a `Link` over the whole token to
    `https://github.com/owner/repo/issues/123` with no GitHub context;
  - a bare `#123` in an assistant paragraph, a user message and a notice is a link to
    `https://github.com/acme/proj/issues/123` with the context `Some(("acme", "proj"))` and stays
    plain without it;
  - `#123` in a tool's summary, args, failure reason, output and tail, in an assistant fence, in a
    shell command and its output and in a reasoning card stays plain (with the context set);
  - `#ff0000`, `a#1`, `#0` and `#1234567890` stay plain in assistant prose;
  - a markdown link `[#123](https://a.io/x)` is one link to `https://a.io/x`;
  - `copy` is unchanged, and the link text (`part.text[link.range]`) is the `#123` or
    `owner/repo#123` reference.
- `fontaine-android/src/mirror/tests.rs`: a snapshot with `"github": "acme/proj"` makes
  `app.view().github` `Some(("acme", "proj"))`; a later snapshot without it clears it; a value
  without a `/` or with an empty side yields `None`.
- `fontaine-android/src/ui/tests.rs`: an assistant paragraph with `#1106` under a snapshot naming
  `acme/proj` records one `LinkBox` whose url is `https://github.com/acme/proj/issues/1106`, and a
  press on its centre yields `[Tap::OpenLink("https://github.com/acme/proj/issues/1106")]`; the
  same transcript without the slug records no `LinkBox`.
- `cargo test -p fontaine-remote -p fontaine-tui -p fontaine-android` covers the rest; clippy and
  fmt on the touched crates.

## Open Questions

None.

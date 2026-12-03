# Android Slash Autocomplete Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/822

## Overview

In the Android remote-control app, typing `/` in the prompt field should open command completion
the way the TUI's `/` menu does. Suggestions appear above the field while the line is still a
bare `/name` prefix. Each one is a built-in device command or a skill the host names. A tap puts
`line(..)` in the field. The filtering lives in the portable part of `fontaine-android`, so it
is unit-tested on every OS, and the Android layer only draws it. Skills are not on the wire today,
so the host's mirrored `Status` gains an optional skill list.

## Current State

- `rust/fontaine-android/src/commands.rs` defines `DeviceCommand { name, hint }`,
  `DEVICE_COMMANDS` (10 built-ins) and `line_for(&DeviceCommand)`. `line_for` appends a trailing
  space when the hint is non-empty, so the cursor waits for the argument. A test in
  `fontaine-tui/src/remote/event.rs`
  (`the_device_command_picker_is_exactly_the_hosts_device_list`) pins the list to the host's.
- `rust/fontaine-android/src/ui.rs`:
  - `command_list` (≈ line 1814) draws the drawer's Commands picker.
  - A tap pushes `Tap::InsertCommand(line_for(command))`.
  - The picker is gated on `view.commands_allowed`, which is `self.viewing.is_none()` in
    `app.rs:740`.
- `composer` (≈ line 2094) draws the prompt field and the Send button in a fitted window hung from
  the safe area's bottom. Its measured height (`state.composer_h`) feeds `chrome_rects`, and the
  docked dialog sits on `rects.composer.y`.
- `rust/fontaine-android/src/android/mod.rs:768` handles `Tap::InsertCommand(line)`: it calls
  `field.replace_all(&line)` (cursor at the end), `ime.note_wholesale()`, `chrome.compose()` and
  shows the keyboard. A new suggestion tap reuses this path unchanged.
- `App::send_prompt` (`app.rs:298`) refuses a slash line locally in a subagent view (`MAIN_ONLY`).
- `Field` (`field.rs`) exposes `as_str()` and `cursor()` (byte offset).
- Skills:
  - The host knows the user-invocable skills: `AgentRuntime::slash_skills()` returns
    `(name, argument_hint, description)`.
  - `RemoteSurface::set_skills` gets only the names, to accept `Queued::Skill`.
  - The TUI builds `skill_menu(..)` rows in `refresh_menu_with`
    (`fontaine-tui/src/ui/commands/plugin.rs:68`). That function drops skills a built-in shadows.
  - Nothing sends skills to a device. The host's mirrored
    `Status` (`fontaine-tui/src/remote/event.rs:172`, built by `Status::of(&App)`) has no skill
    field. The Android `model::Status` (`fontaine-android/src/model.rs:171`) is
    `#[serde(default)]`, so a missing field reads as empty and an unknown field is ignored.
- The TUI's own `/` menu (`fontaine-tui/src/app.rs:2100 slash_menu`, `commands.rs:662 match_menu`)
  matches exact first, then prefix, then substring, case-insensitively.

## Design

### Wire: skills in the mirrored status

- Host `Status` (`fontaine-tui/src/remote/event.rs`) gains
  `#[serde(default)] pub skills: Vec<SkillSummary>`, with
  `pub(crate) struct SkillSummary { name: String, hint: String }`, re-exported from
  `remote/mod.rs` next to `AgentSummary` (the module `event.rs` is private, so a `pub` item exposing
  it would trip `private_interfaces`). The hint is empty when the skill has no
  `argument_hint`.
- `Status::of` fills it from a new `pub(crate) App::device_skills: Vec<SkillSummary>`.
- `refresh_menu_with` sets `device_skills` from the same `skill_rows` it adds to the menu, so a
  skill a built-in shadows is never offered, matching the TUI menu.
- Older devices ignore the field. Older hosts send none, and the device then offers built-ins
  only.
- Description is not sent. The picker shows only name and hint, so a description would be dead
  bytes on every status frame.
- Host `SkillSummary` derives `Clone, Debug, PartialEq, Serialize, Deserialize`.
- Android `model::Status` gains `pub skills: Vec<SkillSummary>`. The device `SkillSummary` derives
  `Clone, Debug, Default, PartialEq, Eq, Deserialize` with `#[serde(default)]`.

### Portable: one entry list, one matcher (`commands.rs`)

```rust
/// A command or skill the device can offer: built-ins borrow from DEVICE_COMMANDS, skills from
/// the host's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> { pub name: &'a str, pub hint: &'a str }

/// The built-ins in picker order, then the host's skills by name. A skill named like a built-in
/// is dropped (the host already drops them; this keeps the list unique against an odd host).
pub fn device_entries(skills: &[SkillSummary]) -> Vec<Entry<'_>>;

/// `/name`, plus a space when the entry takes an argument.
pub fn line(entry: &Entry<'_>) -> String;

/// The entries the field could be completing: only while the whole text is `/` followed by
/// non-blank chars and the cursor sits after the `/`. The query is the whole text after the `/`,
/// wherever the cursor is (as the TUI's `complete::token_at` does). Case-insensitive prefix match, exact
/// match first, otherwise in `entries` order. Empty otherwise.
pub fn suggestions<'a>(text: &str, cursor: usize, entries: &[Entry<'a>]) -> Vec<Entry<'a>>;
```

The rules follow the issue's text:
- Text not starting with `/`, an empty field, any whitespace in the text ("after a space"), or
  cursor 0 → no suggestions.
- `/` alone → every entry.
- Prefix only, not the TUI's substring tier. The issue asks for "the prefix typed so far", and on a
  phone a short, predictable list beats recall.

`app.rs` and `ui.rs` name the new type `commands::Entry` (qualified), keeping their existing
`model::Entry` import unchanged.

`app.rs` adds `View::suggestions(&self, field_text, cursor) -> Vec<Entry<'_>>`. It returns empty
when `!self.commands_allowed` (a subagent view) or off the session screen. Otherwise it returns
`commands::suggestions(text, cursor, &commands::device_entries(self.skills))`. `View` gains
`skills: &'a [SkillSummary]`, taken from the status (empty without one).

### Android layer (`ui.rs`)

- `composer` draws the suggestions inside its own window, above the field, before
  `field_frame`. Each one is a full-width `styled_button` labelled `/name hint##sug-name`; a tap
  pushes `Tap::InsertCommand(line(&entry))`. A shared label helper in `ui.rs`, with the
  empty-hint branch `command_list` already has (no trailing space), builds the label for both the
  picker and the suggestions.
- At most `MAX_SUGGESTIONS = 6` rows, and fewer when the room is short. The composer window is
  fitted to at most `safe.h * 0.5` (`place_fitted` in `composer`, the `composer_h` clamp in
  `chrome_rects`), and a row is ~54dp with the app style, so six rows could push the field and Send
  out of it. A pure `suggestion_rows(room_h, row_h, wanted, max) -> usize` in `layout.rs` gives the
  count: `room_h` is `safe.h * 0.5` minus the field row and the window padding, `wanted` the match
  count, `max` is `MAX_SUGGESTIONS`; zero when not even one row fits. The rest are reachable by
  typing more.
- Because the rows sit inside the composer window, `composer_h` grows with them (within the clamp).
  The dock, which sits on `rects.composer.y`, and the transcript inset then move up through the
  existing path, and nothing overlaps a docked dialog.
- `command_list` (the drawer picker) iterates `device_entries(view.skills)` instead of
  `DEVICE_COMMANDS`. The issue says the suggestions are "the same entries the picker shows", so
  the picker lists the skills too.
- No new `Tap`, and no change in `android/mod.rs`. `InsertCommand` already replaces the field,
  puts the cursor at the end and keeps the composer open. After `/btw ` the text holds a space,
  so the suggestions close by rule.
- Sending clears the field, which closes them too.

## Implementation Steps

1. **Host status** (`fontaine-tui`):
   - Add `SkillSummary` and `Status::skills` (`#[serde(default)]`) in `remote/event.rs`, and fill
     it in `Status::of`.
   - Re-export `SkillSummary` from `remote/mod.rs` next to `AgentSummary`.
   - Add `pub(crate) device_skills: Vec<SkillSummary>` to `App` (`app.rs`, default empty).
   - Add a pure `pub(crate) skill_summaries(&[MenuEntry]) -> Vec<SkillSummary>` next to `skill_menu` in
     `commands.rs` (name plus hint or `""`), and call it in `refresh_menu_with`
     (`ui/commands/plugin.rs`) on the same `skill_rows` to set `device_skills`.
   - Update the explicit `Status { .. }` literal in `remote/client_ui.rs` tests.
2. **Device model** (`fontaine-android/src/model.rs`): add `SkillSummary` and `Status::skills`.
3. **Matcher** (`fontaine-android/src/commands.rs`):
   - Add `Entry`, `device_entries`, `line` and `suggestions`.
   - Move the test `a_command_with_an_argument_waits_for_it` onto `line`.
   - Update the module doc: the list now also feeds the field's completion.
4. **View** (`fontaine-android/src/app.rs`): add `View::skills` and `View::suggestions`.
5. **UI** (`fontaine-android/src/ui.rs`):
   - Draw suggestions at the top of `composer`, capped at `MAX_SUGGESTIONS` and by
     `layout::suggestion_rows`.
   - Add `suggestion_rows` to `layout.rs`.
   - Switch `command_list` to `device_entries(view.skills)` and `line`, passing `view` in; remove
     `line_for` from `commands.rs` and change the `ui.rs` import.
6. **Docs**: see Documentation.

## Files to Modify

- `rust/fontaine-tui/src/remote/event.rs`
- `rust/fontaine-tui/src/remote/mod.rs`
- `rust/fontaine-tui/src/app.rs`
- `rust/fontaine-tui/src/ui/commands/plugin.rs`
- `rust/fontaine-tui/src/commands.rs`
- `rust/fontaine-tui/src/remote/client_ui.rs` (test literal only)
- `rust/fontaine-android/src/model.rs`
- `rust/fontaine-android/src/commands.rs`
- `rust/fontaine-android/src/app.rs`
- `rust/fontaine-android/src/ui.rs`
- `rust/fontaine-android/src/layout.rs`
- `docs/android.md`, `docs/remote.md`
- `CHANGELOG.md`

## Trade-offs

- **Suggestions inside the composer window vs. a separate floating window.** A separate window
  would need its own anchor above both the composer and a docked dialog, plus a measured height fed
  back into `chrome_rects`. Inside the composer, the existing `composer_h` path does all of that.
- **Sending skills in `Status` vs. a new `RemoteEvent::Skills`.** `Status` already carries per-host
  lists (`modes`), is diffed and resent on change, and is in the snapshot a late joiner gets. A new
  event kind would need its own snapshot plumbing for no gain.
- **Reuse `Tap::InsertCommand` vs. a new `Tap::Suggestion`.** The effect is identical, so a new
  variant would duplicate the handler.

## Decisions

- AFK: the new portable type keeps the name `commands::Entry`, always written qualified in `app.rs`
  and `ui.rs`, rather than being renamed; it is the smaller change and leaves `model::Entry` alone.
- AFK: suggestion rows are capped by the room left in the composer (`layout::suggestion_rows`), not
  by a smaller fixed count, so the field and Send stay visible on any screen height.

## Documentation

- `docs/android.md`:
  - In the **composer** bullet: typing `/` lists the matching commands and skills above the field,
    and a tap fills the line. No list in a subagent view.
  - In the **Commands** tile text: it lists the host's skills too.
- `docs/remote.md`: under "The Android app", say the status carries the host's user-invocable
  skill names and argument hints, so a device can offer them.
- `CHANGELOG.md`: an `[Unreleased]` `### Added` entry for #822.

## Testing Strategy

All logic is unit-tested; the ImGui harness covers the drawing and the tap.

- `commands.rs`:
  - `suggestions`:
    - `/` lists everything.
    - `/co` gives compact, context and cost in order.
    - `/co|st` (cursor after `co`) gives cost: the query is the whole text after the `/`.
    - `/COST` is case-insensitive.
    - Exact-first, on a hand-built entry list where the exact match follows a longer prefix match
      (`[costly, cost]` with `/cost` gives `cost` first).
    - None for `""`, `hello`, `/btw x`, `/co ` or cursor 0.
    - A non-matching prefix gives an empty list.
    - Multi-byte text never panics.
  - `device_entries`:
    - Built-ins first, then skills by name.
    - A skill named like a built-in is dropped.
  - `line` adds a space only with a hint, for skills too.
- `app.rs`:
  - `View::suggestions` is empty in a subagent view and lists entries on main.
  - Skills from a status event reach `View::skills`.
- `model.rs`: a status JSON without `skills` parses to empty, and one with skills parses them.
- `fontaine-tui` `remote/event.rs`:
  - `Status::of` carries `App::device_skills`.
  - The existing `the_android_mirror_decodes_what_the_host_publishes` test sets `device_skills` on
    the host app and asserts the decoded `fontaine_android::model` status's `skills` (name and
    hint), pinning the cross-crate field names.
  - An old status without `skills` still deserializes.
- `fontaine-tui` `commands.rs`: `skill_summaries` maps the hint (`None` → `""`). Shadowing is
  already pinned by the existing `skill_menu` test.
- `layout.rs`: `suggestion_rows` caps at `max` and at `wanted`, shrinks with `room_h`, and is zero
  when no row fits.
- `ui.rs` harness:
  - At a short display with suggestions showing, the `prompt` field and `Send` are still drawn
    inside the composer.
  - In `Chrome::Composing` with field `/co`, `sug-cost` is drawn, and tapping it yields
    `Tap::InsertCommand("/cost")`.
  - With field `/btw x`, no `sug-*` control is drawn.
  - In a subagent view, none is drawn.
  - The existing picker test stays green.
- The existing `the_device_command_picker_is_exactly_the_hosts_device_list` test still pins the
  built-ins.

## Manual Verification

On a phone attached to a host with at least one user-invocable skill:
1. Open the composer and type `/`. Expected: the list shows above the field, starting with the
   first built-ins. Then type the skill's name prefix. Expected: the skill appears.
2. Clear the field and type `/co`. Expected: compact, context and cost. Tap `/compact [focus]`. Expected: the field
   reads `/compact ` and the list is gone.

This is not automated because keyboard and IME interplay on a real device is outside the
host-test harness. A breakage would be obvious on first use.

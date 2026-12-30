# Android Transcript Tappable Links Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1098

## Overview

In the Android app the transcript draws `http://`/`https://` URLs and markdown `[text](url)` links
as plain text, and a tap on one does nothing — the phone-side counterpart of the host terminal's
clickable links (#83) is missing. This plan makes link spans underlined and link-coloured where the
transcript draws them, routes a tap on one through a new `Tap::OpenLink` → `Effect::OpenUrl` path
that opens the system browser via a new JNI call, and keeps the existing gestures — long-press
selection, selection clearing and card folding — working as they do now. The pure detection rules
move from `fontaine-tui` into `fontaine-remote` so the host and the phone agree on where a link
starts and ends.

## Current State

- **Drawing.** `draw_block` (`rust/fontaine-android/src/ui/session.rs:338`) draws each `Part` as one
  ImGui text item — `ui.text` for `ColorTag::Plain`, `colored_line` for a colour — and records only
  the block's vertical span (`state.block_spans`) from ImGui's item rect. Assistant text is the
  model's markdown source, so a markdown link is drawn as `[text](https://…)` and a bare URL as
  plain text; nothing in a `Part` marks a link. `select::blocks`
  (`rust/fontaine-android/src/select.rs:123`) splits entries into `Block { entry, parts, copy, toggles }`.
- **Wrapping.** With wrap lines on, `session()` pushes `ui.text_wrap(0.0)` over the transcript child;
  `screen.rs` already has a `Layout` (`rust/fontaine-android/src/ui/screen.rs:151-305`) that
  reproduces ImGui's wrapped line layout for the prompt field — word-wrap positions, the line map
  in byte offsets, per-range boxes (`selection_boxes`) and hit-testing — and `draw_block` uses none
  of it.
- **Gestures.** `selection_gestures` (`session.rs:520`) runs the long press, extension, handles and
  the release tap: with a block selection it clears it; otherwise, unless `swallow_tap` (the tap
  stopped a fling), a tap inside a block span whose `toggles` is set flips `state.expanded`.
- **Taps → effects.** `Tap` and `Effect` live in `rust/fontaine-android/src/input.rs:20,70`;
  `Input::tap` maps a `Tap` to `Effect`s (running a few app calls itself) and `Activity::effect`
  (`rust/fontaine-android/src/android/mod.rs:803-865`) carries each effect out through JNI. There is
  no open-URL tap or effect: `jni_bridge.rs` has the clipboard, camera, model, rotation, insets and
  intent-link calls, and `FontaineActivity.java` has `pickImages`, `showKeyboard`, `hideKeyboard`
  and the `nativeImage*` callbacks — no `Intent.ACTION_VIEW` helper and no failure callback.
- **Detection rules.** `rust/fontaine-tui/src/hyperlink.rs` holds `Ref`, `Kinds`, `scan` (:150) and
  `trim_url` (:209); the URL validation (http/https scheme plus a host, parsed with `url::Url`) sits
  in `Links::target` (:443). Markdown links are handled by `pulldown-cmark` in `markdown.rs`, not by
  the scanner. `fontaine-android` depends on `fontaine-remote` only, which has no scanner.
- **Docs.** The transcript section of `docs/android.md` (~L119-210) covers wrapping, zoom, cards and
  block selection; nothing about links.

## Design

### Shared link rules: `fontaine_remote::hyperlink`

- Move `Ref`, `Kinds`, `scan` and `trim_url` and their private helpers (`urls`, `issues`, `paths`,
  `trim_token`, `split_line`, `is_word`, `is_slug`, `blocks_start`) verbatim from
  `fontaine-tui/src/hyperlink.rs` into a new `rust/fontaine-remote/src/hyperlink.rs`, declared
  `pub mod hyperlink;` in `fontaine-remote/src/lib.rs`. `Ref` keeps its derives; its
  `context_free` becomes `pub fn`.
- Add `url.workspace = true` to `rust/fontaine-remote/Cargo.toml` and move the URL validation into
  the module:

  ```rust
  /// The URL to open for `text`: `http` or `https` with a host, as a normalized URL, or `None`.
  pub fn web_url(text: &str) -> Option<String> {
      let url = url::Url::parse(text).ok()?;
      (matches!(url.scheme(), "http" | "https") && url.has_host()).then(|| url.into())
  }
  ```

  `fontaine-tui`'s `Links::target` calls `web_url(url)` for `Ref::Url`; its issue and file-URL arms
  stay in `fontaine-tui`.
- Add `Kinds::MARKDOWN = Kinds(16)` for raw-text markdown links — text the app has no markdown
  parser for. When `MARKDOWN` is asked for, a `[label](dest)` token with no newline or `[` in the
  label and no whitespace or `(` in `dest` whose `web_url(dest)` succeeds becomes one
  `(whole token, Ref::Url(dest))`, spanning from `[` to the closing `)`. The span starts at `[`,
  before any bare URL inside, so `scan`'s earliest-start-wins ordering keeps the whole token and
  suppresses the URL inside. `PROSE`, `OUTPUT` and the other TUI kind sets do not include it.
- `fontaine-tui/src/hyperlink.rs` re-exports the moved items
  (`pub(crate) use fontaine_remote::hyperlink::{Kinds, Ref, scan, web_url};`) so
  `crate::hyperlink::{Kinds, Ref}` in `markdown.rs`, `transcript.rs` and their tests keep working.
  The scan tests (URL trimming, whole-token, issues, paths, requested kinds) move to the new module
  with the code; the interning, tagging, resolution, `apply`, `supported` and `hostname` tests stay
  in `fontaine-tui`.

### What the app links

`select.rs` computes each part's links while it builds the blocks: `Part` gains `links: Vec<Link>`.

```rust
/// A link in a drawn part: the byte range in `Part::text` and the URL a tap opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub range: Range<usize>,
    pub url: String,
}
```

`links` is `fontaine_remote::hyperlink::scan(text, kinds)` filtered to `Ref::Url` whose `web_url`
succeeds, storing that normalized URL:

- an assistant paragraph: `Kinds::URL | Kinds::MARKDOWN` — bare URLs and raw `[text](url)` tokens;
- an assistant fenced code block: `Kinds::URL | Kinds::WHOLE` — the host's code rule
  (`markdown.rs` `code_rows`), where `x=https://a` is not a link but `curl https://a` is;
- every other part — user, error, notice, attachment, tool header, args, reason, output and tail,
  shell command and output, reasoning: `Kinds::URL` — bare URLs, as the host links them in those
  rows (`Kinds::OUTPUT`/`URL`).

The displayed `text` is what is scanned, because the ranges index `Part::text`. Issue references
(`#N`, `owner/repo#N`) and host file paths stay plain: the phone cannot resolve either. `copy` is
unchanged.

### Drawing and hit-testing

- `screen.rs`'s `Layout` moves to a shared `ui/text.rs` (declared in `ui.rs`) used by both the
  prompt field and `draw_block`. It takes `wrap: Option<f32>` (`None` for the unwrapped transcript,
  where lines break only at `\n`), and gains `max_width()` (the widest line), `range_boxes(range)`
  (the old `selection_boxes`, now for links too) and `draw_run(list, origin, row, from, to, color)`
  which draws one byte range of one line at the x the layout measures, through
  `DrawList::add_text_font` with the same font, size and line height (`size`) the layout assumed.
- `draw_block` (`session.rs:338`) gains `wrap: bool` and `&mut Vec<LinkBox>`. A part whose `links`
  is empty draws exactly as today (`colored_line`/`ui.text`). A part with links builds one `Layout`
  over `part.text` (wrap width `avail_width(ui)` when `wrap`, `None` otherwise) and then, per line:
  draws each plain run in the part's colour (read from the style for `ColorTag::Plain`) and each
  link run in `LINK`, underlines every link box along its bottom edge (the way the composing
  underline is drawn at `screen.rs`), records a `LinkBox { rect, url }` per line in screen pixels
  (the coordinates `block_spans` uses), and finally advances the cursor with
  `ui.dummy(v2(layout.max_width(), layout.height()))` so the block span, the spacing, the highlight
  width and the wrapping are what `ui.text` gave.
- `widgets.rs` gains `pub(super) const LINK: [f32; 4] = [120.0 / 255.0, 170.0 / 255.0, 1.0, 1.0];`
  — the host's dark-theme link colour (`transcript.rs` `link_style`) — and the underline is a
  1.5-thick `add_line` at `bottom - 1.0`, as the composing underline is.
- `LinkBox` and the hit test live in `select.rs` beside `block_at`:

  ```rust
  /// A link's drawn box in screen pixels and the URL a tap opens.
  #[derive(Clone, Debug, PartialEq)]
  pub struct LinkBox {
      pub rect: Rect,
      pub url: String,
  }

  /// The URL of the link whose box holds the point, if any.
  pub fn link_at(spans: &[LinkBox], at: (f32, f32)) -> Option<&str>;
  ```

- `UiState` gains `pub(super) link_spans: Vec<LinkBox>`, cleared in `session()` beside
  `state.block_spans.clear()` whenever the transcript child draws, so the spans are always the
  current frame's.

### Tap routing

`selection_gestures` (`session.rs:520`) gains `taps: &mut Vec<Tap>`, and its release-tap branch
becomes, in order:

1. a block selection is active → clear it, as today (no link opens);
2. `swallow_tap` (the tap stopped a fling) → nothing, as today;
3. a link box under `ui.mouse_pos()` → push `Tap::OpenLink(url)`;
4. else a block under the point whose `toggles` is set → flip it, as today.

A link therefore wins over a folding card's toggle, including a link in a card's header. Long press
(selects the block that holds the link, copied as shown), drag, handle drags and edge scrolling are
untouched: only an ordinary release tap reaches the link check.

### Opening the link

- `Tap::OpenLink(String)` and `Effect::OpenUrl(String)` in `input.rs`.
- `Input::tap(Tap::OpenLink(url))` validates with `web_url`: `Some(url)` pushes
  `Effect::OpenUrl(url)`, `None` (any scheme but `http`/`https`, or no host) pushes nothing and calls
  a new `Input::open_failed()`, which sets the notice `"cannot open the link"` as `copy_failed` sets
  its own.
- `Activity::effect(Effect::OpenUrl(url))` calls `jni_bridge::open_url(&self.android, &url)`;
  when Java cannot be reached it calls `self.input_mut().open_failed()`.
- `jni_bridge` gains `open_url(app, url) -> bool`, calling the activity's `openUrl(String)` by JNI,
  and an exported `Java_dev_fontaine_remote_FontaineActivity_nativeOpenFailed` that sets a static
  `AtomicBool`; `take_open_failed()` swaps it false, and `Activity::frame` calls
  `self.input_mut().open_failed()` when it reads true (beside `drain_images`). `android_main`
  discards `jni_bridge::take_open_failed()` at start-up beside `ime_bridge::take()` and
  `image_bridge::take()`, so a previous activity instance's report cannot reach a new one.
- `FontaineActivity.java` gains, beside `pickImages`:

  ```java
  /** Opens a web link in the system browser; called from the native thread. */
  public void openUrl(final String url) {
      if (!url.startsWith("http://") && !url.startsWith("https://")) {
          nativeOpenFailed();
          return;
      }
      runOnUiThread(new Runnable() {
          @Override
          public void run() {
              try {
                  startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
              } catch (RuntimeException e) {
                  nativeOpenFailed();
              }
          }
      });
  }

  static native void nativeOpenFailed();
  ```

  `startActivity` runs on the UI thread and a missing browser activity is a `RuntimeException`
  (as `pickImages` catches), reported back through `nativeOpenFailed`; the Java scheme check is a
  second gate at the intent boundary.

## Implementation Steps

1. **Shared scanner** — `rust/fontaine-remote/Cargo.toml`: add `url.workspace = true`. New
   `rust/fontaine-remote/src/hyperlink.rs`: move `Ref` (with `pub fn context_free`), `Kinds` (add
   `MARKDOWN`), `scan`, `trim_url` and the private helpers; add `web_url` and the markdown-link
   scan; move the scan tests and add the markdown and `web_url` tests. Declare `pub mod hyperlink;`
   in `rust/fontaine-remote/src/lib.rs`. In `rust/fontaine-tui/src/hyperlink.rs` delete the moved
   code, re-export `Kinds, Ref, scan, web_url` (as `pub(crate)`; `trim_url` only if anything else
   uses it), call `web_url` from `Links::target`, and keep the rest.
2. **Android link spans** — `rust/fontaine-android/src/select.rs`: `Link`, `Part.links`, the
   scan-and-filter helper, the per-part kinds in `blocks()`, `LinkBox`, `link_at`; update `part()`
   and its call sites; tests.
3. **Shared text layout** — new `rust/fontaine-android/src/ui/text.rs` (declared in `ui.rs`): move
   `Line` and `Layout` from `screen.rs`; `wrap: Option<f32>`, `max_width()`, rename
   `selection_boxes` → `range_boxes`, add `draw_run`; `field_frame` in `screen.rs` uses it.
4. **Drawing** — `ui/widgets.rs`: `LINK`; `ui/imgui.rs`: the default text colour for a plain part
   (`Ui::text_color` over `igGetColorU32_Col(ImGuiCol_Text, 1.0)`); `ui/state.rs`: `link_spans`;
   `ui/session.rs`: clear `link_spans`, pass `frame.wrap` and `&mut state.link_spans` into
   `draw_block`, draw linked parts, and route the release tap in `selection_gestures`.
5. **Open path** — `input.rs`: `Tap::OpenLink`, `Effect::OpenUrl`, the `tap` arm, `open_failed`;
   `android/jni_bridge.rs`: `open_url`, the `nativeOpenFailed` export, `take_open_failed`;
   `android/mod.rs`: the `Effect::OpenUrl` arm, the frame drain, and the `take_open_failed()` reset
   in `android_main`; `FontaineActivity.java`: `openUrl` and `nativeOpenFailed`;
   `rust/fontaine-android/build-apk.sh`: add `nativeOpenFailed` to the exported-symbol loop.
6. **Tests** — as under Testing Strategy.
7. **Docs** — `docs/android.md` transcript section; `CHANGELOG.md` through the `pr` step.

## Files to Modify

- `rust/fontaine-remote/Cargo.toml`
- `rust/fontaine-remote/src/hyperlink.rs` (new)
- `rust/fontaine-remote/src/lib.rs`
- `rust/fontaine-tui/src/hyperlink.rs`
- `rust/fontaine-android/src/select.rs`
- `rust/fontaine-android/src/ui.rs`
- `rust/fontaine-android/src/ui/text.rs` (new)
- `rust/fontaine-android/src/ui/imgui.rs`
- `rust/fontaine-android/src/ui/widgets.rs`
- `rust/fontaine-android/src/ui/state.rs`
- `rust/fontaine-android/src/ui/screen.rs`
- `rust/fontaine-android/src/ui/session.rs`
- `rust/fontaine-android/src/ui/tests.rs`
- `rust/fontaine-android/src/input.rs`
- `rust/fontaine-android/src/input/tests.rs`
- `rust/fontaine-android/src/android/jni_bridge.rs`
- `rust/fontaine-android/src/android/mod.rs`
- `rust/fontaine-android/java/dev/fontaine/remote/FontaineActivity.java`
- `rust/fontaine-android/build-apk.sh`
- `docs/android.md`
- `CHANGELOG.md` (through the `pr` step)

## Trade-offs

- **Move the scanner to `fontaine-remote`** vs **copy a trimmed URL-only scanner into
  `fontaine-android`**: one set of rules means the terminal and the phone place a link's start and
  end, trim trailing punctuation and treat code the same way; the cost is `url` (already in the
  workspace for `fontaine-tui`) in `fontaine-remote` and moving the scan tests there.
- **The whole `[text](url)` token is the link** vs **only the URL inside it**: the token is the
  markdown link and tapping its label is what a reader tries, and it matches the host, which links
  the label; a malformed token whose `dest` is refused falls back to the bare URL scan.
- **Validate links while building the blocks** vs **style every `Ref::Url` `scan` finds**: a phone
  link that cannot open is only misleading, so a span `web_url` refuses stays plain; the host keeps
  its last-moment resolution because its targets can depend on context.
- **Raw markdown detection** vs **rendering inline markdown first**: rendering inline markdown in
  the app is a separate, larger change the issue excludes; scanning `[label](dest)` makes links
  tappable now and stays when markdown rendering lands.
- **Host-resolved refs (`#N`, `owner/repo#N`, project paths) deferred**: they need the host's
  `origin` remote or its filesystem, so they stay plain text rather than growing a wire field in
  this change.
- **Line-by-line draw-list text** vs **`ui.text` plus an overlay**: drawing each run once lets the
  link glyphs take the link colour cleanly (no double-drawn glyphs), reuses the layout the prompt
  field already reproduces, and leaves parts without links on the untouched `ui.text` path.

## Decisions

- Implementation: `docs/android.md` writes the markdown example as `[text](https://…)` rather than `[text](url)` because the docs link test scans every `](...)` in prose and treats a bare `url` as an unresolvable relative link.

## Documentation

`docs/android.md`, transcript section: bare `http`/`https` URLs and markdown `[text](url)` links in
assistant text are drawn underlined in the link colour and a tap opens them in the phone's browser;
only `http`/`https` open, a link that cannot be opened shows a notice, and issue references and host
file paths stay plain. A tap on a link inside a folding card opens the link instead of folding the
card; a tap while blocks are selected only clears the selection, and a long press selects the block
with its link text copied as shown.

## Testing Strategy

All of the new logic is reachable with constructed inputs, so unit tests cover it:

- `fontaine-remote/src/hyperlink.rs`: the moved scan tests; a markdown link `[docs](https://a.io/x)`
  scans as one `Ref::Url("https://a.io/x")` over the whole token only when `MARKDOWN` is asked for
  (`Kinds::URL` alone finds the bare URL inside); a label with spaces; a non-http destination
  (`javascript:`, `file:`, `fontaine://pair/x`) yields nothing; an unclosed token leaves the bare
  URL; `web_url` accepts `http`/`https` with a host, percent-encodes (`https://de.wikipedia.org/wiki/Müller`),
  and refuses other schemes, `https://` and a hostless authority.
- `fontaine-android/src/select.rs`: `Part::links` for an assistant paragraph (bare URL, trailing
  punctuation trimmed, markdown token as one link, URL inside a markdown label suppressed), an
  assistant fence (`x=https://a` not linked, `curl https://a` linked, a non-http scheme not linked),
  a user/tool/shell/reasoning part (bare URL linked), `#12` and `/etc/passwd` not linked, and
  `copy` unchanged; `link_at`: a point inside a box yields its URL, outside yields `None`, a gap
  between boxes yields `None`, and either of two boxes of a wrapped link yields the URL.
- `fontaine-android/src/input/tests.rs`: `Tap::OpenLink("https://example.com/a")` yields
  `[Effect::OpenUrl("https://example.com/a")]`; `Tap::OpenLink` with `javascript:alert(1)`,
  `file:///etc/passwd`, `intent://x`, `fontaine://pair/x` yields no effects and the notice
  `"cannot open the link"`; `open_failed()` sets the same notice (the Java callback path).
- `fontaine-android/src/ui/tests.rs` (ImGui harness):
  - an assistant paragraph with a URL records a `LinkBox` whose rect sits on the text, and
    `h.press` at the box centre returns `[Tap::OpenLink(url)]`; a press on the same block away from
    the box returns no `OpenLink`;
  - with `wrap = true` and a long line carrying a URL, the boxes stay inside `content_x` and a tap
    on the lower line's box opens the link;
  - a tap on a link in a folding card opens the link and leaves `state.expanded` empty, while a tap
    elsewhere on the card still expands it;
  - a tap on a link with a block selection active clears the selection and pushes no `OpenLink`;
  - a long press on a link selects its block and pushes no `OpenLink`; a drag from a link scrolls
    and pushes none; a tap that stopped a fling pushes none;
  - the drawn link run has `LINK`-coloured vertices inside its box, and an underline is drawn at
    the box's bottom; a part with a non-web scheme records no box;
  - `state.link_spans` is empty when the transcript has no links.
- Existing `fontaine-tui` tests stay green (the moved scan tests run in `fontaine-remote`, the
  resolution and OSC 8 tests in `fontaine-tui`), and `cargo test -p fontaine-android` and
  `cargo test -p fontaine-remote` cover the rest.

## Manual Verification

1. `cargo ndk -t arm64-v8a --platform 26 clippy -p fontaine-android --all-targets -- -D warnings`
   (or, with the local SDK,
   `ANDROID_HOME=~/Android/sdk JAVA_HOME_17_X64=~/.local/jdk/jdk-17.0.21.1+2 rust/fontaine-android/build-apk.sh /tmp/fontaine-apk/fontaine-android.apk --debug-sign`):
   compiles the android-only layer and the Java activity that host tests do not compile. Expected:
   clean clippy run and an APK whose `llvm-nm` export check includes `nativeOpenFailed`.
2. On a phone paired to a session whose assistant reply has a bare URL and a `[docs](https://…)`
   markdown link: both are underlined in blue; tapping either opens the browser, and Back returns
   to the app. A link in a folding tool or reasoning card opens instead of folding; a long press on
   it selects the block. Not automated beyond the state machine because the intent launch, the
   browser and the UI thread are device-only.

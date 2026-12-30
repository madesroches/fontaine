# Android Font Chain Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1092

## Overview

The Android remote app draws every character with Dear ImGui's built-in vector default
(ProggyForever) at its scaled 18 px base size, whose atlas stops at U+00FF, so everything outside
Latin-1 — box drawing, block elements, arrows, math, Greek/Cyrillic, braille, CJK, combining marks,
emoji — renders as a literal `?`.
Install a real font chain into the ImGui atlas when the context is created: three faces compiled
into the app (a monospace base, a proportional supplement, a monochrome emoji font) merged with the
device's system symbol and CJK files under `/system/fonts`. The UI tests install the same chain
(with a tiny committed CJK face standing in for the device file), so layout, wrapping and glyph
coverage are exercised on the host. Codepoints no loaded face covers keep the `?` fallback; they are
the only ones.

## Current State

- `Imgui::new` (`rust/fontaine-android/src/android/mod.rs:251`) creates the context
  (`igCreateContext`, `:255`), sets `IniFilename` null, calls `ui::apply_style(scale)` (`:258`),
  sets the drag threshold and starts the Android and GLES backends. It never adds a font, so
  `ImFontAtlasBuildMain` adds `AddFontDefault()` as the only face — with `FontSizeBase = 18` the
  heuristic picks the embedded vector default ProggyForever at the scaled 18 px base — and any
  codepoint without a glyph draws `FontFallbackChar` (`?`).
- `ui::apply_style` (`rust/fontaine-android/src/ui/imgui.rs:35`) sets `FontSizeBase = 18.0`
  (`:47`) and `FontScaleDpi = scale` (`:59`). `ui.font(scale)` (`:503`) pushes the current font at
  `FontSizeBase * scale`.
- The atlas is **dynamic**: Dear ImGui 1.93 with `ImGuiBackendFlags_RendererHasTextures`, set by
  the vendored OpenGL3 backend (`io.BackendFlags`) and by the test harness
  (`rust/fontaine-android/src/ui/tests.rs:58`). Glyphs rasterize on demand from each source's cmap
  up to `IM_UNICODE_CODEPOINT_MAX`; `ImFontConfig::GlyphRanges` is obsolete for such backends
  ("Fonts: specifying glyph ranges is now unnecessary", 1.93 changelog) and no `Build()` call is
  needed. `ImFontConfig::MergeMode` attaches another source to the current font, the first source
  that has a codepoint wins, and `ImFontConfig::FontNo` selects a face inside a `.ttc`.
- Measurement goes through the current font's metrics, with no assumed advance anywhere:
  `FontPtr::calc_text_size` / `calc_word_wrap_position` (`ui/imgui.rs:340`, `:324`), and the
  wrapped layout `Layout` (`ui/screen.rs:176`) for caret, selection boxes, hit-testing and the
  wrapped height. `session()` pushes the transcript's text scale with `ui.font(frame.text_scale)`
  (`ui/session.rs:33`); zoom anchoring, drag scrolling and block selection work on measured spans,
  so they follow whatever the font measures.
- `plain()` (`ui/overlays.rs:98`) replaces U+23F5 (⏵) with `>` for mode labels because no default
  glyph exists.
- `Harness::new` (`ui/tests.rs:50`) builds its own context for tests and installs no font (and
  leaves `FontSizeBase` 0), so the existing layout tests measure ProggyClean at 13 px — except
  `round_button_labels_are_centered`, which calls `apply_style(1.0)` and so gets ProggyForever at
  18 px.
- The crate ships no font files; `build-apk.sh` packs the cdylib, `classes.dex` and compiled
  resources, so `include_bytes!` in the crate puts fonts in the APK with no build-script change.
  `rust/fontaine-android/Cargo.toml` has `dear-imgui-sys` only for `cfg(target_os = "android")`
  plus `dev-dependencies` (host tests link it), and `log` only for Android — a module compiled for
  host tests must not use `log`.

## Design

### Faces and why each one

`rust/fontaine-android/src/ui/fonts.rs` holds the data only (no `unsafe`, no `dear_imgui_sys`), so
the FFI stays confined to `ui/imgui.rs`.

| face | source | order | covers |
| --- | --- | --- | --- |
| `DejaVuSansMono.ttf` (335 KB, Bitstream Vera / DejaVu licence) | `include_bytes!`, compiled in | base, not merged | Latin, Greek, Cyrillic, box drawing, block elements, arrows, math (∀∈ℝ∑∫≈≤≥∞√), ✓ ✗ ⚠, combining U+0301 |
| `DejaVuSans.ttf` (741 KB, same licence) | `include_bytes!` | merged 1 | braille U+2800–28FF, U+200D/U+FE0F (zero-width, so emoji sequences carry no `?`), the remaining arrows, letterlike, dingbats and misc symbols |
| `/system/fonts/NotoSansSymbols-Regular-Subsetted.ttf`, `…Subsetted2.ttf`, `NotoSansSymbols-Regular.ttf`, `NotoSansSymbols2-Regular.ttf`, `NotoSansMath-Regular.ttf` | probed at startup | merged 2 | extra symbols the shipping image has |
| `/system/fonts/NotoSansCJK-Regular.ttc` face 2; `DroidSansFallbackFull.ttf`, `DroidSansFallback.ttf` as alternates | probed at startup | merged 3 | Han, kana, Hangul (19 MB in the system image — not bundled) |
| `NotoEmoji.ttf` (2.0 MB, OFL 1.1, variable `wght`, default instance) | `include_bytes!` | merged last | emoji as monochrome outlines (`glyf` outlines; `stb_truetype` cannot rasterize `NotoColorEmoji`'s CBDT bitmaps) |

Merge order is lookup order: the mono base keeps ASCII, Greek, Cyrillic and box drawing at the mono
advance (the CJK face also has box drawing and arrows and must not win), and the embedded emoji
face is last so it only supplies codepoints nothing else has. `stb_truetype` here is 1.27, which
parses `CFF ` outlines, so the system CJK `.ttc` (OpenType/CFF) loads.

### `ui/fonts.rs` (data) and `ui/imgui.rs` (installing)

```rust
// fonts.rs
pub(crate) enum Face {
    /// Bytes compiled into the app.
    Embedded { name: &'static str, bytes: &'static [u8] },
    /// A font file on the device; `index` selects a face inside a .ttc.
    System { path: &'static str, index: u32 },
}

/// The app's chain in merge order: the base first, then fallbacks.
pub(crate) fn chain() -> Vec<Face>;

/// The chain the host tests build: the same embedded faces plus a tiny
/// committed CJK face in place of the device's /system/fonts file.
#[cfg(test)]
pub(crate) fn test_chain() -> Vec<Face>;
```

`ui/imgui.rs` gains the one unsafe function, next to `apply_style`:

```rust
/// Adds `faces` to the current context's atlas: the first as the font, the rest merged.
/// Returns, by name, only the faces ImGui accepted (non-null `AddFont*` return), for the
/// caller to log; a system file that is missing or cannot be loaded is skipped.
///
/// # Safety
/// A context must be current and no frame open.
pub(crate) unsafe fn install_fonts(faces: &[Face]) -> Vec<String>;
```

- The base face is added at the base size 18.0 px — the same value `apply_style` gives
  `FontSizeBase`, so a frame that never pushes a size and one that pushes `ui.font(1.0)` agree.
- Every later face passes `size_pixels = 0.0` with `MergeMode = true`, which makes it inherit the
  base size (`ImGui_ImplStbTrueType_FontSrcInit` copies the reference source's size); a non-zero
  size there would scale that face relative to the base instead of inheriting it. (The
  `ImplicitRefSize` assert on a merge size only fires when the base itself was added without an
  explicit size, which it is not here.)
- Embedded bytes go through `AddFontFromMemoryTTF` with `FontDataOwnedByAtlas = false`: the bytes
  are `'static`, the atlas must not free them.
- A `System` face is added with `AddFontFromFileTTF` only when `Path::is_file()`, with
  `ImFontFlags_NoLoadError` set on its `ImFontConfig`: a file that vanished or cannot be read
  then logs and returns null instead of tripping `IM_ASSERT_USER_ERROR`.
- The system-face adds run with `io.ConfigErrorRecoveryEnableAssert = false`, saved and restored
  around them: `ImGui::ErrorLog` returns that flag and it defaults to true, so without it a
  readable file `ImGui_ImplStbTrueType_FontSrcInit` cannot parse — or a `.ttc` with no face
  `FontNo` — still hits `IM_ASSERT_USER_ERROR` and aborts the process (the vendored build never
  defines `NDEBUG`, so release too).
- A non-null `AddFont*` return is the only evidence a face was added: a null one (unreadable,
  unparseable, or no such `.ttc` face) is skipped.
- Each `ImFontConfig` is made by `ImFontConfig_ImFontConfig()` and destroyed with
  `ImFontConfig_destroy` after the add call: `AddFont` copies the config into the atlas, and the
  C++ constructor supplies the non-zero defaults (`RasterizerDensity = 1.0`, `GlyphMaxAdvanceX =
  FLT_MAX`, `FontDataOwnedByAtlas = true`) a zeroed struct would lack.
- No `GlyphRanges`: in a dynamic atlas a source is queried for any codepoint its cmap holds.
- `install_fonts` returns `name` for each face added — embedded names as written, system ones as
  `system:<path>#<index>` — in the order added, so the activity can log them once and a face
  ImGui refused never appears in that line.

`ui.rs` adds `mod fonts;` and re-exports `fonts::chain`, `fonts::Face` and `imgui::install_fonts`
with the same `#[cfg_attr(not(target_os = "android"), allow(unused_imports))]` as `apply_style`.

### Call sites

- `Imgui::new`: right after `igCreateContext`, before `apply_style`, call
  `let added = ui::install_fonts(&ui::chain());` and `log::info!("fonts: {}", added.join(", "))`.
  Nothing in the chain touches the window, the GL context or the backends.
- `Harness::new` (`ui/tests.rs`): after creating the context (and before the first frame) call
  `super::imgui::install_fonts(&super::fonts::test_chain())`. The harness sets no
  `style.FontSizeBase`, so the first frame binds font 0 at its `LegacySize` 18 — the production
  metrics at `scale = 1.0`.
- `plain()` stays as it is: U+23F5 is in neither DejaVu face nor Noto Emoji, so on a device without
  `NotoSansSymbols2-Regular.ttf` the mode label would draw `?` again. `>` is right everywhere.

### What changes for the user

- Every class in the issue renders: box drawing, blocks, arrows, math, Greek/Cyrillic, braille,
  combining marks (drawn at the base letter's advance — ImGui has no shaping), CJK, and emoji as
  monochrome glyphs. ZWJ and variation selectors resolve to zero-width glyphs, so `👨‍👩‍👧` draws as
  its three people without stray `?`.
- Text metrics change (from the 18 px ProggyForever vector default to DejaVu Sans Mono at the same
  size; non-ASCII glyphs are not one mono advance wide — a CJK ideograph is about 1.66 of them, an
  emoji about 1.66). Rows, paddings and heights that come from `text_line_height`/`calc_text_size`
  follow; fixed dp sizes do not.
  Wrapping keeps a mono line's break points only where the widths agree; inside a CJK run the
  existing "break at a character" path wraps it.
- Emoji are monochrome. Text is not bidi-reordered or shaped, so Arabic, Hebrew and Indic letters
  are deliberately not loaded from `/system/fonts` (isolated, unjoined forms in visual order would
  look wrong); those scripts keep `?` and are listed in the docs.

## Implementation Steps

1. Add the bundled fonts and their notices under `rust/fontaine-android/fonts/`:
   `DejaVuSansMono.ttf`, `DejaVuSans.ttf` (from a `fonts-dejavu-core` package or the upstream
   `dejavu-fonts` release), `NotoEmoji.ttf` (the `NotoEmoji[wght].ttf` variable font from
   `google/fonts` `ofl/notoemoji`), `LICENSE-DejaVu.txt`, `OFL-NotoEmoji.txt`, and a short
   `README.md` giving each file's origin, licence, and the table of what it covers.
2. Build the CJK test face: subset a handful of codepoints from Noto Sans CJK (OFL 1.1) into
   `rust/fontaine-android/src/ui/testdata/cjk.otf` with `pyftsubset` (a one-time authoring step
   with python + `fonttools`, not a build or test dependency):
   `pyftsubset NotoSansCJK-Regular.ttc --font-number=2 --unicodes=U+65E5,U+672C,U+8A9E,U+4E2D,U+6587,U+D55C --no-hinting --desubroutinize --output-file=rust/fontaine-android/src/ui/testdata/cjk.otf`,
   and put the OFL 1.1 text with Noto Sans CJK's copyright notice beside it as
   `testdata/OFL-NotoSansCJK.txt`, plus a one-line provenance note in `testdata/README.md`.
3. Write `rust/fontaine-android/src/ui/fonts.rs`: `Face`, the embedded table, the system probe
   list, `chain()`, the test fixture `include_bytes!` and `test_chain()`.
4. Write `install_fonts` in `rust/fontaine-android/src/ui/imgui.rs` as specified above.
5. Wire `ui.rs` (module, doc line about FFI confinement, re-exports) and `Imgui::new` in
   `rust/fontaine-android/src/android/mod.rs`.
6. Wire `Harness::new` in `rust/fontaine-android/src/ui/tests.rs` to install the test chain and keep
   the names `install_fonts` returned, then run the whole crate's tests and update the geometry
   expectations the new metrics move, keeping each assertion's intent (positions read through
   `rect_of`, relative gaps, caps such as the drawer's 85% height, anchor drift bounds).
7. Add the tests listed below to `ui/tests.rs`, and a test-only glyph probe to
   `FontPtr` in `ui/imgui.rs`.
8. Update `docs/android.md`.
9. Add an `[Unreleased]` `### Fixed` entry under `#### TUI` for #1092 (done by the `pr` step).

## Files to Modify

- `rust/fontaine-android/fonts/` — new: the three fonts, two licence texts, `README.md`.
- `rust/fontaine-android/src/ui/testdata/` — new: `cjk.otf`, `OFL-NotoSansCJK.txt`, `README.md`.
- `rust/fontaine-android/src/ui/fonts.rs` — new.
- `rust/fontaine-android/src/ui/imgui.rs` — `install_fonts`, test-only `FontPtr` glyph probe.
- `rust/fontaine-android/src/ui.rs` — `mod fonts`, re-exports, the FFI-confinement doc line.
- `rust/fontaine-android/src/android/mod.rs` — call and log in `Imgui::new`.
- `rust/fontaine-android/src/ui/tests.rs` — harness install, new tests, updated geometry.
- `docs/android.md` — text and symbols section, limits.
- `CHANGELOG.md` — `[Unreleased]` `### Fixed` / `#### TUI` entry for #1092.

## Trade-offs

- **Embed the base, supplement and emoji faces; take CJK from `/system/fonts`.** Bundling all
  three is the only way the classes the issue lists render on every device regardless of OEM font
  layout, and it costs about 3 MB of APK. Bundling a CJK face instead of using the system one would
  add 4–19 MB of APK for glyphs every Android 8+ image already carries, and the CJK face is the one
  face that is guaranteed by AOSP. The probed system files are read whole into memory and stay
  resident for the session — about 19 MB for the CJK `.ttc` plus the symbol files, on top of the
  ~3 MB of embedded faces — synchronously on the UI thread at `InitWindow`.
- **DejaVu Sans Mono rather than Noto Sans Mono or Roboto Mono** for the base: it is the only
  small mono face at hand that carries box drawing, blocks, arrows, math, Greek, Cyrillic,
  combining marks and ✓✗⚠ together (Noto Sans Mono lacks ∑ ✓ ✗ ⚠; Liberation Mono lacks the
  dingbats). **DejaVu Sans** is added as well because it is the only face at hand with braille and
  the zero-width joiners, and its licence already covers the pairing.
- **A committed CJK fixture instead of a host-font lookup**: host fonts differ per OS and CI image,
  and a test that silently skips is worse than no test. The fixture proves the merge path; the
  device file is covered by the manual step.

## Decisions

- 2026-12-29: `plain()` keeps its U+23F5 → `>` replacement: the glyph is in neither DejaVu face nor Noto Emoji, so a device without `NotoSansSymbols2-Regular.ttf` would show `?` again.
- 2026-12-29: CJK is taken from `/system/fonts` rather than bundled.
- 2026-12-29: No bidi or shaping; Arabic, Hebrew and Indic are not loaded and stay `?`.
- Implementation: `Layout::wrap_lines` in `ui/screen.rs` advances to the wrap's next-line start instead of one byte past it, so a wrapped CJK run in the field no longer lands mid-character and panics; a line that did not advance still takes one character.

## Documentation

- `docs/android.md`: a short "Text and symbols" section (the bundled faces plus the phone's symbol
  and CJK fonts; box drawing, arrows, math, Greek/Cyrillic, braille, CJK and monochrome emoji
  render; combining marks sit at the base letter; emoji sequences draw as their parts), and in
  `## Limits` the gaps: emoji are monochrome, text is neither bidi-reordered nor shaped (Arabic,
  Hebrew and Indic stay `?`), and a character no loaded font covers shows `?`.
- Font licence notices live with the font files, as the licences require.

## Testing Strategy

Unit tests in `rust/fontaine-android/src/ui/tests.rs` (host, both CI OSes), through the same
harness the layout tests use:

- **Every class has a glyph.** With the test chain installed, in a frame, for the current font take
  the baked font at the pushed size and assert `ImFontBaked_FindGlyphNoFallback` returns non-null
  for U+2500 (box drawing), U+2588 (blocks), U+2192 (arrows), U+221A and U+2211 (math), U+03B1
  (Greek), U+0416 (Cyrillic), U+65E5 (CJK, via the fixture), U+2801 (braille), U+2713, U+0301
  (combining), U+200D, U+1F680 and U+1F44D (emoji), and returns null for U+10FFFE, which pins `?`
  as the only unmapped case.
- **The chain is the shipped one.** The names `Harness::new` got back from
  `install_fonts(&test_chain())` are the base first, then `DejaVuSans.ttf`, the CJK fixture and
  `NotoEmoji.ttf`: that pins that each `include_bytes!` face parses and that the names come back in
  test-chain order. That the merged faces supply glyphs is the coverage test's claim, not this
  one's.
- **`chain()` skips the missing system files.** `install_fonts(&chain())` on a fresh context with no
  fonts installed yet (under the same `CONTEXT` guard, no frame open) returns exactly the three
  embedded names and no `system:` entry: on a host with no `/system/fonts` this pins that the probe
  finds nothing, that the skips are non-fatal, and the embedded merge order `chain()` returns, none
  of which the `test_chain()` test covers. The probe path spelling and the `.ttc` face index are
  pinned only by the manual `logcat` step.
- **Metrics are real.** `FontPtr::calc_text_size` of U+65E5 and of U+1F680 is wider than of `a`,
  and of an unmapped codepoint equals `?` for the same size — layout and wrap follow the new
  metrics and only unmapped text falls back.
- **Wrap inside a wide run.** `Layout` (or `calc_word_wrap_position`) over a line of CJK at a
  narrow width yields more than one line with no empty line and no width overflow.
- **Existing UI tests** run against the new font; expectations the new metrics move are updated to
  the new values without weakening what each one checks.

## Manual Verification

On a device or emulator, because the device's `/system/fonts` layout, the TTC face index and the
GLES atlas upload exist only on a phone:

1. Install the Android workflow's `fontaine-android-debug-apk` artifact (or a local `cd rust &&
   fontaine-android/build-apk.sh /tmp/fontaine-android-debug.apk --debug-sign` run): `adb install -r
   fontaine-android-debug.apk && adb logcat -c && adb shell monkey -p
   dev.fontaine.remote -c android.intent.category.LAUNCHER 1 && adb logcat -d -s fontaine` — expect
   one `fonts:` line listing `DejaVuSansMono.ttf`, `DejaVuSans.ttf`, `NotoEmoji.ttf` and at least
   one `system:/system/fonts/NotoSansCJK-Regular.ttc#2` or `DroidSansFallback…` entry.
2. In a host session, print the issue's sample (`printf '┌─┬─┐ │ └─┴─┘ ░▒▓█\n→ ← ⇒ ✓ ✗ ⚠ ∀x∈ℝ ∑ ∫ ≈ ≤ ≥ ∞ √\n日本語 中文 한국어\n🚀 ✨ 👍 👨‍👩‍👧\n⠁⠃⠉\n'`)
   and view that session from the app — expect every glyph drawn, no `?`; pinch to zoom, toggle
   Wrap lines, and select and copy a CJK block — expect the wrap points, selection boxes and copied
   text to stay in step.

## Open Questions

None.

# Android Launcher Icon Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/900

## Overview

The Android remote-control app shows the default Android launcher icon. This plan gives it a Fontaine
icon: an adaptive icon built from the nib in the new logo (#899). It adds a small resource directory to
`rust/fontaine-android`, compiles it in `build-apk.sh`, and names it in the manifest.

## Current State

- `rust/fontaine-android/AndroidManifest.xml`: `<application android:label="Fontaine" …>` has no
  `android:icon` or `android:roundIcon`.
- `rust/fontaine-android/build-apk.sh` (line 74) runs `aapt2 link` with only the manifest and
  `android.jar`, without any compiled resources. The APK has no `res/` and no `resources.arsc` entries
  of its own. minSdk is 26 and targetSdk is 34.
- The crate has no `res/` directory. Its non-Rust files are `AndroidManifest.xml`, `build-apk.sh`,
  `version-code.sh` and `java/`.
- The logo source is in `docs/assets/logo/`. `fontaine-icon.svg` is the flat small-size icon: a single-colour nib
  (`#334155`, or `#cbd5e1` on dark backgrounds) with three cutouts done by an SVG mask: the slit
  (`line 100,112 → 100,192`, width 9), the breather hole (`circle 100,108 r14`), and a `>` chevron
  (`polyline 80,46 102,62 80,78`, width 11, round caps and joins). The nib outline is
  `M62 24 H138 L152 92 Q140 132 100 186 Q60 132 48 92 Z`.
- CI: `.github/workflows/android.yml` runs `build-apk.sh --debug-sign` on every PR and uploads the
  debug APK as an artifact. `dev.yml` and `release.yml` run the same script for the published APKs, so
  the icon reaches every channel without workflow changes.

## Design

### Adaptive icon, vector only

minSdk is 26, which is the API level that introduced adaptive icons, so one
`mipmap-anydpi-v26/ic_launcher.xml` covers every device the app supports. No per-density PNGs are needed.
Both layers are VectorDrawables, so the build needs no rasteriser and the icon stays sharp at every
size.

New files under `rust/fontaine-android/res/`:

```
res/
  values/ic_launcher_colors.xml        <color name="ic_launcher_background">#0F172A</color>
                                       <color name="ic_launcher_nib">#CBD5E1</color>
  drawable/ic_launcher_foreground.xml  the nib (vector, 108dp × 108dp, viewport 108 × 108)
  mipmap-anydpi-v26/ic_launcher.xml    <adaptive-icon> background=@color/ic_launcher_background,
                                       foreground=@drawable/ic_launcher_foreground
  mipmap-anydpi-v26/ic_launcher_round.xml   same content
```

The colours are the dark-background variant of the logo: a light-slate nib (`#CBD5E1`) on slate-900
(`#0F172A`). This matches the app's dark imgui UI and the `fontaine-mark-dark` art.

### Foreground geometry

VectorDrawable has no masks, so the cutouts are drawn on top of the nib in the background colour
(`@color/ic_launcher_background`). The foreground is opaque over a solid background, so this looks the
same as a real cutout.

The paths reuse the SVG coordinates unchanged, inside one `<group>` that maps them onto the 108-unit
adaptive canvas:

- Center the nib's bounding circle on the canvas. In SVG units, the point that minimises the farthest
  vertex distance is `(100, 100.5)`, which gives a radius of 85.5. The top corners `(62,24)`/`(138,24)` and
  the tip `(100,186)` lie on that circle. The shoulders and both quadratic curves lie inside it.
- The safe zone is the 66dp-diameter circle at the canvas centre, radius 33. A scale of `0.36` puts the
  nib's outer circle at a radius of 30.8dp, which leaves some margin inside the safe zone.
- `<group android:scaleX="0.36" android:scaleY="0.36" android:translateX="18" android:translateY="17.82">`
  (pivot 0). Here `translateX = 54 − 100·0.36` and `translateY = 54 − 100.5·0.36`.

Contents of the group, in order:

1. Nib: `<path android:fillColor="@color/ic_launcher_nib" android:pathData="M62,24 H138 L152,92 Q140,132 100,186 Q60,132 48,92 Z"/>`
2. Slit: `<path android:strokeColor="@color/ic_launcher_background" android:strokeWidth="9" android:pathData="M100,112 L100,192"/>`.
   It runs past the tip, as the SVG's does, so the tip is split cleanly. The part past the nib is
   drawn in the background colour on the background, so it does not show.
3. Breather hole: `<path android:fillColor="@color/ic_launcher_background" android:pathData="M86,108 A14,14 0 1,0 114,108 A14,14 0 1,0 86,108 Z"/>`
4. Chevron: `<path android:strokeColor="@color/ic_launcher_background" android:strokeWidth="11" android:strokeLineCap="round" android:strokeLineJoin="round" android:fillColor="#00000000" android:pathData="M80,46 L102,62 L80,78"/>`

### Manifest

On `<application>`, add `android:icon="@mipmap/ic_launcher"` and `android:roundIcon="@mipmap/ic_launcher_round"`.

### Build

In `build-apk.sh`, before `aapt2 link`:

```sh
"$tools/aapt2" compile --dir "$here/res" -o "$work/res.zip"
```

Pass `"$work/res.zip"` to `aapt2 link` as a positional input. After linking, add a check that fails the
build if the icon is missing, in the same style as the existing JNI-export check. The point is that a
broken resource reference fails CI instead of shipping an icon-less APK:

```sh
"$tools/aapt2" dump badging "$work/base.apk" | grep -q "^application: .*icon='res/mipmap-anydpi-v26/ic_launcher.xml'" \
  || { echo "build-apk: $work/base.apk has no launcher icon" >&2; exit 1; }
```

Update the header comment so it says aapt2 compiles the resources and packs them with the manifest.

## Implementation Steps

1. Create the four files under `rust/fontaine-android/res/` as specified above.
2. Edit `rust/fontaine-android/AndroidManifest.xml` to add `android:icon` and `android:roundIcon`.
3. Edit `rust/fontaine-android/build-apk.sh`: add the `aapt2 compile` step, the `res.zip` input to
   `aapt2 link`, the `dump badging` icon check, and the header comment line.
4. Run `bash -n build-apk.sh`, and `shellcheck` if it is available, plus `xmllint --noout` on the new XML
   files.
5. Docs and changelog (see below).

## Files to Modify

- `rust/fontaine-android/res/values/ic_launcher_colors.xml` (new)
- `rust/fontaine-android/res/drawable/ic_launcher_foreground.xml` (new)
- `rust/fontaine-android/res/mipmap-anydpi-v26/ic_launcher.xml` (new)
- `rust/fontaine-android/res/mipmap-anydpi-v26/ic_launcher_round.xml` (new)
- `rust/fontaine-android/AndroidManifest.xml`
- `rust/fontaine-android/build-apk.sh`
- `CHANGELOG.md`

## Trade-offs

- **Vector adaptive icon over rasterised PNGs.** PNGs would need either checked-in renders (mdpi through
  xxxhdpi, five or more files to keep in sync with the logo) or a rasteriser in CI. minSdk 26 makes
  adaptive icons universal for this app, so vectors are enough.
- **Cutouts painted in the background colour, not true transparency.** VectorDrawable cannot subtract
  shapes. To make real holes, the stroked chevron and slit would have to be converted by hand into
  filled outlines combined with `evenOdd`. That is error-prone geometry, and the result looks the same
  on a solid background.
- **Dark variant.** It matches the app's dark UI. The light variant (slate nib on a near-white
  background) would also work, and changing it later only means changing the two colours.

## Decisions

- 2026-12-08: Monochrome (Android 13 themed icon) layer is out of scope. Because the cutouts are painted
  rather than cut out, a monochrome layer would need its own outline geometry. The issue lists it as
  optional ("consider"). It can follow as a separate issue.

## Documentation

- `CHANGELOG.md`: one line under Unreleased saying the Android app has a Fontaine launcher icon (#900).
- `docs/android.md` needs no change, because it does not describe the app's appearance.

## Testing Strategy

- No Rust code changes, so there are no new unit tests. The behaviour is resource packaging, which only
  `aapt2` can check.
- `build-apk.sh` checks that the linked APK declares the launcher icon, using `aapt2 dump badging`. The
  `android.yml` workflow runs it on every PR, so CI catches a broken resource reference or a dropped
  `res.zip` input. A unit test against a fake could not catch these, since only the real aapt2 resolves
  `@mipmap`/`@drawable` references and fails on a malformed vector.
- `aapt2 compile` itself rejects malformed XML and unknown attributes, so the same CI step covers that
  too.

## Manual Verification

Whether the icon looks right (centred, inside the safe zone under circle and squircle masks, and with
legible cutouts) has to be judged by eye.

1. Download the `fontaine-android-debug-apk` artifact from the PR's Android workflow run, then run
   `adb install -r fontaine-android-debug.apk`. Expected: the launcher and the app info screen show the
   light nib with a `>` prompt on slate. The nib is not clipped by the launcher's mask.
2. In Android Studio's emulator, or with a launcher that changes icon shape, check the circle and
   squircle masks. Expected: the nib's corners and tip stay inside the mask.

# Bundled fonts

The faces compiled into the Android app and merged into the Dear ImGui atlas when the screen
starts. The device's own symbol and CJK fonts under `/system/fonts` are merged between the
proportional fallback and the emoji face (see `src/ui/fonts.rs`).

| file | origin | licence | covers |
| --- | --- | --- | --- |
| `DejaVuSansMono.ttf` | DejaVu Fonts, <https://dejavu-fonts.github.io/> | Bitstream Vera / DejaVu (see `LICENSE-DejaVu.txt`) | base face: Latin, Greek, Cyrillic, box drawing, block elements, arrows, math (∀∈ℝ∑∫≈≤≥∞√), ✓ ✗ ⚠, combining U+0301 |
| `DejaVuSans.ttf` | DejaVu Fonts, <https://dejavu-fonts.github.io/> | Bitstream Vera / DejaVu (see `LICENSE-DejaVu.txt`) | merged after the base: braille U+2800–28FF, U+200D/U+FE0F (zero-width, so emoji sequences carry no `?`), the remaining arrows, letterlike, dingbats and misc symbols |
| `NotoEmoji.ttf` | Noto Emoji, <https://github.com/google/fonts/tree/main/ofl/notoemoji> (`NotoEmoji[wght].ttf`, default instance) | SIL Open Font License 1.1 (see `OFL-NotoEmoji.txt`) | merged last: emoji as monochrome outlines (`glyf` outlines; `stb_truetype` cannot rasterize `NotoColorEmoji`'s CBDT bitmaps) |

Merge order is lookup order: the mono base keeps ASCII, Greek, Cyrillic and box drawing at the
mono advance, and the emoji face is last so it only supplies codepoints nothing else has.

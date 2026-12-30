//! The app's font chain as data: the bundled faces and the device files probed at startup.
//! Installing them is the one FFI call in `imgui`.

use std::path::Path;

pub(crate) enum Face {
    /// Bytes compiled into the app.
    Embedded {
        name: &'static str,
        bytes: &'static [u8],
    },
    /// A font file on the device; `index` selects a face inside a .ttc.
    System { path: &'static str, index: u32 },
}

const DEJAVU_MONO: Face = Face::Embedded {
    name: "DejaVuSansMono.ttf",
    bytes: include_bytes!("../../fonts/DejaVuSansMono.ttf"),
};

const DEJAVU_SANS: Face = Face::Embedded {
    name: "DejaVuSans.ttf",
    bytes: include_bytes!("../../fonts/DejaVuSans.ttf"),
};

const NOTO_EMOJI: Face = Face::Embedded {
    name: "NotoEmoji.ttf",
    bytes: include_bytes!("../../fonts/NotoEmoji.ttf"),
};

const NOTO_CJK: &str = "/system/fonts/NotoSansCJK-Regular.ttc";

/// The app's chain in merge order: the base first, then fallbacks.
pub(crate) fn chain() -> Vec<Face> {
    let mut faces = vec![DEJAVU_MONO, DEJAVU_SANS];
    for path in [
        "/system/fonts/NotoSansSymbols-Regular-Subsetted.ttf",
        "/system/fonts/NotoSansSymbols-Regular-Subsetted2.ttf",
        "/system/fonts/NotoSansSymbols-Regular.ttf",
        "/system/fonts/NotoSansSymbols2-Regular.ttf",
        "/system/fonts/NotoSansMath-Regular.ttf",
    ] {
        faces.push(Face::System { path, index: 0 });
    }
    // Face 2 of the collection is the Simplified Chinese face.
    faces.push(Face::System {
        path: NOTO_CJK,
        index: 2,
    });
    // The Droid faces are alternates for images without the collection; loading both would keep a
    // redundant multi-megabyte font resident.
    if !Path::new(NOTO_CJK).is_file() {
        for path in [
            "/system/fonts/DroidSansFallbackFull.ttf",
            "/system/fonts/DroidSansFallback.ttf",
        ] {
            faces.push(Face::System { path, index: 0 });
        }
    }
    faces.push(NOTO_EMOJI);
    faces
}

/// The chain the host tests build: the same embedded faces plus a tiny
/// committed CJK face in place of the device's /system/fonts file.
#[cfg(test)]
pub(crate) fn test_chain() -> Vec<Face> {
    vec![
        DEJAVU_MONO,
        DEJAVU_SANS,
        Face::Embedded {
            name: "cjk.otf",
            bytes: include_bytes!("testdata/cjk.otf"),
        },
        NOTO_EMOJI,
    ]
}

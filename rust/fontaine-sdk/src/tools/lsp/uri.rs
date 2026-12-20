//! The boundary between the `url::Url` Fontaine keys its state by and the RFC 3986
//! `lsp_types::Uri` that goes over the wire. `Url` has path conversions and compares the way the
//! stores need; `Uri` has neither, and rejects characters `url`-based servers leave unencoded.

use std::fmt::Write as _;

use lsp_types::Uri;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use url::Url;

fn is_allowed(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'@'
                | b'/'
                | b'?'
                | b'#'
        )
}

/// Percent-encodes every byte RFC 3986 does not allow, and a `%` that does not start an escape.
fn encode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    for (i, &byte) in bytes.iter().enumerate() {
        let escape = byte == b'%'
            && bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit)
            && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit);
        if escape || is_allowed(byte) {
            out.push(byte as char);
        } else {
            write!(out, "%{byte:02X}").expect("writing to a String cannot fail");
        }
    }
    out
}

/// The URI to send for `url`.
pub fn to_wire(url: &Url) -> Uri {
    encode(url.as_str())
        .parse()
        .expect("an encoded absolute URL is a valid RFC 3986 URI")
}

/// The `Url` for a URI the server sent, normalized so that a file has the same key whether the
/// server echoes `%5Bid%5D` or a literal `[id]`. `None` when the WHATWG parser rejects it.
pub fn from_wire(uri: &Uri) -> Option<Url> {
    let url = Url::parse(uri.as_str()).ok()?;
    if url.scheme() == "file"
        && let Ok(path) = url.to_file_path()
        && let Ok(normalized) = Url::from_file_path(path)
    {
        return Some(normalized);
    }
    Some(url)
}

/// Every camelCase field lsp-types types as `Uri`.
const URI_KEYS: &[&str] = &[
    "uri",
    "targetUri",
    "scopeUri",
    "href",
    "target",
    "document",
    "rootUri",
    "oldUri",
    "newUri",
    "resource",
    "projectRoot",
];

fn repair(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                // `data` is opaque: the server gets it back unchanged.
                if key == "data" {
                    continue;
                }
                match child {
                    Value::String(text) if URI_KEYS.contains(&key.as_str()) => {
                        if text.parse::<Uri>().is_err() {
                            let encoded = encode(text);
                            // A reference without a scheme parses too, but never was a URI.
                            if encoded.parse::<Uri>().is_ok_and(|u| u.scheme().is_some()) {
                                *text = encoded;
                            }
                        }
                    }
                    other => repair(other),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(repair),
        _ => {}
    }
}

/// `T` on the wire, with the URIs a server sent unencoded repaired before `T` decodes them.
/// async-lsp decodes a message before Fontaine sees it, so the repair has to happen inside the
/// serde step; otherwise one such URI ends the connection or fails the request.
#[derive(Debug, PartialEq)]
pub struct Lenient<T>(pub T);

impl<T: Serialize> Serialize for Lenient<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Lenient<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut value = Value::deserialize(deserializer)?;
        repair(&mut value);
        serde_json::from_value(value)
            .map(Lenient)
            .map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[cfg(unix)]
    use lsp_types::{GotoDefinitionResponse, PublishDiagnosticsParams};
    use serde_json::json;

    use super::*;

    fn round_trip(path: &Path) -> std::path::PathBuf {
        let url = Url::from_file_path(path).unwrap();
        let back = from_wire(&to_wire(&url)).unwrap();
        assert_eq!(back, url);
        back.to_file_path().unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn a_plain_path_round_trips() {
        let path = Path::new("/work/src/main.rs");
        assert_eq!(round_trip(path), path);
    }

    #[cfg(unix)]
    #[test]
    fn brackets_spaces_and_non_ascii_make_a_valid_uri() {
        let path = Path::new("/work/app/[id]/pa ge|é^`.tsx");
        let uri = to_wire(&Url::from_file_path(path).unwrap());
        assert!(uri.as_str().contains("%5Bid%5D"), "{}", uri.as_str());
        assert_eq!(round_trip(path), path);
    }

    #[cfg(unix)]
    #[test]
    fn the_server_encoded_form_is_the_key_of_the_literal_path() {
        let key = Url::from_file_path("/work/app/[id]/page.tsx").unwrap();
        let encoded: Uri = "file:///work/app/%5Bid%5D/page.tsx".parse().unwrap();
        assert_eq!(from_wire(&encoded).unwrap(), key);
    }

    #[test]
    fn other_schemes_pass_through() {
        for text in ["untitled:foo", "https://example.com/a?b#c"] {
            let uri: Uri = text.parse().unwrap();
            assert_eq!(from_wire(&uri).unwrap().as_str(), text);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_letter_path_round_trips() {
        let path = Path::new(r"C:\work\app\[id]\main.rs");
        assert_eq!(round_trip(path), path);
    }

    #[cfg(unix)]
    #[test]
    fn lenient_accepts_literal_brackets_in_diagnostics_and_locations() {
        let key = Url::from_file_path("/app/[id]/page.tsx").unwrap();
        let literal = "file:///app/[id]/page.tsx";

        let Lenient(published): Lenient<PublishDiagnosticsParams> =
            serde_json::from_value(json!({"uri": literal, "diagnostics": [{
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                "message": "bad [x] | y"
            }]}))
            .unwrap();
        assert_eq!(from_wire(&published.uri).unwrap(), key);
        assert_eq!(published.diagnostics[0].message, "bad [x] | y");

        let range =
            json!({"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 3}});
        let Lenient(scalar): Lenient<GotoDefinitionResponse> =
            serde_json::from_value(json!({"uri": literal, "range": range})).unwrap();
        let GotoDefinitionResponse::Scalar(location) = scalar else {
            panic!("a location");
        };
        assert_eq!(from_wire(&location.uri).unwrap(), key);

        let Lenient(links): Lenient<GotoDefinitionResponse> = serde_json::from_value(json!([{
            "targetUri": literal, "targetRange": range, "targetSelectionRange": range
        }]))
        .unwrap();
        let GotoDefinitionResponse::Link(links) = links else {
            panic!("links");
        };
        assert_eq!(from_wire(&links[0].target_uri).unwrap(), key);
    }

    #[test]
    fn lenient_leaves_data_text_and_valid_uris_alone() {
        let range =
            json!({"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}});
        let item = json!({
            "name": "a[0]|b", "kind": 12, "uri": "file:///a/%5Bid%5D/x.rs",
            "range": range, "selectionRange": range, "data": {"uri": "a [b]|c", "s": "[|]"}
        });
        let Lenient(parsed): Lenient<lsp_types::CallHierarchyItem> =
            serde_json::from_value(item.clone()).unwrap();
        assert_eq!(parsed.uri.as_str(), "file:///a/%5Bid%5D/x.rs");
        assert_eq!(parsed.name, "a[0]|b");
        assert_eq!(parsed.data, Some(item["data"].clone()));
    }

    #[test]
    fn a_string_with_no_scheme_still_fails() {
        let range =
            json!({"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}});
        let result: Result<Lenient<lsp_types::Location>, _> =
            serde_json::from_value(json!({"uri": "no scheme [here]", "range": range}));
        assert!(result.is_err());
    }

    #[test]
    fn lenient_serializes_like_its_content() {
        let location = lsp_types::Location::new(
            "file:///a/b.rs".parse().unwrap(),
            lsp_types::Range::default(),
        );
        assert_eq!(
            serde_json::to_value(Lenient(&location)).unwrap(),
            serde_json::to_value(&location).unwrap()
        );
    }
}

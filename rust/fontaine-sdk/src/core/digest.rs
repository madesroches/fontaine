//! The hex and canonical-JSON rules behind every persisted digest. Their output is stored or
//! compared across runs, so a change of a byte invalidates records on disk.

use serde_json::Value;
use sha2::{Digest, Sha256};

/// Lowercase hex, two digits per byte.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn sha256_hex(bytes: impl AsRef<[u8]>) -> String {
    hex(&Sha256::digest(bytes))
}

/// RFC 8785 JCS bytes: the rule for audit argument digests and MCP server approval digests.
/// Frozen: changing a byte of its output changes every stored digest.
pub(crate) fn jcs(value: &Value) -> Vec<u8> {
    // Canonicalization of a `Value` cannot fail; fall back to the plain form rather than skip
    // the record.
    serde_jcs::to_vec(value).unwrap_or_else(|_| value.to_string().into_bytes())
}

/// The plugin approval-fingerprint rule: object keys sorted by UTF-8 bytes, scalars as
/// serde_json writes them. Frozen: changing a byte of its output holds every installed plugin's
/// auto-updates. Deliberately not JCS, which folds integers above 2^53 together.
pub(crate) fn plugin_canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let fields: Vec<String> = keys
                .into_iter()
                .map(|key| {
                    format!(
                        "{}:{}",
                        Value::String(key.clone()),
                        plugin_canonical_json(&map[key])
                    )
                })
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(plugin_canonical_json).collect();
            format!("[{}]", items.join(","))
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Value {
        serde_json::from_str(text).expect("valid JSON")
    }

    fn both(text: &str) -> (String, String) {
        let value = parse(text);
        (
            String::from_utf8(jcs(&value)).expect("utf-8"),
            plugin_canonical_json(&value),
        )
    }

    #[test]
    fn sha256_of_known_inputs() {
        assert_eq!(
            sha256_hex(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(hex(&[0x00, 0x0f, 0xa0, 0xff]), "000fa0ff");
    }

    #[test]
    fn the_rules_agree_on_ordinary_values() {
        for text in [
            r#"{"b":[1,2,{"d":null,"c":true}],"a":"x/y\n\u0001é"}"#,
            "9007199254740992",
            "[]",
            r#"{"hooks":{"PreToolUse":[{"matcher":"m"}]}}"#,
            "0.1",
            "[0.5,-2.25,1.5e300]",
            "1e21",
            "1e-7",
            r#""q\" b\\ t\t u\u001f s\u2028 e\u007f""#,
        ] {
            let (jcs, plugin) = both(text);
            assert_eq!(jcs, plugin, "{text}");
        }
        assert_eq!(
            both(r#"{"b":1,"a":[true,null]}"#).1,
            r#"{"a":[true,null],"b":1}"#
        );
    }

    #[test]
    fn floats_and_large_integers_separate_the_rules() {
        assert_eq!(both("1.0"), ("1".to_string(), "1.0".to_string()));
        assert_eq!(both("-0.0"), ("0".to_string(), "-0.0".to_string()));
        assert_eq!(
            both("1e16"),
            ("10000000000000000".to_string(), "1e+16".to_string())
        );
        assert_eq!(
            both("9007199254740993"),
            (
                "9007199254740992".to_string(),
                "9007199254740993".to_string()
            )
        );
    }

    #[test]
    fn astral_and_high_bmp_keys_sort_differently() {
        let (jcs, plugin) = both("{\"\u{E000}\":1,\"\u{1F600}\":2}");
        assert_eq!(jcs, "{\"\u{1F600}\":2,\"\u{E000}\":1}");
        assert_eq!(plugin, "{\"\u{E000}\":1,\"\u{1F600}\":2}");
    }
}

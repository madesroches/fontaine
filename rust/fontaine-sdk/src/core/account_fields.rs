//! The keys of `[accounts.<name>]` the accounts screen can show and edit, per kind. One table
//! drives the detail pane, the editors and their validation, in the style of `config_catalog`,
//! with tests that fail when a key has no row or a row disagrees with the settings loader.

use toml_edit::{Table, Value};

use crate::core::config::{Account, AccountKind, DEFAULT_OLLAMA_CONTEXT_TOKENS};
use crate::core::config_catalog::ChoiceValue;
use crate::core::providers::{CredentialPolicy, Provider};

/// Where a row sits in the detail pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Endpoint,
    Credential,
    Models,
    Behavior,
    Network,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Endpoint => "Endpoint",
            Group::Credential => "Credential",
            Group::Models => "Models",
            Group::Behavior => "Behavior",
            Group::Network => "Network",
        }
    }
}

/// What a `Map` row's values are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapValue {
    /// `model_facts`: a catalog model id.
    CatalogId,
    /// `wires`: a wire name.
    WireName,
}

pub enum FieldEdit {
    /// Cycles through fixed pairs; a `None` value removes the key.
    Choice(fn() -> Vec<ChoiceValue>),
    /// One line of text, checked before it is sent.
    Text {
        validate: fn(&str) -> Result<(), String>,
    },
    /// A file path typed or pasted into one line.
    Path,
    /// A positive integer of at least `min`.
    PositiveInt { min: u32 },
    /// The models checklist.
    Models,
    /// A name-to-value list written as a table.
    Map { value: MapValue },
    /// A table with fixed sub-keys.
    Table,
}

pub struct FieldRow {
    /// As in `[accounts.<name>]`.
    pub key: &'static str,
    pub group: Group,
    /// Whether an account of the kind may set the key: the `accepts_*` hooks `check_account`
    /// calls, plus what the kind's own `validate` refuses.
    pub applies: fn(&dyn Provider) -> bool,
    pub edit: FieldEdit,
    /// The value in force, or the kind's default marked as one.
    pub effective: fn(&Account, AccountKind) -> String,
    /// Whether a change must rebuild the live clients on the account.
    pub rebuilds_clients: bool,
}

/// What a row holds in an account, for an editor to start from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Raw {
    Unset,
    Scalar(String),
    List(Vec<String>),
    Pairs(Vec<(String, String)>),
}

fn bool_choices() -> Vec<ChoiceValue> {
    vec![
        ("on", Some(true.into())),
        ("off", Some(false.into())),
        ("default", None),
    ]
}

fn cache_ttl_choices() -> Vec<ChoiceValue> {
    vec![
        ("5m", Some("5m".into())),
        ("1h", Some("1h".into())),
        ("default", None),
    ]
}

fn auth_choices() -> Vec<ChoiceValue> {
    vec![
        ("x-api-key", Some("x-api-key".into())),
        ("bearer", Some("bearer".into())),
        ("default", None),
    ]
}

fn quota_choices() -> Vec<ChoiceValue> {
    vec![("kimi", Some("kimi".into())), ("default", None)]
}

fn non_empty(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        Err("must not be empty".to_string())
    } else {
        Ok(())
    }
}

fn base_url_text(text: &str) -> Result<(), String> {
    crate::core::accounts::check_base_url(text.trim()).map_err(|e| e.to_string())
}

fn env_name(text: &str) -> Result<(), String> {
    let text = text.trim();
    non_empty(text)?;
    if text.chars().any(|c| c.is_whitespace() || c == '=') {
        return Err("an environment variable name has no spaces or `=`".to_string());
    }
    Ok(())
}

fn external(p: &dyn Provider) -> bool {
    p.credential() == CredentialPolicy::ExternalCli
}

fn takes_key(p: &dyn Provider) -> bool {
    matches!(
        p.credential(),
        CredentialPolicy::Required | CredentialPolicy::Optional
    )
}

/// The text a scalar or a collection has in the TOML file, and what to show for an unset key.
pub fn raw(account: &Account, key: &str) -> Raw {
    let scalar = |value: Option<String>| value.map_or(Raw::Unset, Raw::Scalar);
    match key {
        "api_key_env" => scalar(account.api_key_env.clone()),
        "base_url" => scalar(account.base_url.clone()),
        "models" => account.models.clone().map_or(Raw::Unset, Raw::List),
        "wires" => account.wires.as_ref().map_or(Raw::Unset, |wires| {
            Raw::Pairs(
                wires
                    .iter()
                    .map(|(model, wire)| (model.clone(), format!("{wire:?}").to_lowercase()))
                    .collect(),
            )
        }),
        "model_facts" => account.model_facts.as_ref().map_or(Raw::Unset, |facts| {
            Raw::Pairs(facts.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        }),
        "context_tokens" => scalar(account.context_tokens.map(|n| n.to_string())),
        "think" => scalar(account.think.map(|b| b.to_string())),
        "thinking_off" => scalar(account.thinking_off.map(|b| b.to_string())),
        "prompt_caching" => scalar(account.prompt_caching.map(|b| b.to_string())),
        "cache_ttl" => scalar(account.cache_ttl.map(|ttl| {
            match ttl {
                crate::core::config::CacheTtl::FiveMinutes => "5m",
                crate::core::config::CacheTtl::OneHour => "1h",
            }
            .to_string()
        })),
        "context_editing" => account
            .context_editing
            .as_ref()
            .map_or(Raw::Unset, |editing| {
                let mut pairs = vec![("enabled".to_string(), editing.enabled.to_string())];
                for (key, value) in [
                    ("trigger_tokens", editing.trigger_tokens),
                    ("keep", editing.keep),
                    ("clear_at_least_tokens", editing.clear_at_least_tokens),
                ] {
                    if let Some(value) = value {
                        pairs.push((key.to_string(), value.to_string()));
                    }
                }
                if let Some(tools) = &editing.exclude_tools {
                    pairs.push(("exclude_tools".to_string(), tools.join(",")));
                }
                Raw::Pairs(pairs)
            }),
        "quota" => scalar(account.quota.map(|_| "kimi".to_string())),
        "auth" => scalar(account.auth.map(|auth| {
            match auth {
                crate::core::config::AnthropicAuth::XApiKey => "x-api-key",
                crate::core::config::AnthropicAuth::Bearer => "bearer",
            }
            .to_string()
        })),
        "cli_path" => scalar(account.cli_path.as_ref().map(|p| p.display().to_string())),
        "claude_config_dir" => scalar(
            account
                .claude_config_dir
                .as_ref()
                .map(|p| p.display().to_string()),
        ),
        "https_proxy" => scalar(account.https_proxy.clone()),
        "http_proxy" => scalar(account.http_proxy.clone()),
        "no_proxy" => scalar(account.no_proxy.clone()),
        "ca_bundle" => scalar(account.ca_bundle.as_ref().map(|p| p.display().to_string())),
        "client_cert" => scalar(
            account
                .client_cert
                .as_ref()
                .map(|p| p.display().to_string()),
        ),
        "client_key" => scalar(account.client_key.as_ref().map(|p| p.display().to_string())),
        other => panic!("no account key `{other}`"),
    }
}

// A proxy URL may carry credentials in its userinfo, so it is shown redacted; the editor starts
// from the raw value, which is the user's own.
fn redact(url: &str) -> String {
    crate::core::config_catalog::redacted_url(url)
}

fn default_text(kind: AccountKind, key: &str) -> String {
    let provider = kind.provider();
    match key {
        "base_url" => provider
            .default_endpoint()
            .map_or_else(|| "none".to_string(), str::to_string),
        "auth" => "x-api-key".to_string(),
        "prompt_caching" => if provider.default_prompt_caching() {
            "on"
        } else {
            "off"
        }
        .to_string(),
        "cache_ttl" => "5m".to_string(),
        "context_tokens" => DEFAULT_OLLAMA_CONTEXT_TOKENS.to_string(),
        "think" => "the model's own".to_string(),
        "thinking_off" => "the kind's own".to_string(),
        "cli_path" => "claude on PATH".to_string(),
        "claude_config_dir" => "the CLI's own".to_string(),
        "https_proxy" | "http_proxy" | "no_proxy" | "ca_bundle" | "client_cert" | "client_key" => {
            "from [network]".to_string()
        }
        "context_editing" => "off".to_string(),
        "models" => "every model the provider lists".to_string(),
        "api_key_env" => "unset".to_string(),
        _ => "unset".to_string(),
    }
}

fn eff(account: &Account, kind: AccountKind, key: &str) -> String {
    let bool_word = |text: &str| match text {
        "true" => "on".to_string(),
        "false" => "off".to_string(),
        other => other.to_string(),
    };
    match raw(account, key) {
        Raw::Unset => format!("{} (default)", default_text(kind, key)),
        Raw::Scalar(text) if matches!(key, "think" | "thinking_off" | "prompt_caching") => {
            bool_word(&text)
        }
        Raw::Scalar(text) if matches!(key, "https_proxy" | "http_proxy") => redact(&text),
        Raw::Scalar(text) => text,
        Raw::List(list) => {
            let shown: Vec<&str> = list.iter().map(String::as_str).collect();
            format!("{} listed: {}", list.len(), shown.join(", "))
        }
        Raw::Pairs(pairs) if key == "context_editing" => {
            let enabled = pairs.iter().any(|(k, v)| k == "enabled" && v == "true");
            if enabled { "on" } else { "off" }.to_string()
        }
        Raw::Pairs(pairs) => pairs
            .iter()
            .map(|(k, v)| format!("{k} = {v}"))
            .collect::<Vec<_>>()
            .join(", "),
    }
}

macro_rules! field {
    ($key:literal, $group:ident, $applies:expr, $edit:expr, $rebuilds:expr) => {
        FieldRow {
            key: $key,
            group: Group::$group,
            applies: $applies,
            edit: $edit,
            effective: |account, kind| eff(account, kind, $key),
            rebuilds_clients: $rebuilds,
        }
    };
}

pub static FIELDS: &[FieldRow] = &[
    field!(
        "base_url",
        Endpoint,
        |p| !external(p),
        FieldEdit::Text {
            validate: base_url_text
        },
        true
    ),
    field!(
        "auth",
        Endpoint,
        |p| p.accepts_auth(),
        FieldEdit::Choice(auth_choices),
        true
    ),
    field!(
        "quota",
        Endpoint,
        |p| p.accepts_quota(),
        FieldEdit::Choice(quota_choices),
        true
    ),
    field!(
        "api_key_env",
        Credential,
        takes_key,
        FieldEdit::Text { validate: env_name },
        true
    ),
    field!("models", Models, |_| true, FieldEdit::Models, false),
    field!(
        "model_facts",
        Models,
        |p| p.accepts_model_facts(),
        FieldEdit::Map {
            value: MapValue::CatalogId
        },
        true
    ),
    field!(
        "wires",
        Models,
        |p| p.accepts_wires(),
        FieldEdit::Map {
            value: MapValue::WireName
        },
        true
    ),
    field!(
        "prompt_caching",
        Behavior,
        |p| p.accepts_prompt_caching(),
        FieldEdit::Choice(bool_choices),
        true
    ),
    field!(
        "cache_ttl",
        Behavior,
        |p| p.accepts_prompt_caching(),
        FieldEdit::Choice(cache_ttl_choices),
        true
    ),
    field!(
        "context_editing",
        Behavior,
        |p| p.accepts_context_editing(),
        FieldEdit::Table,
        true
    ),
    field!(
        "context_tokens",
        Behavior,
        |p| p.accepts_model_options(),
        FieldEdit::PositiveInt { min: 2048 },
        true
    ),
    field!(
        "think",
        Behavior,
        |p| p.accepts_model_options(),
        FieldEdit::Choice(bool_choices),
        false
    ),
    field!(
        "thinking_off",
        Behavior,
        |p| p.accepts_thinking_off(),
        FieldEdit::Choice(bool_choices),
        true
    ),
    field!("cli_path", Behavior, external, FieldEdit::Path, true),
    field!(
        "claude_config_dir",
        Behavior,
        external,
        FieldEdit::Path,
        true
    ),
    field!(
        "https_proxy",
        Network,
        |p| !external(p),
        FieldEdit::Text {
            validate: non_empty
        },
        true
    ),
    field!(
        "http_proxy",
        Network,
        |p| !external(p),
        FieldEdit::Text {
            validate: non_empty
        },
        true
    ),
    field!(
        "no_proxy",
        Network,
        |p| !external(p),
        FieldEdit::Text {
            validate: non_empty
        },
        true
    ),
    field!(
        "ca_bundle",
        Network,
        |p| !external(p),
        FieldEdit::Path,
        true
    ),
    field!(
        "client_cert",
        Network,
        |p| !external(p),
        FieldEdit::Path,
        true
    ),
    field!(
        "client_key",
        Network,
        |p| !external(p),
        FieldEdit::Path,
        true
    ),
];

pub fn find(key: &str) -> Option<&'static FieldRow> {
    FIELDS.iter().find(|row| row.key == key)
}

/// The text of a choice or scalar `Value`, as [`Raw::Scalar`] spells it.
pub fn value_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.value().clone(),
        other => other.to_string().trim().to_string(),
    }
}

/// The table a `Map` or `Table` editor's name/value pairs stand for, with each value given the
/// type the key takes. An empty list is refused: removing the key is what clears it.
pub fn pairs_to_table(key: &str, pairs: &[(String, String)]) -> Result<Table, String> {
    if pairs.is_empty() {
        return Err("nothing to save; remove the key to clear it".to_string());
    }
    let mut table = Table::new();
    for (name, value) in pairs {
        let (name, value) = (name.trim(), value.trim());
        if name.is_empty() {
            return Err("a name is required".to_string());
        }
        if table.contains_key(name) {
            return Err(format!("`{name}` is listed twice"));
        }
        let typed: Value = match key {
            "wires" => {
                if !["chat", "responses", "messages", "gemini"].contains(&value) {
                    return Err(format!(
                        "`{value}` is not a wire; use chat, responses, messages or gemini"
                    ));
                }
                value.into()
            }
            "model_facts" => {
                non_empty(value).map_err(|e| format!("`{name}`: {e}"))?;
                value.into()
            }
            "context_editing" => match name {
                "enabled" => match value {
                    "true" | "on" => true.into(),
                    "false" | "off" => false.into(),
                    _ => return Err("`enabled` is on or off".to_string()),
                },
                "trigger_tokens" | "keep" | "clear_at_least_tokens" => {
                    let n: u32 = value
                        .parse()
                        .map_err(|_| format!("`{name}` is a whole number"))?;
                    i64::from(n).into()
                }
                "exclude_tools" => {
                    let mut list = toml_edit::Array::new();
                    for tool in value.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                        list.push(tool);
                    }
                    Value::Array(list)
                }
                other => {
                    return Err(format!(
                        "`{other}` is not a context_editing key; use enabled, trigger_tokens, keep, clear_at_least_tokens or exclude_tools"
                    ));
                }
            },
            other => return Err(format!("`{other}` takes no table")),
        };
        table.insert(name, toml_edit::Item::Value(typed));
    }
    Ok(table)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::*;
    use crate::core::config::{
        AnthropicAuth, CacheTtl, ContextEditing, QuotaKind, Wire, check_account,
    };
    use crate::core::config_scope::schema::schema_nodes;
    use crate::core::providers::{self, BaseUrlPolicy};

    #[test]
    fn every_account_field_but_kind_has_exactly_one_row() {
        let nodes = schema_nodes();
        let keys: Vec<String> = nodes
            .iter()
            .filter_map(|(path, _)| path.strip_prefix("accounts.*."))
            .filter(|rest| !rest.contains('.'))
            .map(str::to_string)
            .collect();
        assert!(keys.iter().any(|k| k == "kind"), "{keys:?}");
        for key in keys.iter().filter(|k| *k != "kind") {
            let rows = FIELDS.iter().filter(|row| row.key == key).count();
            assert_eq!(rows, 1, "`{key}` has {rows} rows");
        }
        for row in FIELDS {
            assert!(keys.iter().any(|k| k == row.key), "`{}` is no key", row.key);
        }
        assert_eq!(FIELDS.len(), keys.len() - 1);
    }

    // A Unix-style literal has no drive letter, so the loader rejects it on Windows.
    fn abs(name: &str) -> PathBuf {
        std::env::temp_dir().join(name)
    }

    fn sample(account: &mut Account, key: &str) {
        match key {
            "api_key_env" => account.api_key_env = Some("SOME_KEY".into()),
            "base_url" => account.base_url = Some("https://example.com".into()),
            "models" => account.models = Some(vec!["m".into()]),
            "wires" => account.wires = Some(BTreeMap::from([("m".to_string(), Wire::Chat)])),
            "model_facts" => {
                account.model_facts = Some(BTreeMap::from([(
                    "prod-opus".to_string(),
                    "claude-opus-5-5".to_string(),
                )]))
            }
            "context_tokens" => account.context_tokens = Some(4096),
            "think" => account.think = Some(false),
            "thinking_off" => account.thinking_off = Some(false),
            "prompt_caching" => account.prompt_caching = Some(true),
            "cache_ttl" => account.cache_ttl = Some(CacheTtl::OneHour),
            "context_editing" => {
                account.context_editing = Some(ContextEditing {
                    enabled: true,
                    ..ContextEditing::default()
                })
            }
            "quota" => account.quota = Some(QuotaKind::Kimi),
            "auth" => account.auth = Some(AnthropicAuth::Bearer),
            "cli_path" => account.cli_path = Some(abs("claude")),
            "claude_config_dir" => account.claude_config_dir = Some(abs("claude-config")),
            "https_proxy" => account.https_proxy = Some("http://proxy:1".into()),
            "http_proxy" => account.http_proxy = Some("http://proxy:1".into()),
            "no_proxy" => account.no_proxy = Some("localhost".into()),
            "ca_bundle" => account.ca_bundle = Some(abs("ca.pem")),
            "client_cert" | "client_key" => {
                account.client_cert = Some(abs("cert.pem"));
                account.client_key = Some(abs("key.pem"));
            }
            other => panic!("no sample for `{other}`"),
        }
    }

    #[test]
    fn applies_agrees_with_the_settings_loader_for_every_kind() {
        for name in providers::names() {
            let kind = AccountKind::named(name);
            let provider = kind.provider();
            let url = (provider.base_url_policy() == BaseUrlPolicy::Required)
                .then(|| "https://example.com".to_string());
            let base = Account::new(kind, url);
            check_account("acct", &base)
                .unwrap_or_else(|e| panic!("the base account of `{name}` is invalid: {e:?}"));
            for row in FIELDS {
                let mut account = base.clone();
                sample(&mut account, row.key);
                let accepted = check_account("acct", &account).is_ok();
                assert_eq!(
                    accepted,
                    (row.applies)(provider),
                    "`{}` on kind `{name}`: loader {:?}",
                    row.key,
                    check_account("acct", &account)
                );
            }
        }
    }

    #[test]
    fn pairs_become_typed_tables() {
        let table = pairs_to_table(
            "context_editing",
            &[
                ("enabled".into(), "on".into()),
                ("keep".into(), "5".into()),
                ("exclude_tools".into(), "a, b".into()),
            ],
        )
        .unwrap();
        assert_eq!(table.get("enabled").unwrap().as_bool(), Some(true));
        assert_eq!(table.get("keep").unwrap().as_integer(), Some(5));
        assert_eq!(
            table
                .get("exclude_tools")
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(pairs_to_table("wires", &[("m".into(), "nope".into())]).is_err());
        assert!(pairs_to_table("wires", &[]).is_err());
        assert!(
            pairs_to_table(
                "model_facts",
                &[("a".into(), "b".into()), ("a".into(), "c".into())]
            )
            .is_err()
        );
    }
}

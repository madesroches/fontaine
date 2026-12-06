use super::load::{EnvLookup, LoadParams};
use super::settings::{Account, AccountKind, GuardianProfile, Scanner};
use super::{Config, ConfigError};
use crate::core::credentials;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Guardian {
    pub model: Option<String>,
    pub profile: GuardianProfile,
    pub timeout_secs: u64,
    pub confidence_threshold: f64,
    pub cache: bool,
    pub scanner: Scanner,
    pub scanner_command: Option<String>,
    pub scanner_model_path: Option<String>,
    /// The variable holding the Hugging Face token. Always set, so the shell and hook
    /// environments are scrubbed of it whatever `scanner` is.
    pub scanner_hf_token_env: String,
    /// Set only by the user file; see [`GuardianComposition`].
    pub composition: Option<GuardianComposition>,
    /// A shared project file asked for shadow mode, which no other scope can undo.
    pub composition_shadow_forced: bool,
}

/// The merged `[guardian.composition]`.
#[derive(Clone, Debug, PartialEq)]
pub struct GuardianComposition {
    pub preset: Option<String>,
    /// The script path as written.
    pub script: Option<String>,
    /// The script's text, read when the configuration is checked.
    pub script_source: Option<String>,
    /// `<account>/<model>`: the default model of every read.
    pub model: Option<String>,
    pub shadow: bool,
    pub timeout_ms: u64,
    pub params: BTreeMap<String, serde_json::Value>,
    pub reads: BTreeMap<String, CompositionRead>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompositionRead {
    pub model: Option<String>,
    pub prompt: crate::guardian::Prompt,
    pub question: crate::guardian::Question,
}

impl GuardianComposition {
    /// The model label a read uses: its own, else the composition's.
    pub fn read_model<'a>(&'a self, read: &'a CompositionRead) -> Option<&'a str> {
        read.model.as_deref().or(self.model.as_deref())
    }

    /// Every distinct `<account>/<model>` the composition reads with, sorted.
    pub fn models(&self) -> Vec<String> {
        let mut models: std::collections::BTreeSet<String> = self
            .reads
            .values()
            .filter_map(|read| self.read_model(read))
            .map(str::to_owned)
            .collect();
        if self.preset.is_some() {
            models.extend(self.model.clone());
        }
        models.into_iter().collect()
    }

    /// The spec the composition compiles from. `accounts` say which backend each read model's
    /// account is; an account that is not configured, or of another kind, is read over Ollama,
    /// and [`check_composition`] is what refuses it.
    pub fn spec(
        &self,
        accounts: &BTreeMap<String, Account>,
    ) -> Result<crate::guardian::composition::CompositionSpec, ConfigSpecError> {
        use crate::guardian::composition::{CompositionSpec, Script};
        let script = match (&self.preset, &self.script_source) {
            (Some(name), _) => Script::Preset(name.clone()),
            (None, Some(source)) => Script::Source(source.clone()),
            (None, None) => {
                return Err(ConfigSpecError {
                    key: "guardian.composition.script".into(),
                    message: "the script was not loaded".into(),
                });
            }
        };
        let params = composition_params(&self.params)?;
        let kinds: BTreeMap<String, crate::guardian::BackendKind> = accounts
            .iter()
            .filter_map(|(name, account)| Some((name.clone(), backend_of(account.kind)?)))
            .collect();
        let mut reads = BTreeMap::new();
        for (name, read) in &self.reads {
            let Some(model) = self.read_model(read) else {
                return Err(ConfigSpecError {
                    key: format!("guardian.composition.reads.{name}.model"),
                    message: "requires `model`, here or on `[guardian.composition]`".into(),
                });
            };
            let account = model.split_once('/').map_or("", |(account, _)| account);
            reads.insert(
                name.clone(),
                crate::guardian::Read {
                    model: model.to_owned(),
                    prompt: read.prompt,
                    question: read.question,
                    backend: kinds
                        .get(account)
                        .copied()
                        .unwrap_or(crate::guardian::BackendKind::Ollama),
                },
            );
        }
        Ok(CompositionSpec {
            script,
            model: self.model.clone().unwrap_or_default(),
            reads,
            params,
            shadow: self.shadow,
            kinds,
        })
    }
}

/// What a screen read over an account of `kind` is asked through; `None` for a kind that cannot
/// serve one.
pub fn backend_of(kind: AccountKind) -> Option<crate::guardian::BackendKind> {
    match kind.as_str() {
        "ollama" => Some(crate::guardian::BackendKind::Ollama),
        "openrouter" => Some(crate::guardian::BackendKind::SystemOne),
        _ => None,
    }
}

/// The `/v1/systemone` URL of a hosted screen account: its `base_url`, which also serves chat,
/// else the kind's default, with `systemone` joined on.
pub fn systemone_endpoint(account: &Account) -> Result<url::Url, String> {
    let base = account
        .base_url
        .as_deref()
        .filter(|u| !u.is_empty())
        .or_else(|| account.kind.provider().default_endpoint())
        .ok_or("the account has no `base_url`")?;
    let parsed = url::Url::parse(base).map_err(|e| format!("`base_url` is not a URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
        return Err("the guardian composition requires an http or https URL with a host".into());
    }
    url::Url::parse(&format!("{}/systemone", base.trim_end_matches('/')))
        .map_err(|e| format!("`base_url` is not a URL: {e}"))
}

/// The key of a hosted screen account, or why none resolves. Config loading and the reader's
/// construction both resolve through here, so they cannot disagree.
pub(crate) fn screen_key(
    name: &str,
    account: &Account,
    env: EnvLookup<'_>,
    stored: &credentials::Credentials,
    can_login: bool,
) -> Result<String, String> {
    use crate::core::credentials::StoredCredential;
    use crate::core::models::{Credential, credential};
    match credential(name, account, env, stored) {
        Credential::Found(StoredCredential::ApiKey(key)) => Ok(key),
        Credential::Found(_) | Credential::NoSource => Err(if can_login {
            format!(
                "account `{name}` has no OpenRouter key; set `api_key_env` in [accounts.{name}] or run `/login {name}`"
            )
        } else {
            // Startup fails here, so `/login` is unreachable.
            format!(
                "account `{name}` has no OpenRouter key; set `api_key_env` in [accounts.{name}], or fix or remove [guardian.composition]"
            )
        }),
        Credential::Unresolved(why) => Err(format!("account `{name}`: {why}")),
    }
}

/// The values a script or preset receives as `params`.
pub(super) fn composition_params(
    params: &BTreeMap<String, serde_json::Value>,
) -> Result<BTreeMap<String, crate::guardian::composition::Param>, ConfigSpecError> {
    use crate::guardian::composition::Param;
    let mut out = BTreeMap::new();
    for (key, value) in params {
        let param = match value {
            serde_json::Value::Number(n) => Param::Number(n.as_f64().unwrap_or(f64::NAN)),
            serde_json::Value::String(text) => Param::Str(text.clone()),
            serde_json::Value::Bool(b) => Param::Bool(*b),
            _ => {
                return Err(ConfigSpecError {
                    key: format!("guardian.composition.params.{key}"),
                    message: "must be a number, a string or a boolean".into(),
                });
            }
        };
        out.insert(key.clone(), param);
    }
    Ok(out)
}

/// A composition key that cannot be turned into a spec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigSpecError {
    pub key: String,
    pub message: String,
}

impl std::fmt::Display for ConfigSpecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.key, self.message)
    }
}

impl std::error::Error for ConfigSpecError {}

/// Each read's default time limit.
pub const DEFAULT_SCREEN_TIMEOUT_MS: u64 = 2_000;

/// The variable `scanner_hf_token_env` names when the user sets none.
pub const DEFAULT_HF_TOKEN_ENV: &str = "HF_TOKEN";

/// Scanner settings come only from the user file, so that is where a bad combination is
/// reported. Kept out of `validate_values` so the examples in the docs load under any feature set.
pub(super) fn check_scanner(guardian: &Guardian, user_path: &Path) -> Result<(), ConfigError> {
    let bad = |key: &str, message: &str| Err(ConfigError::invalid(user_path, key, message));
    match guardian.scanner {
        Scanner::Command
            if guardian
                .scanner_command
                .as_deref()
                .is_none_or(str::is_empty) =>
        {
            bad(
                "guardian.scanner_command",
                "`scanner = \"command\"` requires `scanner_command`",
            )
        }
        Scanner::Pg2 if !cfg!(feature = "pg2") => bad(
            "guardian.scanner",
            "`scanner = \"pg2\"` needs a build with the `pg2` feature; release binaries include it, \
             a source build needs `--features pg2`",
        ),
        _ => Ok(()),
    }
}

/// The composition comes only from the user file, so that is where an invalid one is reported. It
/// must name exactly one of a preset and a script, read with models on Ollama or OpenRouter accounts, and
/// compile; a configured composition that cannot be built stops startup rather than vanishing.
/// `user_path` names the file in errors, and a relative script path resolves against `config_dir`.
pub fn check_composition(
    config: &mut Config,
    user_path: &Path,
    config_dir: &Path,
) -> Result<(), ConfigError> {
    let forced = config.guardian.composition_shadow_forced;
    let Some(composition) = &mut config.guardian.composition else {
        return Ok(());
    };
    let bad = |key: &str, message: &str| Err(ConfigError::invalid(user_path, key, message));
    match (&composition.preset, &composition.script) {
        (Some(_), Some(_)) => {
            return bad(
                "guardian.composition.script",
                "set exactly one of `preset` and `script`",
            );
        }
        (None, None) => {
            return bad(
                "guardian.composition.preset",
                "set one of `preset` and `script`",
            );
        }
        _ => {}
    }
    if composition.preset.is_some() && !composition.reads.is_empty() {
        return bad(
            "guardian.composition.reads",
            "a preset declares its own reads; `reads` is for scripts",
        );
    }
    if composition.preset.is_some() && composition.model.is_none() {
        return bad(
            "guardian.composition.model",
            "the composition requires `model`",
        );
    }
    if forced {
        composition.shadow = true;
    }
    if let Some(script) = &composition.script {
        let file = config_dir.join(script);
        let text = std::fs::read_to_string(&file).map_err(|e| {
            ConfigError::invalid(
                user_path,
                "guardian.composition.script",
                format!(
                    "cannot read {}: {}",
                    file.display(),
                    crate::tools::error_chain::chain(&e)
                ),
            )
        })?;
        composition.script_source = Some(text);
    }
    let spec = composition
        .spec(&config.accounts)
        .map_err(|e| ConfigError::invalid(user_path, &e.key, &e.message))?;
    let models = spec.read_models().map_err(|e| {
        ConfigError::invalid(user_path, composition_key(composition, &e), &e.message)
    })?;
    for model in models {
        let key = model_key(composition, &model);
        let account = model.split_once('/').map_or("", |(a, _)| a);
        let Some(configured) = config.accounts.get(account) else {
            return bad(&key, &format!("account `{account}` is not configured"));
        };
        match backend_of(configured.kind) {
            Some(crate::guardian::BackendKind::Ollama) => {
                if let Some(base) = configured.base_url.as_deref().filter(|u| !u.is_empty()) {
                    let usable = url::Url::parse(base)
                        .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
                    if !usable {
                        return bad(
                            &format!("accounts.{account}.base_url"),
                            "the guardian composition requires an http or https URL with a host",
                        );
                    }
                }
            }
            Some(crate::guardian::BackendKind::SystemOne) => {
                let endpoint = systemone_endpoint(configured).map_err(|e| {
                    ConfigError::invalid(user_path, format!("accounts.{account}.base_url"), e)
                })?;
                if !crate::guardian::systemone::key_may_travel(&endpoint) {
                    return bad(
                        &format!("accounts.{account}.base_url"),
                        "the guardian composition sends the account's key only over https or to a loopback host",
                    );
                }
            }
            None => {
                return bad(
                    &key,
                    &format!("account `{account}` is not of kind = \"ollama\" or \"openrouter\""),
                );
            }
        }
    }
    crate::guardian::composition::Composition::compile(spec, Vec::new()).map_err(|e| {
        ConfigError::invalid(user_path, composition_key(composition, &e), &e.message)
    })?;
    Ok(())
}

/// A hosted screen model needs its account's key now, not at the first call: `check_composition`
/// lacks the environment and the stored credentials, so this runs after it. A key that does not
/// resolve stops startup rather than quietly leaving the screen unable to read.
pub(super) fn check_composition_credentials(
    config: &Config,
    user_path: &Path,
    params: &LoadParams<'_>,
) -> Result<(), ConfigError> {
    let Some(composition) = &config.guardian.composition else {
        return Ok(());
    };
    let spec = composition
        .spec(&config.accounts)
        .map_err(|e| ConfigError::invalid(user_path, &e.key, &e.message))?;
    let models = spec.read_models().map_err(|e| {
        ConfigError::invalid(user_path, composition_key(composition, &e), &e.message)
    })?;
    let mut stored = None;
    for model in models {
        let account = model.split_once('/').map_or("", |(a, _)| a);
        let Some(configured) = config.accounts.get(account) else {
            continue;
        };
        if backend_of(configured.kind) != Some(crate::guardian::BackendKind::SystemOne) {
            continue;
        }
        if stored.is_none() {
            stored = Some(credentials::Credentials::load(params.data_dir)?);
        }
        let stored = stored.as_ref().expect("the credentials were just loaded");
        screen_key(account, configured, params.env, stored, false).map_err(|message| {
            ConfigError::invalid(user_path, model_key(composition, &model), message)
        })?;
    }
    Ok(())
}

/// The settings key that supplies a read model: the read's own `model`, else the section's.
fn model_key(composition: &GuardianComposition, model: &str) -> String {
    composition
        .reads
        .iter()
        .find(|(_, read)| read.model.as_deref() == Some(model))
        .map_or_else(
            || "guardian.composition.model".to_owned(),
            |(name, _)| format!("guardian.composition.reads.{name}.model"),
        )
}

/// The settings key a composition build error points at.
fn composition_key(
    composition: &GuardianComposition,
    error: &crate::guardian::composition::CompositionError,
) -> String {
    match (&error.key, composition.preset.is_some()) {
        (Some(key), true) => format!("guardian.composition.params.{key}"),
        (Some(key), false) => format!("guardian.composition.reads.{key}"),
        (None, true) => "guardian.composition.preset".to_owned(),
        (None, false) => "guardian.composition.script".to_owned(),
    }
}

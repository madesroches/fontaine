# Provider Connector Dedup Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/857

## Overview

`openai.rs` and `gemini.rs` are the same provider twice, differing only in the rig client type
and the catalog vendor id; the `list()` body is copied into eight providers; and "this kind
requires a `base_url`" is stated once as `BaseUrlPolicy::Required` (read only by the TUI dialog)
and again as a hand-written check in two `validate()` impls. This refactor folds the two
connectors into one generic client, extracts a `list_ids` helper, and makes `check_account`
enforce `BaseUrlPolicy::Required` so the policy is the single source of truth. No behavior change
beyond the wording of one error message (see Decisions).

## Current State

- `rust/fontaine-sdk/src/core/providers/openai.rs` and `gemini.rs`: each has a `connect` that
  builds `OpenAIConfig` / `GeminiConfig` from `ctx.api_key()` and `ctx.base_url()` and connects it
  to `caused_client(ctx.network)`, and a `Connected(Client)` whose `completion` attaches
  `unlisted_facts(vendor(V), model)` to the wire, whose `catalog_vendor` returns `vendor(V)`, and
  whose `list` maps `list_models()` to ids. `V` is `"openai"` / `"gcp.gemini"`.
  `gemini::Connected` is `pub(super)` but nothing outside `gemini.rs` uses it.
- rig 0.46: `OpenAI::list_models` and `Gemini::list_models` (like Anthropic's, Ollama's) return
  `Result<rig_core::model::ModelList, ProviderError>`. The completion wires differ
  (`openai::wire::route::Route` vs `gemini::completion::GenerateContent`), each with its own
  inherent `with_facts`; rig has no trait over them.
- `list()` body `self.<client>.list_models().await.map_err(Box::new)?` + `data → id` map at
  `anthropic.rs:233`, `gemini.rs:60`, `kimi.rs:83`, `ollama.rs:264`, `openai.rs:60`,
  `openai_compatible.rs:99`, `openrouter.rs:126`, `opencode_go.rs:231`.
- `BaseUrlPolicy` (`providers/mod.rs:72`) is read by `fontaine-tui/src/provider_dialog.rs`
  (lines 417, 463, 721, 918) only. `OpenAiCompatible::validate` (`openai_compatible.rs:41`) and
  `Databricks::validate` (`databricks.rs:108`) each repeat the missing/empty check; Databricks
  then checks the URL is a bare origin and runs `check_model_facts`.
- `check_account` (`core/config.rs:1749`) is the shared shape check for the settings loader and
  `accounts::build` (provider dialog); it ends by calling `provider.validate(account)` and
  prefixing the key with `accounts.<name>.`.

## Design

### Shared simple connector — new `providers/simple.rs`

```rust
/// A rig client whose account needs nothing beyond a key, an optional base URL and the
/// catalog's facts for unlisted models.
pub(super) trait SimpleClient: Send + Sync + 'static {
    fn completion_with(&self, model: &str, facts: Option<ModelFacts>) -> DynModel<Completion>;
    fn list_models(&self) -> BoxFuture<'_, Result<ModelList, ProviderError>>;
}

pub(super) struct SimpleConnected<C> { client: C, vendor: ProviderId }

impl<C: SimpleClient> AccountClient for SimpleConnected<C> {
    completion  -> client.completion_with(model, unlisted_facts(vendor.clone(), model))
    catalog_vendor -> Some(vendor.clone())
    list -> list_ids(client.list_models())
}
```

`SimpleClient` is implemented for `rig_core::providers::openai::OpenAI` and
`rig_core::providers::gemini::Gemini` in `simple.rs` (each body is the existing two-line
`completion` + `with_facts`). `OpenAi::connect` / `Gemini::connect` keep building their own config
(the config types differ and are three lines each) and return
`Arc::new(SimpleConnected::new(client, vendor("openai")))`. The `Provider` impls (name,
credential, default endpoint) stay in their files; the `Connected` structs are deleted.

If `ProviderId` is `Copy`, drop the `.clone()`s; the implementer follows the type.

### `list_ids` helper — `providers/mod.rs`

```rust
pub(crate) async fn list_ids(
    listing: impl Future<Output = Result<ModelList, ProviderError>>,
) -> Result<Vec<String>, Box<ProviderError>>
```

Each of the eight `list()` bodies becomes `list_ids(self.<client>.list_models()).boxed()`.

### One `base_url` check — `config.rs::check_account`

Just before `provider.validate(account)`:

```rust
if provider.base_url_policy() == BaseUrlPolicy::Required
    && account.base_url.as_deref().is_none_or(str::is_empty)
{
    return Err((format!("accounts.{name}.base_url"),
                format!("required for kind = \"{}\"", provider.name())));
}
```

`OpenAiCompatible::validate` is deleted (back to the trait default). `Databricks::validate` keeps
its origin-shape and `model_facts` checks but no longer reports a missing URL: when `base_url` is
absent or empty it skips the shape check (check_account has already refused it) and goes on to
`check_model_facts`. The `Provider::validate` doc drops "a required `base_url`" from its example
list, and `BaseUrlPolicy`'s doc says it is also enforced on load, not only asked by the dialog.

## Implementation Steps

1. Add `list_ids` to `providers/mod.rs`; switch the eight `list()` bodies to it.
2. Add `providers/simple.rs` (`SimpleClient`, impls for `OpenAI` and `Gemini`,
   `SimpleConnected`), register `mod simple;` in `mod.rs`.
3. Rewrite `openai.rs` and `gemini.rs` to use `SimpleConnected`; delete both `Connected` structs.
4. Add the `BaseUrlPolicy::Required` check in `check_account`; delete
   `OpenAiCompatible::validate`; drop the missing-URL branch from `Databricks::validate`; update
   the two doc comments.
5. Update `databricks.rs`'s `validate_wants_the_workspace_origin` unit test: the `None` / `""`
   cases now pass `Databricks.validate` (they are refused by `check_account`, which the
   integration tests cover). Add unit tests listed below.
6. Run fmt, clippy, tests.

## Files to Modify

- `rust/fontaine-sdk/src/core/providers/mod.rs`
- `rust/fontaine-sdk/src/core/providers/simple.rs` (new)
- `rust/fontaine-sdk/src/core/providers/{openai,gemini}.rs`
- `rust/fontaine-sdk/src/core/providers/{anthropic,kimi,ollama,openai_compatible,openrouter,opencode_go}.rs`
- `rust/fontaine-sdk/src/core/providers/databricks.rs`
- `rust/fontaine-sdk/src/core/config.rs`

## Trade-offs

- **A local `SimpleClient` trait vs a macro.** A macro would expand to the same two structs and
  hide them; a trait keeps one `AccountClient` impl that the compiler checks once. rig offers no
  common trait over the two clients, so a two-method adapter trait is the smallest bridge.
- **Folding `connect` too.** The config types (`OpenAIConfig`, `GeminiConfig`) have no common
  trait either; sharing `connect` would need a third adapter method for three lines each. Kept
  per-provider.
- **Enforcing the policy in `check_account` vs in a `Provider::validate` default.** A default
  would be overridden (and so lost) by every kind with its own `validate`, which is exactly
  Databricks; `check_account` is the one place every account passes through on both load and the
  dialog.

## Decisions

- 2026-12-04: Databricks' missing-`base_url` error becomes the generic `required for kind =
  "databricks"`, losing the inline "the workspace origin, such as `https://<workspace>`" hint;
  the dialog asks for the URL, `docs/providers.md` and `docs/configuration.md` describe it, and a
  wrong shape still gets the origin hint from `Databricks::validate`.

## Documentation

None: no user-visible behavior changes (`docs/configuration.md:196` and `docs/providers.md`
already say `base_url` is required for these two kinds). CHANGELOG entry under internal changes
is added by the PR step if the changelog tracks refactors.

## Testing Strategy

Unit tests (in `simple.rs` and `config.rs`'s test module):

- `list_ids` maps a `ModelList` of two entries to their ids in order, and passes a
  `ProviderError` through boxed.
- `SimpleConnected::catalog_vendor` returns the vendor it was built with (openai and gemini).
- `check_account` refuses an `openai-compatible` and a `databricks` account with no `base_url`
  and with `base_url = ""`, with key `accounts.<name>.base_url` and a message containing
  `required`; accepts a `Fixed` kind (`openai`) and an `Optional` kind (`ollama`) without one.
- `Databricks.validate` still refuses a path, a query and a non-URL; accepts an absent URL.

Existing coverage that must stay green unchanged: `tests/providers.rs`
(`openai_compatible_still_needs_a_base_url`, `databricks_wants_the_workspace_origin_and_names_the_key`),
`tests/account_ops.rs::build_runs_the_checks_the_loader_runs`, and the `tests/models.rs` /
cassette runs that drive `openai` and `gemini` accounts through listing and completion over
wiremock — those exercise the new `SimpleConnected` end to end.

## Open Questions

None.

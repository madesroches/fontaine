# DeepSeek Account Kind Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1126

## Overview

Add a first-class `deepseek` account kind for DeepSeek's own API (`https://api.deepseek.com`),
so a `deepseek/<model>` account is priced from rig's `deepseek` catalog vendor and gets that
vendor's model facts (context window, output limit, effort levels) instead of the
`openai-compatible` fallbacks. DeepSeek's Chat Completions reply carries no cost field, so the
catalog is the only price source; the `openai-compatible` kind names a vendor the catalog does
not have, which leaves every call in `unpriced_tokens`, keeps `[agents]` cost caps off,
`--max-budget-usd` a usage error and OTel `cost_usd` absent.

## Current State

- Cost reaches the ledger through rig's `Usage.cost`, from the provider's own reply or from the
  catalog for the reply's `(provider, model)`
  (`rig-core-0.47.2/src/operation/completion.rs:547-565`, `:1140-1152`). The lookup asks the
  built-in catalog for the wire's descriptor name under the requested model
  (`rig-core-0.47.2/src/catalog/facts.rs:103-113`).
- The provider registry is one `Provider` impl per module plus one line in `PROVIDERS`
  (`rust/fontaine-sdk/src/core/providers/mod.rs:531-542`); config validation
  (`core/config/validate.rs`), the accounts screen (`core/account_fields.rs`) and the unknown-kind
  error all derive the kind list from it.
- `openai-compatible` connects on `Dialect::gateway("openai-compatible", "", "")`
  (`core/providers/gateway.rs:12`), a name the catalog has no vendor for, so `Usage.cost` is
  `None`, `ModelHandle::priced()` is false (`core/models.rs:493`), `Bucket::add` files the tokens
  under `unpriced_tokens` (`core/usage_ledger.rs:110-115`), and `/cost`, the agents panel and
  telemetry show no dollars. `model_facts` and BYO pricing are not available on that kind.
- rig 0.47.2 already has the DeepSeek dialect (`rig-core-0.47.2/src/providers/openai/wire/dialects.rs:77-98`,
  re-exported as `rig_core::providers::openai::wire::DEEPSEEK`): provider name `deepseek`,
  base URL `https://api.deepseek.com`, DeepSeek's body rewrite, strict tools under `/beta`,
  `reasoning_content` as the reasoning field, and a registered, `catalog_priced` dialect. Its
  catalog vendor `deepseek` lists `deepseek-flash` (1,048,576-token context, 393,216-token output
  cap, reasoning effort levels `low`/`high`/`max` and a toggle, cost input 0.15 / output 0.6 /
  reasoning 0.6 / cache_read 0.003 per million tokens), the deprecated `deepseek-v4-flash`, and
  `deepseek-v4-pro`.
- The DeepSeek reply's `usage` carries only tokens: `prompt_tokens` (equal to
  `prompt_cache_hit_tokens` + `prompt_cache_miss_tokens`), `completion_tokens`, `total_tokens`,
  `prompt_tokens_details.cached_tokens`, `completion_tokens_details.reasoning_tokens`. rig's Chat
  wire already reads `prompt_cache_hit_tokens` as cached input
  (`rig-core-0.47.2/src/providers/openai/wire/chat.rs:1889-1930`), and `Pricing::cost` charges
  uncached input, cache reads and output at their own rates.
- DeepSeek's API rejects `tool_choice` `required`/named while thinking is enabled (HTTP 400) and
  thinks by default; `thinking: {"type": "disabled"}` (or `reasoning_effort: "none"`) turns it off.
  rig's DeepSeek rewrite drops a forced `tool_choice` unless `thinking.type` is `disabled`
  (`chat.rs:672-695`). The guardian and scanner force a named `submit` call, so without a
  thinking-off parameter a DeepSeek model that thinks by default cannot give a verdict.

## Design

**New module `rust/fontaine-sdk/src/core/providers/deepseek.rs`** implementing `Provider`:

```text
name()               -> "deepseek"
credential()         -> CredentialPolicy::Required            // key or /login credential
base_url_policy()    -> BaseUrlPolicy::Optional               // base_url overrides the default
default_endpoint()   -> Some("https://api.deepseek.com")
billing()            -> Billing::Catalog (the default)        // a bill, not an estimate
```

`connect` builds `OpenAIConfig::with_key(&rig_core::providers::openai::wire::DEEPSEEK,
ctx.api_key().unwrap_or_default()).with_route(Route::Chat)`, applies `with_base_url` when the
account sets `base_url`, and connects through `ctx.http()`. The dialect supplies the default base
URL, bearer auth and the DeepSeek body/reasoning quirks; the client is registered under the
dialect name `deepseek`, so the reply fold prices it from the `deepseek` catalog vendor.

`Connected` (an `AccountClient`) mirrors `openrouter`'s:

- `completion(model)` builds `self.client.completion(model)`, takes the `OpenAiWire::Chat` wire,
  and wraps the result in `Model::new(chat, routed.transport).erase()`. `guardian_completion`
  keeps the default (same completion). No `CacheWire`: DeepSeek caches prefixes itself and
  accepts no cache markers. An unlisted id gets no derived facts: every listed `deepseek` id
  either carries a release letter (`deepseek-v4-flash`, `deepseek-v4-flash-vision-exp`,
  `deepseek-v4-pro`) or no version token at all (`deepseek-flash`), so `derived_facts::shape` is
  `None` and there is nothing to derive from. It stays unlisted, with no price, no
  `facts_notice`, and `turn_max_tokens(None)` falling back to `FALLBACK_MAX_OUTPUT_TOKENS`.
- `thinking_off(_model)` returns `Some(json!({"thinking": {"type": "disabled"}}))`, like
  `opencode-go`'s Chat wire. It rides only the guardian's and scanner's forced-call requests
  (`core/agent/setup.rs:89`, `core/goal.rs:1262`), never the main agent's, so the main model keeps
  its own thinking default. It keeps the forced `submit` call intact through rig's DeepSeek
  rewrite; a model or endpoint that refuses the field hits the guardian's existing
  retry-without-the-parameter path. No `accepts_thinking_off()`: the parameter is unconditional
  for this vendor's forced calls and the kind takes no `thinking_off` key, matching `opencode-go`
  (the config key is not part of the issue).
- `catalog_vendor()` returns `Some(vendor("deepseek"))` — its ids are that vendor's. No
  `facts_notice` override: the default derives nothing for this vendor's ids, so an unlisted id
  gets no notice.
- `list()` is `list_ids(self.client.list_models()).boxed()` (DeepSeek's `GET /models`).

**Registry.** One module declaration and one line in `PROVIDERS`, after `openai-compatible` and
before `kimi`:

```text
&openai_compatible::OpenAiCompatible,
&deepseek::DeepSeek,
&kimi::Kimi,
```

Nothing else enumerates kinds by hand: config validation, the account fields and the accounts
screen's add flow (`BaseUrlPolicy::Optional` asks for a base URL but does not require it), the
unknown-kind error and the settings schema all read the registry and the `Provider` flags.

## Implementation Steps

1. Add `rust/fontaine-sdk/src/core/providers/deepseek.rs` with the `Provider` and `AccountClient`
   impls above, plus a unit test for the `thinking_off` value.
2. Declare `pub mod deepseek;` and register `&deepseek::DeepSeek` in
   `rust/fontaine-sdk/src/core/providers/mod.rs`.
3. Extend the kind tables in `rust/fontaine-sdk/tests/providers.rs`:
   - `every_kind_but_the_arbitrary_gateway_names_a_catalog_vendor`: `"deepseek" => Some("deepseek")`.
   - Add `"deepseek"` to the refused-key kind lists in
     `wires_belong_to_the_multi_wire_kinds_only`, `model_facts_belong_to_anthropic_and_databricks_and_must_resolve`,
     `prompt_caching_keys_belong_to_the_kinds_that_accept_them`, `context_editing_belongs_to_anthropic_and_is_checked`,
     `model_options_belong_to_ollama_only`, `auth_belongs_to_anthropic_only`,
     `quota_belongs_to_openai_compatible_only`; add `("deepseek", false)` to
     `prompt_caching_defaults_per_kind`; add a `thinking_off` refusal check for `deepseek`.
4. Add `rust/fontaine-sdk/tests/deepseek.rs` (wiremock) pinning the behaviour described under
   Testing Strategy, including the `openai-compatible` account at the same endpoint staying
   unpriced.
5. Documentation and changelog as listed under Documentation.

## Files to Modify

- `rust/fontaine-sdk/src/core/providers/deepseek.rs` (new)
- `rust/fontaine-sdk/src/core/providers/mod.rs`
- `rust/fontaine-sdk/tests/deepseek.rs` (new)
- `rust/fontaine-sdk/tests/providers.rs`
- `docs/providers.md`, `docs/configuration.md`, `docs/guardian.md`, `docs/telemetry.md`,
  `docs/tui.md`, `CHANGELOG.md`

## Trade-offs

- **A dedicated kind, not BYO pricing or a `model_facts` extension on `openai-compatible`.**
  BYO pricing on unpriced gateways was declined (#351), and `model_facts` maps limits, not prices.
  The `deepseek` kind prices the vendor's own API from the catalog rig already ships, as #331 did
  for `openrouter`.
- **Not routed through `openrouter` or `kind = "openai"`.** OpenRouter's catalog prices are its
  own, and `openai` speaks the Responses API under the `openai` vendor, which lists no DeepSeek
  ids.
- **`BaseUrlPolicy::Optional`, not `Fixed`.** The kind is the DeepSeek API with its documented
  default endpoint; `base_url` still reaches a proxy or a regional host, and the accounts screen
  offers the field without requiring it.
- **Thinking off for forced calls only.** The parameter is sent on the guardian's and scanner's
  forced-call requests, which DeepSeek otherwise refuses while thinking; the main agent's
  requests keep the model's default thinking. The `thinking_off` config key stays out of scope
  (a follow-up can add it if an account needs to silence it, as #741 did for `openrouter`).
- **No `CacheWire`, no `ReasoningPartsWire`.** DeepSeek caches by prefix on its own and streams
  reasoning as `reasoning_content`, not as Anthropic-style content parts; those wrappers exist
  for gateway kinds and would be no-ops or noise here.
- **`openai-compatible` at `api.deepseek.com` is untouched.** That configuration keeps working
  exactly as before (unpriced, no rewrite); it is only no longer the only way to point at
  DeepSeek. The docs say which kind prices and gets catalog facts.

## Documentation

- `docs/providers.md`: add a `deepseek` comparison row (`Chat Completions`,
  `https://api.deepseek.com`, required key, priced) in registry order, a `## \`deepseek\``
  section with a minimal TOML example, and an "Easily confused choices" bullet:
  `deepseek` or `openai-compatible` at DeepSeek (only `deepseek` prices and gets catalog facts).
  The existing test `the_provider_guide_covers_every_registered_kind_in_registry_order` enforces
  the row and section order.
- `docs/configuration.md`: add `deepseek` to the `kind` row's list; add a provider-table row
  (Chat Completions, `https://api.deepseek.com`, required); add `deepseek` to the
  required-credential sentence in "Where a credential comes from"; add it to the list of kinds
  whose models are a catalog vendor's in "Model discovery"; note that its models are priced and
  `--max-budget-usd` and the cost caps apply.
- `docs/guardian.md`: extend the sentence that names the kinds where Fontaine turns thinking off
  on the guardian's and scanner's forced calls — add `deepseek`, with
  `{"thinking": {"type": "disabled"}}` — and the no-catalog-match list stays as it is (that list
  is about the validated-guardian default, not pricing).
- `docs/telemetry.md`: in the `fontaine.cost.usage` paragraph, name a `deepseek` account as priced
  from its vendor's catalog entry alongside the `openrouter` sentence, and leave every existing
  unpriced list unchanged.
- `docs/tui.md`: add `deepseek` to the kinds the add-account flow asks for an optional base URL.
- `CHANGELOG.md`: entry under `[Unreleased]` → `Added`.

## Testing Strategy

Unit and integration tests only; no live DeepSeek key is needed for CI.

- `rust/fontaine-sdk/tests/deepseek.rs` (wiremock), on a `deepseek` account whose `base_url`
  points at the mock:
  - **Reply to priced usage.** The mock answers `POST /chat/completions` with a token-only
    DeepSeek reply (`prompt_tokens` 1000 of which `prompt_cache_hit_tokens` 200 and
    `prompt_cache_miss_tokens` 800, `completion_tokens` 500, `total_tokens` 1500,
    `prompt_tokens_details.cached_tokens` 200, `completion_tokens_details.reasoning_tokens`).
    Assert the resolved handle is `priced()`, `cost_basis() == CostBasis::Billed`, and the
    reply's `usage.cost` is `Some` with `total` equal to the catalog rates applied to uncached
    input, cache reads and output (the `Billed` basis is what leaves `cost.basis` unset in
    telemetry), and `cached_input_tokens == Some(200)`.
  - **Catalog facts.** `deepseek/deepseek-flash` resolves with context window 1,048,576, output
    limit 393,216 and non-empty effort levels, `facts_notice == None`, and
    `turn_max_tokens(None) == Some(393_216)`; the request body carries the model id and the
    bearer key on `/chat/completions`.
  - **Unlisted id stays unlisted.** An id the catalog does not list, such as
    `deepseek-v4.1-flash`, resolves with no facts, `!priced()`, `facts_notice == None`, and
    `turn_max_tokens(None) == Some(FALLBACK_MAX_OUTPUT_TOKENS)`.
  - **`openai-compatible` unchanged.** The same mock behind an `openai-compatible` account:
    `!priced()`, `cost_basis() == CostBasis::Billed`, reply `usage.cost == None`. `kimi` is
    untouched and its existing tests stay green.
  - **Guardian forced call.** A DeepSeek handle's `thinking_off` is
    `{"thinking": {"type": "disabled"}}`; adjudicating through the guardian on that handle sends
    `thinking` and a named `submit` `tool_choice` in the same body (rig's DeepSeek rewrite keeps
    the forced choice only when thinking is disabled).
- `rust/fontaine-sdk/tests/providers.rs`: the per-kind config-shape tables above — `deepseek`
  parses with and without `base_url`, accepts no kind-specific keys (`wires`, `model_facts`,
  `prompt_caching`, `cache_ttl`, `context_editing`, `context_tokens`, `think`, `thinking_off`,
  `auth`, `quota`, `cli_path`), has no prompt-caching default and names the `deepseek` vendor.
- `rust/fontaine-sdk/tests/docs.rs`: `the_provider_guide_covers_every_registered_kind_in_registry_order`
  covers the new provider-guide section and row; the existing docs TOML-block check validates the
  new example.
- The `account_fields.rs` test `applies_agrees_with_the_settings_loader_for_every_kind` iterates
  the registry and covers the new kind's field shape automatically.

## Manual Verification

With a DeepSeek key (`kind = "deepseek"`, `api_key_env = "DEEPSEEK_API_KEY"`, main and guardian
model `…/deepseek-flash`), run `fontaine -p "say hi"` and check `total_cost_usd` in the result is
a number rather than null and `/cost` shows dollars with no `unpriced tok`; a second run shows
cache-read tokens priced at the cache-read rate. This is a live-endpoint check (a real provider
and real money) no unit test can stand in for, and a wrong price would otherwise be silent.

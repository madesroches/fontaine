# DeepSeek Account Kind Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1126

## Overview

Add a first-class `deepseek` account kind for DeepSeek's own API (`https://api.deepseek.com`),
so a `deepseek/<model>` account is priced from rig's `deepseek` catalog vendor and gets that
vendor's model facts (context window, output limit, effort levels) instead of the
`openai-compatible` fallbacks. DeepSeek's Chat Completions reply carries no cost field, so the
catalog is the only price source, and the kind applies DeepSeek's documented peak/off-peak rate
tiers per request: rig's `deepseek` rows carry the off-peak rates, peak is twice off-peak on
every line, and Chinese public holidays are not accounted for; the `openai-compatible` kind
names a vendor the catalog does not have, which leaves every call in `unpriced_tokens`, keeps
`[agents]` cost caps off, `--max-budget-usd` a usage error and OTel `cost_usd` absent.

## Current State

- Cost reaches the ledger through rig's `Usage.cost`, from the provider's own reply or from the
  catalog for the reply's `(provider, model)`
  (`rig-core-0.47.2/src/operation/completion.rs:547-565`, `:1140-1152`). The lookup asks the
  built-in catalog for the wire's descriptor name under the requested model
  (`rig-core-0.47.2/src/catalog/facts.rs:103-113`).
- The provider registry is one `Provider` impl per module plus one line in `PROVIDERS`
  (`rust/fontaine-sdk/src/core/providers/mod.rs:531-542`); config validation
  (`core/config/validate.rs`), the accounts screen's kind list (`core/accounts.rs::kinds()`) and its
  field table (`core/account_fields.rs`), and the unknown-kind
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
  reasoning 0.6 / cache_read 0.003 per million tokens), the deprecated `deepseek-v4-flash` and
  `deepseek-v4-flash-vision-exp`, and `deepseek-v4-pro`.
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
- **Peak/off-peak pricing.** DeepSeek documents two rate tiers: peak hours are 01:00–04:00 and
  06:00–10:00 UTC, Monday–Friday; all other hours (weekends in full) are off-peak. Peak rates are
  exactly twice off-peak on every line (cache hit, cache miss, output) for all four catalog rows
  (both model families). rig's `deepseek` catalog rows carry the off-peak rates (`deepseek-flash`:
  input 0.15, cache_read 0.003, output 0.6 per 1M — the documented off-peak figures), and the API
  reports no tier: the reply `usage` is token counts only, and `service_tier` on the Responses API
  is a request field, not a discount flag. So the kind applies the factor itself.

  A wire wrapper around the DeepSeek `Chat` wire, in `deepseek.rs`, selects the facts the reply
  is priced from per request. `Model::open` in `rig-core-0.47.2/src/driver.rs` calls
  `wire.describe()` once per request and builds the fold from `describe.facts`, and `Fold::pricing`
  (`rig-core-0.47.2/src/operation/completion.rs`) prices usage from those facts; `chat.with_facts`
  binds one spec per model handle, so it cannot follow the clock across a long session.

  At model construction (`completion(model)`) both fact sets are built: the off-peak
  `ModelFacts` the built-in catalog gives the `deepseek` spec for `model`, and a peak
  `ModelFacts` from the same spec with all four `Pricing` rates doubled (`Pricing` is
  `#[non_exhaustive]`; build it with `Pricing::new(input, output).with_cache_read(..)`
  `.with_cache_write(..)`), backed by a once-built (`OnceLock`) clone of `Catalog::builtin()`
  whose `deepseek` vendor rows are all doubled — the peak facts bind the spec's own id, so a peak
  request whose id resolves only through the catalog's snapshot rule is priced from the doubled
  catalog. For an id the catalog does not list, both sets are
  `ModelFacts::default()` (no price, no facts), preserving the "unlisted id stays unlisted"
  behavior.

  `describe(&self)` on the wrapper returns `Descriptor { facts: Some(<peak or off-peak>),
  ..self.inner.describe() }`, chosen by the instant the request is sent: peak iff the UTC weekday
  is Monday–Friday and the UTC time of day is in [01:00, 04:00) or [06:00, 10:00). The UTC
  weekday and time of day are computed with `jiff` (already a dependency of the crate). The wire
  holds an `Arc<dyn schedule::Clock>` (`crate::core::schedule::{Clock, SystemClock}`) defaulting to
  `SystemClock`, so the in-module tests pin the instant with `crate::core::schedule::ManualClock`.
  The wrapper and `Connected` stay private to the module (`struct Connected`, as in its sibling
  modules) and are not public SDK surface, so the clock-pinned wiremock cases live in a
  `#[cfg(test)] mod tests` inside `deepseek.rs` and build them directly; `tests/deepseek.rs` is
  limited to registry-reachable, tier-independent assertions.

  The tier rule lives once, in `deepseek.rs`: `pub(crate) fn is_peak(at: SystemTime) -> bool` is
  the UTC weekday/time-of-day test above, and `pub(crate) fn doubled(pricing: Pricing) -> Pricing`
  rebuilds all four lines at twice their rate. The wire wrapper picks its fact set with `is_peak`,
  and the telemetry rule below reads the same two functions, so the ledger and the exported cost
  cannot drift apart.

  **Telemetry follows the same tier.** `providers::billed_price(provider: &str, model: &str, at:
  SystemTime) -> Option<Pricing>` sits next to `listed_price` in `core/providers/mod.rs`:
  `listed_price(provider, model)`, doubled through `deepseek::doubled` when `provider` is
  `deepseek` and `deepseek::is_peak(at)`, and returned unchanged for every other provider (the
  factor is 2 during peak for `deepseek`, 1 otherwise). `listed_price` stays a pure catalog lookup.
  `cost_usd` in `rust/fontaine/src/telemetry/span_bridge.rs` calls `billed_price(provider, model,
  SystemTime::now())` instead of `listed_price(provider, model)`, so the `fontaine.cost.usage`
  figure and the `api_request` event's `cost_usd` land in the tier the wall clock is in at export
  rather than always the off-peak rate. A call exported across a tier boundary is priced at its
  export instant, not its request instant; the ledger is unaffected, because it is priced per
  request from the wire's own facts.
- `thinking_off(_model)` returns `Some(json!({"thinking": {"type": "disabled"}}))`, like
  `opencode-go`'s Chat wire. It rides only the five `handle.thinking_off` call sites —
  `core/agent/setup.rs:89` (guardian), `core/scanner_stage.rs:70` (the `llm` scanner),
  `core/goal.rs:1262` (the goal evaluator's judge), `core/project_env.rs:644` (the environment
  scan) and `core/user_hooks/transport.rs:332` (the prompt-hook judge) — never the main agent's,
  so the main model keeps its own thinking default. It keeps the forced `submit` call intact
  through rig's DeepSeek rewrite; a model or endpoint that refuses the field hits the guardian's
  existing retry-without-the-parameter path. No `accepts_thinking_off()`: the parameter is
  unconditional for this vendor's forced calls and the kind takes no `thinking_off` key, matching
  `opencode-go`.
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
   impls above, the peak/off-peak pricing wire wrapper (private, like its sibling modules), the
   crate-visible `is_peak` and `doubled` tier helpers the telemetry path also reads, plus a
   `#[cfg(test)] mod tests` with unit tests for the `thinking_off` value and the tier boundaries
   and wiremock cases that build the private wrapper/`Connected` directly and pin the instant with
   `crate::core::schedule::ManualClock` to assert the off-peak cost and the exact peak doubling.
2. Declare `pub mod deepseek;` and register `&deepseek::DeepSeek` in
   `rust/fontaine-sdk/src/core/providers/mod.rs`.
3. Add `pub fn billed_price(provider: &str, model: &str, at: SystemTime) -> Option<Pricing>` next
   to `listed_price` in `rust/fontaine-sdk/src/core/providers/mod.rs` — `listed_price` doubled
   through `deepseek::doubled` when `provider` is `deepseek` and `deepseek::is_peak(at)`, the
   listed price otherwise — with the unit test below pinning it at a peak and an off-peak instant.
   Switch `cost_usd` in `rust/fontaine/src/telemetry/span_bridge.rs` from
   `listed_price(provider, model)` to `billed_price(provider, model, SystemTime::now())` and add
   the export-side test below.
4. Extend the kind tables in `rust/fontaine-sdk/tests/providers.rs`:
   - `every_kind_but_the_arbitrary_gateway_names_a_catalog_vendor`: `"deepseek" => Some("deepseek")`.
   - Add `"deepseek"` to the refused-key kind lists in
     `wires_belong_to_the_multi_wire_kinds_only`, `model_facts_belong_to_anthropic_and_databricks_and_must_resolve`,
     `prompt_caching_keys_belong_to_the_kinds_that_accept_them`, `context_editing_belongs_to_anthropic_and_is_checked`,
     `model_options_belong_to_ollama_only`, `auth_belongs_to_anthropic_only`,
     `quota_belongs_to_openai_compatible_only`; add `("deepseek", false)` to
     `prompt_caching_defaults_per_kind`; add a `thinking_off` refusal check for `deepseek`.
5. Add `rust/fontaine-sdk/tests/deepseek.rs` (wiremock) pinning the registry-reachable,
   tier-independent behaviour described under Testing Strategy, including the `openai-compatible`
   account at the same endpoint staying unpriced.
6. Documentation and changelog as listed under Documentation.

## Files to Modify

- `rust/fontaine-sdk/src/core/providers/deepseek.rs` (new)
- `rust/fontaine-sdk/src/core/providers/mod.rs` (`billed_price`, next to `listed_price`)
- `rust/fontaine/src/telemetry/span_bridge.rs` (`cost_usd` reads `billed_price`)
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
- **No `CacheWire`, no `ReasoningPartsWire`.** DeepSeek caches by prefix on its own and streams
  reasoning as `reasoning_content`, not as Anthropic-style content parts; those wrappers exist
  for gateway kinds and would be no-ops or noise here.
- **`openai-compatible` at `api.deepseek.com` is untouched.** That configuration keeps working
  exactly as before (unpriced, no rewrite); it is only no longer the only way to point at
  DeepSeek. The docs say which kind prices and gets catalog facts.

## Documentation

- `docs/providers.md`: add a `deepseek` comparison row (Service `DeepSeek API`, Wire `Chat
  Completions`, Endpoint `https://api.deepseek.com`, Credential required, Pricing priced, Notable
  think off on forced calls) in registry order, a `## \`deepseek\`` section with a minimal TOML example, and
  an "Easily confused choices" bullet:
  `deepseek` or `openai-compatible` at DeepSeek (only `deepseek` prices and gets catalog facts).
  The `## \`deepseek\`` section also says the kind prices DeepSeek's documented peak/off-peak
  tiers (peak is twice the catalog's off-peak rates) and that Chinese public holidays are not
  accounted for. The existing test `the_provider_guide_covers_every_registered_kind_in_registry_order`
  enforces the section order and the row's presence.
- `docs/configuration.md`: add `deepseek` to the `kind` row's list; add a provider-table row
  (Chat Completions, `https://api.deepseek.com`, required); add `deepseek` to the
  required-credential sentence in "Where a credential comes from"; add it to the list of kinds
  whose models are a catalog vendor's in "Model discovery"; note that its models are priced and
  `--max-budget-usd` and the cost caps apply, and say there that the kind prices DeepSeek's
  documented peak/off-peak tiers (peak is twice the catalog's off-peak rates) and that Chinese
  public holidays are not accounted for.
- `docs/guardian.md`: extend the sentence that names the kinds where Fontaine turns thinking off
  on the guardian's and scanner's forced calls — add `deepseek`, with
  `{"thinking": {"type": "disabled"}}` — and the no-catalog-match list stays as it is (that list
  is about the validated-guardian default, not pricing).
- `docs/telemetry.md`: in the `fontaine.cost.usage` paragraph, name a `deepseek` account as priced
  from its vendor's catalog entry alongside the `openrouter` sentence, and leave every existing
  unpriced list unchanged; say there that the kind prices DeepSeek's documented peak/off-peak
  tiers (peak is twice the catalog's off-peak rates), that the exported `cost_usd` — the
  `fontaine.cost.usage` figure and the `api_request` event's `cost_usd`, both computed at export
  from the catalog — follows the same peak/off-peak tier, and that Chinese public holidays are not
  accounted for.
- `docs/tui.md`: add `deepseek` to the kinds the add-account flow asks for an optional base URL.
- `CHANGELOG.md`: entry under `[Unreleased]` → `Added`.

## Testing Strategy

Unit and integration tests only; no live DeepSeek key is needed for CI.

- In-module `#[cfg(test)] mod tests` in `core/providers/deepseek.rs`:
  - Unit test for the tier function at every boundary edge on a weekday (00:59 vs 01:00, 03:59 vs
    04:00, 05:59 vs 06:00, 09:59 vs 10:00 UTC) and at 02:00 UTC on a Saturday and a Sunday
    (off-peak).
  - Wiremock cases building the private wrapper/`Connected` directly with
    `crate::core::schedule::ManualClock`, pinned to an off-peak instant and to a peak instant:
    the off-peak instant prices `usage.cost.total` at the documented off-peak total (the catalog
    rates applied to uncached input, cache reads and output), and the peak instant prices it at
    exactly twice that.
- `rust/fontaine-sdk/tests/deepseek.rs` (wiremock), on a `deepseek` account whose `base_url`
  points at the mock, tier-independent assertions only:
  - **Reply to priced usage.** The mock answers `POST /chat/completions` with a token-only
    DeepSeek reply (`prompt_tokens` 1000 of which `prompt_cache_hit_tokens` 200 and
    `prompt_cache_miss_tokens` 800, `completion_tokens` 500, `total_tokens` 1500,
    `prompt_tokens_details.cached_tokens` 200, `completion_tokens_details.reasoning_tokens`).
    Assert the resolved handle is `priced()`, `cost_basis() == CostBasis::Billed`, the reply's
    `usage.cost` is `Some` (the `Billed` basis is what leaves `cost.basis` unset in telemetry),
    and `cached_input_tokens == Some(200)`. The exact tier totals live in the in-module tests.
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
- Telemetry cost path:
  - Unit test in `core/providers/mod.rs` pinning `billed_price("deepseek", "deepseek-flash", at)`
    at a peak instant and an off-peak instant: the off-peak instant returns the catalog's
    `listed_price` entry, the peak instant returns exactly twice it on every line, another
    provider's `billed_price` equals its `listed_price` at both instants, and an id the catalog
    does not list is `None` at both.
  - Unit test in `rust/fontaine/src/telemetry/span_bridge.rs` for `cost_usd`: on
    `deepseek/deepseek-flash` it returns one of the two totals the shared rule can give for the
    current instant — the off-peak total or twice it, never anything else — and on a
    non-`deepseek` model it equals the figure `listed_price` gives, unchanged. (`cost_usd` reads
    `SystemTime::now()` itself, so it cannot be pinned to an instant; the pinned peak and off-peak
    figures are the `billed_price` test's.)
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
model `…/deepseek-flash`), run `fontaine -p "say hi"` twice and confirm the key is accepted, the
reply shape matches what rig parses (`prompt_cache_hit_tokens` present and non-zero on the second
call), and `total_cost_usd` comes back as a number. Compare the catalog's off-peak figures against
DeepSeek's published price sheet. This is a live-endpoint check (a real provider and real money)
no unit test can stand in for, and a wrong price would otherwise be silent.

## Decisions

- AFK: 2026-12-31 — Chinese public holidays are not accounted for in DeepSeek's peak/off-peak
  pricing: a weekday holiday inside a peak window is priced at the peak rate. DeepSeek publishes
  no holiday feed and the API reports no tier.
- AFK: 2026-12-31 — The telemetry cost path shares the peak/off-peak rule instead of carrying a
  billed cost or tier on the span: `providers::billed_price(provider, model, at)` doubles the
  listed price for `deepseek` inside a peak window through the same `is_peak` helper the pricing
  wire uses (unchanged for every other provider), `listed_price` stays a pure catalog lookup, and
  `span_bridge::cost_usd` calls `billed_price` with `SystemTime::now()`. No span schema or
  exporter changes, and the exported figure never reports the off-peak rate during peak hours; a
  call exported across a tier boundary is priced at its export instant, which the ledger's
  per-request price is not.
- Implementation: the guardian's forced call on the Chat wire sends `tool_choice = "required"`,
  not a `submit`-named object (rig's extractor forces the call that way), so the integration test
  asserts `"required"` beside `thinking`; disabling thinking keeps the forced choice through
  DeepSeek's body rewrite either way.

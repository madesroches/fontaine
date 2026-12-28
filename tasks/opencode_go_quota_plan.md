# OpenCode Go Subscription Quota Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1051

## Overview

An `opencode-go` account shows its Go subscription allowances — the 5-hour, weekly and monthly
windows — in the status bar, in the custom status line input and in headless
`result.account_usage`, with no config key. The gateway exposes them at an account endpoint
(`GET https://opencode.ai/zen/go/v1/usage`) that returns per-window percent used and a reset
time; Fontaine reads it with the account's sign-in. Billing is unchanged: `opencode-go` stays
`Billing::Unpriced` and no dollar figure is derived.

## Current State

- `QuotaSource` (`rust/fontaine-sdk/src/core/quota.rs:34`) exposes `name()` and `fetch()`; a
  fetch with no windows means "no data", and the `QuotaPoller` refreshes every 60 s, keeps the
  last good value for 10 minutes and publishes failures for the once-per-account warning.
  Every display surface already consumes `AccountUsage`/`QuotaWindow` (`QuotaWindow` is
  `{label, used_ratio, reset_at}`, `Quota.windows` longest-period first).
- Two sources exist: `KimiQuota` (`providers/kimi_quota.rs`, `GET <base>/usages`, wired in
  `providers/kimi.rs:80` and for `openai-compatible` with `quota = "kimi"`) and
  `claude_subscription::Usage` (`providers/claude_subscription/usage.rs`, fed by the CLI's
  `rate_limit_event` frames).
- `AccountClient::quota_source()` defaults to `None` (`providers/mod.rs:369`).
  `OpencodeGo::connect` (`providers/opencode_go.rs:97`) builds `GoClient` (`:203`) with a
  process-shared `TokenSource::shared` sign-in, a `Decoration` carrying the user agent and the
  `x-opencode-session` header from `ctx.session_id`, and four wire clients; it never overrides
  `quota_source()`, so `run.rs::account_usage` (`:224`) and the TUI's `sync_usage`
  (`fontaine-tui/src/ui/mod.rs:475`) get nothing to fetch.
- Headless `result.account_usage` has a schema (`docs/schemas/headless-v1.schema.json:405`)
  whose `label` is a free string and whose windows are `{label, used_percentage, resets_at}`,
  so the Go windows need no schema or serialization change.

## Design

### The endpoint

The OpenCode Go usage endpoint is `GET https://opencode.ai/zen/go/v1/usage`, the same endpoint
the oh-my-pi harness polls (`packages/ai/src/usage/opencode-go.ts`,
`packages/ai/test/opencode-go-usage.test.ts` at the tip of `can1357/oh-my-pi`); its reply
fixture is captured there from a live account (2026-08-12):

```json
{"usage": {
  "rolling": {"status": "ok", "percent": 12, "resetsAt": "2026-08-12T15:09:04.847Z"},
  "weekly":  {"status": "ok", "percent": 8,  "resetsAt": "2026-08-17T00:00:00.847Z"},
  "monthly": {"status": "rate-limited", "percent": 100, "resetsAt": "2026-08-19T00:31:53.847Z"}
}}
```

Per window: `status` is `"ok"` or `"rate-limited"`, `percent` a number 0–100, `resetsAt` an ISO
timestamp computed server-side. The monthly window anchors on the subscription anniversary, not
a rolling 30 days. The account endpoint lives on the `opencode.ai` host even though inference
moved to `/inference/go`, so it is reached with the account's existing sign-in bearer token
(the same `TokenSource` the completion wires use, refreshing as needed), the Fontaine user
agent, and an `x-opencode-session` header — the gateway rejects requests without one.

### URL resolution

`usage_url(base_url: Option<&str>) -> String` in `providers/opencode_go_quota.rs`:

- unset or empty → `https://opencode.ai/zen/go/v1/usage`;
- a `base_url` whose host is `opencode.ai` (the default
  `https://opencode.ai/inference/go` or any first-party prefix) → the same default;
- any other host (a custom gateway standing in for Go) → the base URL with trailing `/` and a
  trailing `/v1` stripped, plus `/v1/usage`.

This mirrors the upstream harness's own normalization; the custom-gateway case is what the
integration tests mount (`<server>/v1/usage`).

### Source and parser

`rust/fontaine-sdk/src/core/providers/opencode_go_quota.rs`:

```text
pub struct GoQuota {
    client: reqwest::Client,                       // reqwest_client(network), like KimiQuota
    url: String,                                   // usage_url(base_url)
    headers: Vec<(HeaderName, HeaderValue)>,       // the x-opencode-session header, when any
    token: Arc<TokenSource>,
    timeout: Duration,                             // 10 s, test-overridable under cfg(test)
}

impl GoQuota {
    pub fn new(network: &LoadedNetwork, base_url: Option<&str>,
               headers: Vec<(HeaderName, HeaderValue)>, token: Arc<TokenSource>)
        -> Result<Self, RuntimeError>;
}

impl QuotaSource for GoQuota {
    fn name(&self) -> &str { "opencode-go" }
    fn fetch(&self) -> BoxFuture<'_, Result<Quota, RuntimeError>>;
}

pub fn parse_usage(body: &str) -> Result<Quota, RuntimeError>;   // pure
```

`fetch`:

1. `self.token.token().await`, a sign-in error wrapped with `RuntimeError::caused("could not
   read the opencode-go sign-in", e)` so the chain keeps the `/login` instruction;
2. `GET self.url` with `.timeout(self.timeout)`, `Authorization: Bearer <token>`,
   `User-Agent: FONTAINE_USER_AGENT`, and the held session header(s);
3. non-2xx → `Err("the quota endpoint replied <status>")` — the status only, never the token or
   the body;
4. the body through `parse_usage`.

`parse_usage` mirrors `kimi_quota::parse_usages` (each window parsed independently, a bad entry
left out, nothing usable is an error) with the upstream client's strictness on the fields:

- `usage.monthly`, `usage.weekly`, `usage.rolling`, in that order, become windows labelled
  `month`, `7d`, `5h` (longest period first, matching Kimi's labels);
- `status` must be `"ok"` or `"rate-limited"`, else the window is left out;
- `percent` must be a finite JSON number in `0..=100`; `used_ratio` is `percent / 100.0`, and
  `1.0` when `status` is `"rate-limited"` (the gateway says the window is spent; the display
  model has only the ratio);
- `resetsAt`, when a string that parses as `jiff::Timestamp`, becomes `reset_at`; missing or
  unparseable leaves `reset_at` `None` (a bad timestamp never drops the window's percentage);
- no usable window (including a non-JSON body or a payload with no `usage` object) →
  `Err("the quota reply has no usable window")`.

### Wiring

In `OpencodeGo::connect` (`opencode_go.rs:97`): hoist the `TokenSource::shared` call into a
binding, keep the session header list built today, build
`Arc<GoQuota>` from `ctx.network`, `ctx.base_url()`, the same header list and the same token
source (mapping `GoQuota::new`'s error through `ctx.error`), store it on `GoClient`, and
override `GoClient::quota_source()` to return `Some(self.quota.clone())`. No `Provider` or
config surface changes: like the `kimi` and `claude-subscription` kinds, the quota is built in
and needs no `quota` key. The poller, TUI segments, guardian dedupe, headless `account_usage`
and JSON shape all work off the existing `QuotaSource` contract unchanged.

## Implementation Steps

1. `rust/fontaine-sdk/src/core/providers/opencode_go_quota.rs` (new): `usage_url`,
   `parse_usage`, `GoQuota`, `impl QuotaSource`, module tests (below).
2. `rust/fontaine-sdk/src/core/providers/opencode_go.rs`: register the module, build the
   `GoQuota` in `connect`, add `quota: Arc<GoQuota>` to `GoClient`, override `quota_source()`.
3. `rust/fontaine-sdk/tests/opencode_go.rs`: a resolved `opencode-go` handle carries a quota
   source and fetching it hits the mock gateway's `/v1/usage` with the account's bearer token,
   user agent and `x-opencode-session`.
4. `rust/fontaine/tests/opencode_go_headless.rs`: end-to-end headless cases (main and guardian).
5. Docs and changelog (below).

## Files to Modify

- `rust/fontaine-sdk/src/core/providers/opencode_go_quota.rs` (new)
- `rust/fontaine-sdk/src/core/providers/opencode_go.rs`
- `rust/fontaine-sdk/tests/opencode_go.rs`
- `rust/fontaine/tests/opencode_go_headless.rs`
- `docs/providers.md`, `docs/tui.md`, `docs/headless.md`, `docs/configuration.md`, `CHANGELOG.md`

## Trade-offs

- **The provider endpoint vs summing per-call `usage.opencode.allowance` locally:** the endpoint
  exists and reportedly returns authority percentages and reset times, so the locally summed
  estimate — which would drift from the server's rounding and window boundaries — is not built.
  `GoClient` still drops the per-call allowance block when unpriced.
- **Mirror the upstream client's URL normalization vs always using the first-party URL:** a
  custom `base_url` gateway may serve the same endpoint under its own prefix; the default host
  is special-cased to `https://opencode.ai/zen/go/v1/usage` and every other host keeps its
  prefix, as the upstream harness does.
- **Prefixed custom path (`/v1/usage`) vs appending `/usage` to the base:** the upstream client
  strips a trailing `/v1` and appends `/v1/usage`, so a gateway configured as
  `https://host/opencode-go/v1` and one as `https://host/opencode-go` resolve to the same place.
- **Built in vs a `quota` key:** the request carries the account's own sign-in to the same host
  the completion calls already go to, so it adds no destination and no credential; `kimi` and
  `claude-subscription` are built in for the same reason and `quota = "kimi"` stays
  `openai-compatible`-only.

## Decisions

- The Go usage endpoint exists (the upstream harness's `GET /zen/go/v1/usage`, reply captured
  2026-08-12), so the issue's endpoint path is taken and the per-call local-accumulation
  fallback is not built.
- The quota fetch reuses the account's OAuth `TokenSource` bearer (the sign-in the completion
  wires already send to `opencode.ai`) rather than a separate key or API-key login; if the
  account endpoint rejects that token, the fetch fails as a quota error and the segment stays
  hidden, with no effect on turns or the guardian.

## Documentation

- `docs/providers.md`: the provider table's `opencode-go` row gains "quota display" in Notable;
  the `## opencode-go` section says the account shows its 5-hour, weekly and monthly Go usage in
  the status bar with no `quota` key, read from `https://opencode.ai/zen/go/v1/usage` with the
  account's sign-in (a custom `base_url` reads `<base>/v1/usage`).
- `docs/tui.md` ("Subscription quota"): an `opencode-go` account needs no `quota` key and adds
  `opencode-go · 5h 12% (15:09) · 7d 8% (Mon) · month 100% (Aug 19)`, read from the gateway
  with the account's sign-in, refreshed every minute like the others; no data or a failed fetch
  means no segment.
- `docs/headless.md`: the `account_usage` row lists `opencode-go` alongside `kimi` and `claude`
  as a source that needs no `quota` key.
- `docs/configuration.md`: the flat-rate quota paragraph names `opencode-go` and its endpoint
  next to `kimi`.
- `CHANGELOG.md`: Added entry under `[Unreleased]`.

## Testing Strategy

- Unit (`providers/opencode_go_quota.rs`):
  - `parse_usage`: the captured payload → `[month 1.0 (reset), 7d 0.08 (reset), 5h 0.12 (reset)]`
    in that order; `rate-limited` with a lower percent → `1.0`; a missing window is left out;
    an unknown `status`, a non-number or out-of-range `percent` drops that window; a bad
    `resetsAt` loses only the reset; `{}`, `{"usage":{}}` and non-JSON → `Err`.
  - `usage_url`: `None` and `https://opencode.ai/inference/go` (with and without `/v1`) →
    `https://opencode.ai/zen/go/v1/usage`; `https://gateway.example/opencode-go/v1` and
    `https://gateway.example/opencode-go/` → `https://gateway.example/opencode-go/v1/usage`.
  - `wiremock`: `GET /v1/usage` on a custom base, `Authorization: Bearer <token>` taken through
    an expired token's refresh (a fake `Refresher` records one refresh and the request carries
    the new token), the Fontaine user agent, `x-opencode-session` present when a session was
    supplied and absent otherwise, non-2xx → error text with the status and not the token, a
    sign-in failure → error without any request, a delayed reply → timeout (test-only short
    timeout).
- Integration (`rust/fontaine-sdk/tests/opencode_go.rs`): a resolved handle's `quota` is
  present and its fetch returns three windows from the mock gateway, with the session's bearer,
  UA and `x-opencode-session: SESSION`.
- End to end (`rust/fontaine/tests/opencode_go_headless.rs`): `fontaine -p --output-format
  stream-json` on an `opencode-go` main account (stored sign-in, mock gateway and `/v1/usage`)
  → `result.account_usage` is one entry `{role: main, account: go, label: opencode-go,
  windows: [month, 7d, 5h]}` validated against the headless schema, and the usage request on
  the mock carried the bearer, UA and session header; a second case with the guardian on an
  `opencode-go` account (main on a scripted `openai-compatible` account answering text, so the
  guardian never adjudicates) → one `role: guardian` entry. No live API.

## Manual Verification

1. On a machine with an OpenCode Go subscription signed in (`/login go`), run
   `cargo run -p fontaine`, select a Go model, and within a minute confirm the bar shows
   `opencode-go · 5h N% (…) · 7d N% (…) · month N% (…)` matching the OpenCode console's Go
   allowance, and that `cargo run -p fontaine -- -p --output-format stream-json "hi"` reports the
   same windows under `result.account_usage`. Not automated: it needs a live subscription, and
   it confirms the console access token is accepted by `/zen/go/v1/usage` and that the live
   reply matches the captured fixture the parser tests pin.

## Open Questions

- Does the account endpoint accept the console access token Fontaine's sign-in stores? The same
  token authorizes inference on the same host, and the manual step above settles it; a
  rejection would surface as a hidden segment plus one warning, and would need a token-exchange
  step added to `GoRefresher`.

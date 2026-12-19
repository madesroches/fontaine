# rmcp 3.16 Upgrade Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1023

## Overview

Bump `rmcp` from `=3.14.0` to `=3.16.0`, the latest 3.x on crates.io. The issue reports two
`mcp_oauth.rs` tests failing on 3.16 because the stored bearer token is no longer sent. The cause
is a deliberate rmcp security change, not a regression, so nothing is reported upstream. Fontaine's
OAuth wiring needs no code change. The test fixtures must record the authorization server the
way every real login does.

## Root Cause

The rmcp 3.16.0 changelog lists "*(auth)* discard stored tokens when the authorization server's
issuer can't be confirmed" (rust-sdk #1677). In `AuthorizationManager::initialize_from_store`
(rmcp `src/transport/auth.rs`):

- 3.14 compared `StoredCredentials::issuer` with the current metadata's `issuer` only when *both*
  were `Some`. A stored entry without an issuer was kept.
- 3.16 keeps stored tokens only when `StoredCredentials::recorded_for(metadata.issuer,
  metadata.token_endpoint)` is `Some(true)`. A stored entry with `issuer: None` gives `None`, so
  the credentials are cleared (or reduced to the client ID for a CIMD client) and
  `initialize_from_store` returns `false`. `refresh_token` applies the same check and returns
  `AuthorizationRequired`.

Both failing tests build `StoredCredentials` from JSON with no `issuer` field:
`stored_credentials()` in `rust/fontaine-sdk/tests/mcp_oauth.rs:61` and the inline JSON in
`an_expired_token_is_refreshed_before_it_is_sent`. So rmcp clears the store before the first
request, and no `Authorization` header goes out. This was verified locally: with `rmcp =3.16.0`
and only an `issuer` added to the two fixtures, all four `mcp_oauth` tests pass. The fixture
issuers were `<server>/token` for the first test (no AS metadata mounted, so the legacy fallback
names the token endpoint) and `server.uri()` for the second (matching its mounted metadata).

The other 3.15/3.16 auth changes do not affect Fontaine's wiring:

- Well-known metadata is read before the resource is probed (#1634).
- Every metadata URL's issuer is checked (#1645).
- An expected issuer can be set with `set_expected_issuer` (#1678, opt-in).

`servers.rs` and `mcp_cmd.rs` use only `new_with_oauth_http_client`, the stores,
`initialize_from_store`, `AuthClient` and `OAuthState`. Their signatures are unchanged.

## Current State

- `rust/Cargo.toml:64` pins `rmcp = "=3.14.0"`. `rig-rmcp =0.47.2` needs `rmcp ^3.9`, which 3.16.0
  satisfies.
- `rust/fontaine-sdk/src/tools/mcp/servers.rs:942-990` builds the `AuthorizationManager`, calls
  `initialize_from_store`, and wraps the client in `AuthClient`.
- `rust/fontaine/src/mcp_cmd.rs:491-580` runs the `fontaine mcp login` PKCE flow. rmcp itself
  writes `StoredCredentials`, including `issuer` (3.14: the metadata issuer; 3.16: the client's
  issuer, or the token endpoint when the metadata has none).
- `rust/fontaine-sdk/src/core/mcp_auth.rs` stores the credentials JSON opaquely. It never
  constructs or edits `issuer`.

## Design

1. **Dependency.** Change `rust/Cargo.toml` to `rmcp = { version = "=3.16.0", ... }` (features
   unchanged), then run `cargo update -p rmcp --precise 3.16.0`. The `rmcp-macros` lock entry
   follows.
2. **Test fixtures.** Record an issuer in the stored credentials of the two tests, as a real login
   does. The assertions do not change: the token is still required on a protocol request, the
   renewed token is sent, and the stale one never is.
   - `stored_credentials(token)` takes the issuer as a second parameter. The first test passes
     `format!("{}/token", server.uri())`, because the server publishes no AS metadata and the
     legacy fallback's recorded server is its token endpoint.
   - The refresh test's inline JSON gains `"issuer": server.uri()`, matching its mounted
     `/.well-known/oauth-authorization-server` document.
3. **New regression test** in `mcp_oauth.rs`: `a_stored_token_without_a_recorded_issuer_is_not_sent`.
   It stores credentials with no issuer, mounts the `JsonRpc` double, and also mounts a 401 with a
   `www-authenticate` challenge for requests without the bearer. It asserts that no request
   carried `Bearer test-token`, and that the connect fails with the `fontaine mcp login remote`
   hint. This pins the 3.16 security behavior Fontaine now relies on. The connect outcome is
   taken from the 401 path that `no_token_turns_the_401_challenge_into_the_login_hint` already
   covers. If the double makes the 401-only-without-bearer routing awkward, the requirement is
   only that the token never reaches the server.
4. **No production code change.** Backfilling `issuer` in `FileCredentialStore::load` was
   considered and rejected; see Trade-offs.

## Migration / user impact

A credentials entry written by rmcp ≤ 3.14 for a server whose AS metadata had **no** `issuer`
(the legacy `/authorize`/`/token` fallback, or `allow_missing_issuer`) was saved with
`issuer: None`. On 3.16 that entry is cleared at the next connect, and the server fails with the
existing `authentication required; run fontaine mcp login <name>` hint. One re-login fixes it.
Entries from servers whose metadata names an issuer carry it already and are unaffected.

## Implementation Steps

1. `rust/Cargo.toml`: bump the `rmcp` pin to `=3.16.0`. Then run `cargo update -p rmcp --precise 3.16.0`
   (updates `rust/Cargo.lock`).
2. `rust/fontaine-sdk/tests/mcp_oauth.rs`: add the issuer parameter to `stored_credentials`,
   update its caller, and add `"issuer"` to the refresh test's JSON.
3. `rust/fontaine-sdk/tests/mcp_oauth.rs`: add the issuer-less regression test.
4. `cargo build` the workspace, then run the MCP-related suites: `cargo nextest run -p fontaine-sdk
   --test mcp_oauth`, plus the other MCP tests (`mcp_*` in `fontaine-sdk/tests`, `fontaine/tests/mcp_cmd.rs`,
   `servers.rs` unit tests). Then run the CI gate set from AGENTS.md.
5. `docs/mcp.md` "Authentication": add one sentence saying a stored token is used only for the
   authorization server it was issued by. Add a second sentence saying a login made before this
   version against a server without an `issuer` must be redone.
6. `CHANGELOG.md`: note the rmcp bump and the one-time re-login.
7. `tasks/fontaine_harness_plan.md` `## Decisions`: add a dated line in the MCP subsection,
   after the last rmcp-related line. It records that the issue's "tests unchanged" condition was
   met with unchanged assertions and issuer-bearing fixtures, because rmcp 3.16 deliberately
   discards issuer-less tokens.

## Files to Modify

- `rust/Cargo.toml`, `rust/Cargo.lock`
- `rust/fontaine-sdk/tests/mcp_oauth.rs`
- `docs/mcp.md`
- `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md`

## Trade-offs

- **Fixture change vs "tests unchanged".** The issue asks for the tests to pass unchanged so that
  a real auth-path change is not hidden by loosened tests. The fixtures stored credentials that no
  real rmcp login produces (no issuer). Adding the issuer keeps every assertion and tests the
  shape `fontaine mcp login` actually writes. The new regression test covers the dropped case
  explicitly. Keeping the fixtures literally unchanged would mean overriding rmcp's issuer check,
  which is the option below.
- **Backfill `issuer` in `FileCredentialStore::load`** (stamp the current issuer on entries with
  none). Rejected: it would defeat rmcp's check that a token goes only to the server that minted
  it, which is a security property. The cost of not doing it is one re-login for a rare class of
  servers.
- **Report upstream.** Rejected: the behavior is documented and intended (#1677;
  `StoredCredentials::new` docs say credentials without an issuer are discarded).
- **`set_expected_issuer`.** Not adopted. Fontaine has no out-of-band knowledge of which AS
  protects a server; discovery plus the URL binding already scope the token.

## Decisions

## Documentation

- `docs/mcp.md`, Authentication section (step 5).
- `CHANGELOG.md`.

## Testing Strategy

- The two existing `mcp_oauth` tests, with issuer-bearing fixtures, pin that a stored token is
  sent and that an expired token is refreshed before it is sent.
- The new regression test pins that an issuer-less stored token is never sent and that the login
  hint is surfaced. It uses wiremock: the behavior lives in rmcp's real `AuthClient` and store
  path, which only an end-to-end connect against an HTTP double exercises.
- `fontaine/tests/mcp_cmd.rs` covers the login flow writing credentials that a later connect accepts
  under 3.16.
- The full CI gate set (fmt, clippy, nextest, doc, deny).

## Open Questions

None.

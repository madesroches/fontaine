# rmcp 3.16 Upgrade Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1023

## Overview

Bump `rmcp` from `=3.14.0` to `=3.16.0`, the latest 3.x on crates.io. The issue reports two
`mcp_oauth.rs` tests failing on 3.16 because the stored bearer token is no longer sent. The cause
is a deliberate rmcp security change, not a regression. Fontaine's
OAuth wiring needs no code change, but the bump has user-visible effects (see Migration / user impact).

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
and only an `issuer` added to the two fixtures, all four `mcp_oauth` tests pass.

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
   unchanged), then run `cargo update -p rmcp --precise 3.16.0`. `rmcp-macros` is already locked at 3.16.0.
2. **Test fixtures.** Record an issuer in the stored credentials of the two tests. The assertions do not change: the token is still required on a protocol request, the
   renewed token is sent, and the stale one never is.
   - `stored_credentials(token)` takes `issuer: Option<&str>` as a second parameter. The first test passes
     `Some(&format!("{}/token", server.uri()))`, because the server publishes no AS metadata and the
     legacy fallback's recorded server is its token endpoint.
   - The refresh test's inline JSON gains `"issuer": server.uri()`, matching its mounted
     `/.well-known/oauth-authorization-server` document.
3. **New regression test** in `mcp_oauth.rs`: `a_stored_token_without_a_recorded_issuer_is_not_sent`.
   It stores credentials with `stored_credentials(token, None)` and mounts only a
   `POST /mcp` mock that responds 401 with the `www-authenticate` challenge. It asserts that no request
   carried `Bearer test-token`, and that the connect fails with the `fontaine mcp login remote`
   hint. This pins the 3.16 security behavior Fontaine now relies on. The connect outcome is
   taken from the 401 path that `no_token_turns_the_401_challenge_into_the_login_hint` already
   covers.
4. **No production code change.**

## Migration / user impact

A credentials entry written by rmcp ≤ 3.14 for a server whose AS metadata had **no** `issuer`
(the legacy `/authorize`/`/token` fallback) was saved with
`issuer: None`. On 3.16 that entry is cleared at the next connect, and the server fails with the
existing `authentication required; run fontaine mcp login <name>` hint. One re-login fixes it.
Entries from servers whose metadata names an issuer carry it already and are unaffected.

Second case, any HTTP server whose protected-resource or authorization-server metadata answers
with a non-200 status on a connect: every HTTP connect calls `initialize_from_store`, which
resolves metadata with `ResourceProbe::LastResort`, and in 3.16 a non-200 answer, such as a
transient 503, is logged and skipped, giving `Ok(None)`. Discovery then falls back to the legacy endpoints
(issuer `None`, token endpoint `<origin>/token`), `recorded_for` against a stored issuer gives
`Some(false)`, and `FileCredentialStore::clear` drops the credentials. 3.14 compared issuers only
when both were `Some`, so the login survived. A valid login can thus be deleted by a transient
metadata failure and needs a re-login. A transport error (connection refused, DNS, timeout)
fails the connect instead and clears nothing.

## Implementation Steps

1. `rust/Cargo.toml`: bump the `rmcp` pin to `=3.16.0`. Then run `cargo update -p rmcp --precise 3.16.0`
   (updates `rust/Cargo.lock`).
2. `rust/fontaine-sdk/tests/mcp_oauth.rs`: add the `issuer: Option<&str>` parameter to `stored_credentials`,
   update its callers, and add `"issuer"` to the refresh test's JSON.
3. `rust/fontaine-sdk/tests/mcp_oauth.rs`: add the issuer-less regression test.
4. `rust/fontaine/tests/mcp_cmd.rs`: in `login_runs_the_oauth_flow_and_logout_clears_the_entry`,
   assert that the stored credentials JSON's `issuer` equals the issuer `mount_auth_server`
   publishes (the wiremock server uri).
5. `cargo build` the workspace, then run the MCP-related suites: `cargo nextest run -p fontaine-sdk
   --test mcp_oauth`, plus the other MCP tests (`mcp_*` in `fontaine-sdk/tests`, `fontaine/tests/mcp_cmd.rs`,
   `servers.rs` unit tests). Then run the CI gate set from AGENTS.md.
6. `docs/mcp.md` "Authentication": add one sentence saying a stored token is used only for the
   authorization server it was issued by.
7. `CHANGELOG.md`: note the rmcp bump, the one-time re-login, and that for any HTTP server whose
   protected-resource or authorization-server metadata answers with a non-200 status on a connect (a transport
   error fails the connect instead), a transient failure can clear a stored login.
8. `tasks/fontaine_harness_plan.md` `## Decisions`: add a dated line at the end of the `### MCP`
   subsection. It records that the issue's "tests unchanged" condition was
   met with unchanged assertions and issuer-bearing fixtures.

## Files to Modify

- `rust/Cargo.toml`, `rust/Cargo.lock`
- `rust/fontaine-sdk/tests/mcp_oauth.rs`
- `rust/fontaine/tests/mcp_cmd.rs`
- `docs/mcp.md`
- `CHANGELOG.md`
- `tasks/fontaine_harness_plan.md`

## Decisions

- 2026-12-19: Fixtures gain an issuer; the assertions are unchanged, and the regression test covers the issuer-less case.
- 2026-12-19: No issuer backfill in `FileCredentialStore::load`: it would defeat rmcp's check that a token goes only to the server that minted it.
- 2026-12-19: No upstream report: rmcp #1677 is intended behavior.
- 2026-12-19: `set_expected_issuer` is not adopted: Fontaine has no out-of-band knowledge of which authorization server protects a server.

## Documentation

- `docs/mcp.md`, Authentication section (step 6).
- `CHANGELOG.md`.

## Testing Strategy

- The two existing `mcp_oauth` tests, with issuer-bearing fixtures, pin that a stored token is
  sent and that an expired token is refreshed before it is sent.
- The new regression test pins that an issuer-less stored token is never sent and that the login
  hint is surfaced. It uses wiremock: the behavior lives in rmcp's real `AuthClient` and store
  path, which only an end-to-end connect against an HTTP double exercises.
- `fontaine/tests/mcp_cmd.rs` pins that a real 3.16 login records an `issuer` equal to the one the
  auth server publishes, which is what `initialize_from_store` later checks.
- The full CI gate set (fmt, clippy, nextest, doc, deny).

## Open Questions

- Should Fontaine accept that a transient authorization-server metadata failure deletes a valid login for any HTTP server whose protected-resource or authorization-server metadata answers with a non-200 status on a connect (a transport error fails the connect instead; recorded as an accepted risk), or should this bump add a mitigation (a credential-store wrapper refusing `clear()` after a legacy-endpoint fallback, or an upstream report, which conflicts with the "No upstream report" Decision)? rmcp reports the clear only through `tracing::warn!`, so the user sees just the generic `fontaine mcp login <name>` hint. The code can't settle it: it is a policy choice between availability and rmcp's issuer check, and each option adds surface the plan lacks.

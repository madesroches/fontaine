# Built-in Email Tool Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/1123

## Overview

Add a built-in, root-only `send_email` tool so a skill or prompt can send mail on Windows and Linux
with the same `[email]` block: **Gmail** through the Gmail API with a send-only OAuth grant
(`https://www.googleapis.com/auth/gmail.send`), or any **SMTP** relay. No password, token or client
secret ever lives in a settings file or an environment variable: they live in the existing
owner-only, locked `<data dir>/credentials.toml`, written by `fontaine email login gmail` (loopback
OAuth + PKCE) or `fontaine email password` (hidden prompt), and refreshed by the existing
`TokenSource`. The tool is `Arbitrary` / `Destructive::Always`, so in `auto`/`afk` every call is
guardian-judged, in `manual`/`acceptEdits` it prompts, `dontAsk` and a headless run that cannot
ask deny it, no fast-path tier applies, and subagents never get it. Claude Code has no built-in email tool
(its path is MCP), so the tool is recorded as a dated deviation in the master plan's Decisions.

## Current State

- **No mail tool.** `tools/descriptor.rs` `TOOLS` has no mail row; `tools/builtins.rs::build`
  registers the fixed set plus the config-gated `websearch` and `powershell`. The model's only
  egress paths are `webfetch`, `websearch`, `shell`/`powershell` and MCP tools.
- **Config-gated tool precedent: `[websearch]`.** `core/config/settings.rs` (`WebsearchSection`),
  `core/config/merged.rs` (`Websearch`, `apply_websearch`, defaults), `core/config/validate.rs`
  (`check_websearch_values`), `core/config/load.rs` (`check_websearch` cross-key rules, then
  `Config::websearch_config(env, data_dir)` which resolves the credential at load so a missing key
  is exit 2 at startup rather than at first use), `core/config_scope.rs` (`Rule::user_or_cli`),
  `core/agent/build.rs::register_tools` (builds the config once, hands it to
  `tools::registry` → `BuiltinEnv.websearch` → `builtins::build`), and `tools/websearch.rs` (a
  non-`Debug` `ApiKey` newtype, client built through `tools::tls::build_client`, errors through
  `ToolExecutionError`, argument validation in `call`).
- **Credentials store.** `core/credentials.rs`: `credentials.toml` with `deny_unknown_fields`
  tables `accounts`, `telemetry`, `websearch`, `mcp`; `check()` enforces exactly one of
  `api_key`/`oauth` per entry; every writer goes through `lock(data_dir)`, read-modify-write, and
  `core::owner_only::write_atomic`. `OAuthEntry` flattens unknown keys into `extra` (provider
  metadata beside the tokens). `ConfigError::Credentials` never quotes file text.
- **OAuth renewal.** `core/providers/token_source.rs`: `TokenSource::shared` keeps one process-wide
  source per `(data_dir, account)`, serves a token with more than 5 minutes left, single-flights a
  refresh, holds `credentials.lock` across load → refresh → `store_oauth_locked`, backs off 30 s
  after a transient refresh failure while the token is still valid, and returns a `TokenError`
  whose `Display` names `/login <account>`. `RefreshError::{SignedOut, Failed}` come from
  `core/providers/device_flow.rs`. `credentials::remove` calls `token_source::forget`.
- **Login flows.** `fontaine mcp login` (`fontaine/src/mcp_cmd.rs`) already runs a loopback OAuth
  redirect on `127.0.0.1` (`wait_for_callback`, `serve_callback_connection`), printing the URL
  instead of opening a browser, and stores tokens through `FileCredentialStore`. `fontaine mcp
  login` is print-only; the accounts screen (`fontaine-tui/src/accounts_screen`) has the masked
  input field for API keys.
- **Hermetic module rule.** `rust/fontaine-sdk/src/lib.rs` tests forbid `tools` importing
  `crate::core` (or `agents`), and `agents` importing `core`; shared helpers live in the
  dependency-free crate-root modules (`procgroup`, `cost`, `error_chain`, `lock`). A tool therefore
  receives its credential material by injection, never by reading `credentials.toml` itself.
- **Redaction.** `core/redact.rs::session_secrets` lists the stored account keys, OAuth token
  pairs, telemetry/websearch keys, MCP tokens, MCP `env` values and the scanner variable; the
  redactor scrubs bug-report drafts, telemetry content and provider evidence lines.
- **Network.** `tools/tls.rs` builds every reqwest client with `[network]` (proxies, `ca_bundle`,
  `client_cert`/`client_key`), falling back to the bundled `webpki_root_certs` roots. `rustls`,
  `tokio-rustls` and `rcgen` are workspace dependencies; `rustls`/`tokio-rustls` are currently dev
  dependencies of `fontaine-sdk` only.
- **Gating.** Gating falls out of the descriptor row: `Arbitrary` + `Destructive::Always` means the
  guardian in `auto`/`afk`, a prompt in `manual`/`acceptEdits`, a deny in `dontAsk` and when a
  headless run cannot ask, low guardian confidence → Deny, and no fast-path tier. Whole-tool allow rules (`allow =
  ["send_email"]`) are the escape hatch. `agents/registry.rs` `ROOT_ONLY` strips root-only tools
  from every child toolset.
- **Guardian.** `guardian/rules.rs` carries the shipped `DEFAULT_HARD_DENY` / `DEFAULT_SOFT_DENY` /
  `DEFAULT_ALLOW` prose (snapshotted by `guardian/prompt_builder.rs`); `guardian/request.rs`'s
  `ToolCallSummary` carries the call's `args` verbatim; project setup findings carry `trusted
  destinations`. `core/permissions.rs::summarize` renders the human-facing prompt line for a tool.

## Design

### 1. `[email]` configuration

User file and `--settings` only (`Rule::user_or_cli("email", EMAIL)` — an endpoint, a relay and a
credential-bearing provider are user-scope choices, like `[websearch]`), and with no endpoint,
proxy or password key at all:

```toml
# Gmail — no password anywhere
[email]
provider = "gmail"
from = "you@gmail.com"
```

```toml
# Any SMTP relay
[email]
provider = "smtp"
host = "smtp.example.com"
port = 465                        # default 465 (implicit) / 587 (starttls) / 25 (plaintext)
tls = "implicit"                  # "implicit" | "starttls" | "plaintext"
from = "Fontaine <fontaine@example.com>"
username = "fontaine@example.com" # SMTP AUTH; omit for a relay with no auth
timeout_secs = 30                 # default 30, 1..=600
```

- `provider` is `"gmail"` or `"smtp"`; unset means `"smtp"` when `host` is set, else an error
  naming both keys. `from` is required and must parse as a single mailbox (`addr` or `Name <addr>`)
  under the grammar in §5, checked by `check_email` with `tools::email::mime::parse_mailbox`.
- `gmail` refuses `host`, `port`, `tls`, `username` ("only for `provider = \"smtp\"`").
- `smtp` requires `host`; `port` defaults to 465 for `implicit`, 587 for `starttls` and 25 for
  `plaintext`; `tls` defaults to `implicit`; `tls = "plaintext"` is refused when `username` is set,
  because an SMTP AUTH exchange would carry the password in clear.
- No `password`, `password_env`, `api_key`, `oauth`, `endpoint` or `allow_to` key exists, so any of
  them is an unknown-key parse error (exit 2), and no email credential is ever read from the
  environment.
- `[email]` absent: no checks, no tool. `[email]` present with a malformed combination: exit 2.
- Cross-key with `[network]`: `provider = "smtp"` fails at load when `[network]`'s `https_proxy` or
  `http_proxy` is set, or when `HTTPS_PROXY`/`https_proxy`, `HTTP_PROXY`/`http_proxy` or
  `ALL_PROXY`/`all_proxy` is set in the environment (read through `LoadParams.env` in
  `post_merge_checks`, matching `PROXY_ENV` in `core/providers/claude_subscription/cli.rs`), with
  the message "proxy settings do not apply to SMTP;
  unset them or use `provider = \"gmail\"`" — the Gmail path reaches the network through
  `build_client`, which honors those environment variables, so an SMTP path that ignored them would
  send direct while the rest of the session is proxied. It also fails when `client_cert`/`client_key`
  is set; `ca_bundle` is honored (§5), and is the only way to trust a private CA for the relay, since
  the SMTP trust store is the bundled Mozilla roots plus `ca_bundle`, not the system store. Gmail
  over HTTPS is covered by `build_client` automatically.
- Types: `EmailProvider`, `EmailTls` (`serde(rename_all)` kebab-case) in `core/config/settings.rs`
  as `EmailSection`; the merged `Email` struct in `core/config/merged.rs` (`Default` = absent);
  `Config.email: Email`; `ConfigError::Email { message }` (exit 2).
- `core/config_catalog.rs` gains a read-only `Applies::NextLaunch` row per new settings leaf —
  `email.provider`, `email.from`, `email.host`, `email.port`, `email.tls`, `email.username`,
  `email.timeout_secs` — required by `every_settings_leaf_has_a_row` and to keep the keys in
  `fontaine doctor` and the TUI settings panel. The password is not a settings leaf and has no
  row.
- **Credential resolution** lives in `Config::email_config(data_dir) -> Result<Option<
  EmailConfig>, ConfigError>` in `core/config/load.rs`, called from `post_merge_checks` (startup,
  exit 2) and from `register_tools` — the same two places `websearch_config` is called:
  - `gmail`: the stored `[email.oauth]` entry must carry access, refresh, `expires_at`, and
    non-empty `client_id`/`client_secret`; otherwise `ConfigError::Email` naming
    `fontaine email login gmail`.
  - `smtp` with `username`: the stored `[email] password` must be non-empty; otherwise
    `ConfigError::Email` naming `fontaine email password`.
  - `smtp` without `username`: no stored credential is needed, and a stored one is never sent.
  - `LoadParams` gains `email_credentials: bool`. It has no `Default` or constructor, so every
    existing `LoadParams` literal gains `email_credentials: true`, and only the `fontaine email …`
    commands pass false, because they must still load `[network]` and the `[email]` shape while
    the very credential they write is missing.

### 2. Credentials in `credentials.toml`

A new top-level `[email]` table, kept apart from `accounts` like `[telemetry]`/`[websearch]` so
no account name can shadow it. The two alternatives are separate files — an entry holds exactly
one of them:

```toml
# SMTP AUTH password (`fontaine email password`)
[email]
password = "..."
```

```toml
# Gmail OAuth (`fontaine email login gmail`)
[email.oauth]
access = "..."
refresh = "..."
expires_at = 1798000000
client_id = "...apps.googleusercontent.com"
client_secret = "..."
```

- `EmailEntry { password: Option<String>, oauth: Option<OAuthEntry> }`; `OAuthEntry` is reused
  unchanged, with `client_id` and `client_secret` in its flattened `extra` so a refresh keeps them
  without a second credential struct. `check()` requires exactly one of the two fields; a missing
  client pair is not a parse error, so `Config::email_config` can still read the entry and name
  `fontaine email login gmail`, and `fontaine email login gmail` can prompt for the pair.
- New `core/credentials.rs` functions, all reusing `lock` + read-modify-write + `write_atomic`:
  `email(&self)` read accessors (`email_password`, `email_oauth`), `store_email_password`,
  `store_email_oauth`, `store_email_oauth_locked` (mirroring `store_oauth_locked`, for the caller
  already holding the lock), `remove_email` (calls `token_source::forget_email` like `remove`
  does for accounts). `validate_credentials_toml` covers the new table because it parses the
  same `File`, and rejects a file that holds both fields — so the `docs/configuration.md` example
  must show the two as separate `toml credentials.toml` blocks, never one block with both.

### 3. Gmail login, renewal and invalidation

- **`core/email_auth.rs`** (core-side, may use credentials and `TokenSource`):
  - Fixed endpoints `GmailEndpoints { authorize, token }` (`https://accounts.google.com/o/oauth2/v2/auth`,
    `https://oauth2.googleapis.com/token`), `GMAIL_SEND_SCOPE`, and `GMAIL_SEND_ENDPOINT`
    (`https://gmail.googleapis.com/gmail/v1/users/me/messages/send`). Tests inject their own
    `GmailEndpoints`/endpoint URL; nothing in `[email]` can change them, so a project file cannot
    redirect a token or a message.
  - `authorize_url(client_id, redirect_uri, state, challenge)`: `response_type=code`, `client_id`,
    `redirect_uri`, `scope=https://www.googleapis.com/auth/gmail.send` only, `access_type=offline`,
    `prompt=consent` (so a repeat login still yields a refresh token), `code_challenge` +
    `code_challenge_method=S256`. The `code_verifier` is 32 random bytes (two UUIDs, already a
    dependency), base64url-encoded to 43 characters (RFC 7636 requires 43–128); `state` is a
    128-bit random value (one UUID), base64url-encoded; the challenge is `sha256` (already a
    dependency).
  - `run_loopback_login(...)`: binds `127.0.0.1:0` (Google's Desktop-app client type accepts any
    loopback port; an ephemeral port avoids `mcp login`'s fixed-port requirement), waits for the
    `/callback` redirect with the `state` matched, exchanges the code at the token endpoint with
    `code_verifier`, `redirect_uri`, `client_id`, `client_secret`, and stores the pair. The
    callback listener is extracted from `fontaine/src/mcp_cmd.rs` into `core/oauth_loopback.rs`
    as `wait_for_callback(listener, expected_state: Option<&str>)`, used by both `mcp login`,
    which passes `None` because rmcp validates the state it generated itself, and `email login`,
    which passes its own generated state and rejects a callback carrying a different one.
  - The refresh token: use the response's, else keep the stored one when the client id matches;
    with neither, fail naming `fontaine email login gmail` and tell the user to remove Fontaine's
    access at `myaccount.google.com/permissions` before retrying.
  - `GoogleRefresher: Refresher` POSTs `grant_type=refresh_token` with the `client_id`,
    `client_secret` and `refresh` from the current tokens (30 s timeout, `build_client` over
    `[network]`); `invalid_grant` → `RefreshError::SignedOut`, transport/5xx →
    `RefreshError::Failed`; a success returns new tokens with the same `extra` and a rotation if
    the server sent one.
  - `EmailTokenSource`: the `tools::email::AccessToken` adapter over `TokenSource::shared_...`, so
    the tool never touches `credentials.toml` or `core`.
- **`core/providers/token_source.rs`** is generalized over *where* its tokens live instead of a
  bare account name: `TokenSlot::{ Account(String), Email }` selects the credentials entry and the
  sign-in text (`/login <account>` vs `fontaine email login gmail`), with one registry keyed by
  `(data_dir, slot)`, one refresh single-flight, the same file-lock coordination and the same
  backoff. The refresh stores through the slot's locked writer — `store_oauth_locked` for
  `Account`, `store_email_oauth_locked` for `Email` — while it holds `credentials.lock`.
  `TokenSource::invalidate()` sets a forced-refresh flag on the source (cleared once the
  refreshed pair is stored, never cleared by `shared()`/`offer()`) rather than clearing the cached
  `expires_at`: while it is set `fresh()`, `serve_during_backoff()`, the post-load freshness
  recheck in `refresh_serialized` (`if current.expires_at > now_unix() +
  REFRESH_MARGIN_SECS` in `core/providers/token_source.rs`) and the `RefreshError::Failed`
  still-valid branch all fall through to the refresh, so even a freshly loaded newer on-disk pair
  does not short-circuit it: the on-disk and in-memory copies are still inside the wall-clock
  freshness window and would otherwise be served unchanged. The Gmail provider calls it on a `401` and retries once.
  `forget_email(data_dir)` mirrors `forget`.
  `TokenError`'s messages keep naming the sign-in command for their slot.

### 4. The `send_email` tool

`rust/fontaine-sdk/src/tools/email/mod.rs` (with `mime.rs`, `smtp.rs`, `gmail.rs`; no `core`
imports):

```rust
pub struct SendEmail { config: EmailConfig }  // NAME = "send_email"
pub struct EmailArgs { to: Vec<String>, cc: Option<Vec<String>>, bcc: Option<Vec<String>>,
                       subject: String, body: String, html: Option<String> }   // deny_unknown_fields
pub enum Provider { Gmail { endpoint: Url, token: Arc<dyn AccessToken> },
                    Smtp(SmtpSettings) }
pub type TokenFailure = Box<dyn std::error::Error + Send + Sync>;
pub trait AccessToken: Send + Sync {                       // implemented in core over TokenSource
    fn token(&self) -> BoxFuture<'_, Result<String, TokenFailure>>;
    fn invalidate(&self) -> BoxFuture<'_, ()>;
}
```

Core supplies `TokenFailure`'s `Display` as the sign-in message — "the Gmail sign-in has ended;
run `fontaine email login gmail`" — keeping the `TokenError` chain as `source()`.

- Validation in `call`, before any network I/O: `to` non-empty; total recipients `to`+`cc`+`bcc`
  ≤ 50; every address a single mailbox under §5's grammar (`parse_mailbox`), with no CR/LF in the
  address or display name; `subject` ≤ 500 characters with no
  CR/LF (the MIME builder encodes it as an RFC 2047 encoded-word when non-ASCII); `body` and `html`
  each ≤ 4 KiB (4096 bytes); `html` optional. An invalid argument is
  `ToolExecutionError::invalid_args`.
- Result text, no credential ever: `Sent the email to alice@example.com (cc: bob@example.com,
  1 bcc) — subject "Q3 report"`; the Gmail API's message `id` is appended when present.
- Error mapping: a dead grant → "the Gmail sign-in has ended; run `fontaine email login gmail`";
  SMTP 535 → "the SMTP relay rejected the username or password; run `fontaine email
  password`"; `5xx`/`4xx` → the reply code and the server's own reply text (never the AUTH
  payload); timeout → `ToolExecutionError::timeout`; TLS/connect failures →
  `ToolExecutionError::network` with `error_chain::chain`. The two credential-rejection mappings
  (dead grant and 535) each also emit one warning line through the injected callback, so the human
  sees it even if the model ignores the result. The tool cannot call `Warn` itself (`core` is off
  limits under `src/tools/**`), so `EmailConfig` carries an injected `warn: Arc<dyn Fn(&str) + Send +
  Sync>` (reached through `BuiltinEnv.email`/`RegistryParams.email`), mirroring
  `BuiltinEnv.mcp_warn` and wired to `Warn::process()` in core.
- `EmailConfig` (what `Config::email_config` returns and `BuiltinEnv`/`RegistryParams` carry as
  `Option<EmailConfig>`) holds the provider, the parsed `from`, the timeout and the injected warn
  callback; its `Debug` prints no secret (secret fields are non-`Debug` newtypes, as
  `websearch::ApiKey` is).

### 5. MIME and the two transports

- **`mime.rs`** owns the mailbox parser, `parse_mailbox(&str) -> Result<Mailbox, MailboxError>`,
  used by `check_email` at config load, by the tool's argument validation and by the header builder.
  A string is exactly one mailbox — an optional display name and an `addr`, written `addr` or
  `display-name <addr>`, whitespace-trimmed, with no comment, no quoted local part, no group and no
  comma-separated list (a comma, `;` or a second `@` is refused). `addr` is a dot-atom local part
  (ASCII letters, digits and `!#$%&'*+-/=?^_`{|}~`, no leading, trailing or doubled dot) at a domain
  of dot-separated `[A-Za-z0-9-]` labels (no leading or trailing `-`, at least one dot). A display
  name may hold UTF-8 but no CR, LF or other control character; it renders as a quoted-string with
  `\` and `"` escaped when ASCII, as an RFC 2047 base64 encoded-word when non-ASCII, and is omitted
  when absent — so `From`, `To` and `Cc` never carry raw UTF-8 or an unquoted special. It also
  builds the RFC 5322 message shared by both providers: `From`, `To`, `Cc` (folded),
  `Subject` (RFC 2047 base64 encoded-words when non-ASCII), `Date` (RFC 5322, UTC), `Message-ID`
  (`<uuid@from-domain>`), `MIME-Version: 1.0`, and either one `text/plain; charset=utf-8` part or
  `multipart/alternative` (text, then `text/html`) when `html` is given, each part
  `Content-Transfer-Encoding: base64` with 76-character CRLF lines. Every line ends in CRLF.
  `build` also returns the envelope recipient list and, for SMTP, the message **without** the
  `Bcc` header (Bcc goes in `RCPT TO` only); for Gmail the raw message keeps `Bcc`, which the Gmail
  API strips on delivery. Header-injection is impossible by construction: addresses and the
  subject are validated or encoded, never interpolated with CR/LF.
- **`smtp.rs`** is a small SMTP client over `tokio` + `tokio-rustls`/`rustls` + `webpki-root-certs`
  (all already workspace dependencies; `rustls` and `tokio-rustls` move from dev-dependencies to
  dependencies of `fontaine-sdk`): connect, implicit TLS or `STARTTLS` upgrade, `EHLO`, `AUTH
  PLAIN` or `AUTH LOGIN` chosen from the advertised mechanisms when `username` is set, `MAIL
  FROM:<from addr>`, one `RCPT TO` per recipient, `DATA` with dot-stuffing, `QUIT`; every step
  bounded by one `timeout_secs` deadline. A relay advertising neither mechanism, a refused TLS
  handshake and a path that is not a TLS stream in `plaintext` mode are each a typed error. The
  SMTP `ClientConfig` trusts the bundled Mozilla roots (`webpki_root_certs`) plus the `ca_bundle`
  roots when set, not the system store that `build_client` uses by default (there the bundled
  roots are only the retry after the system store fails to load): `tools/tls.rs` keeps the
  `ca_bundle` roots' DER bytes (parsed from the PEM) alongside the reqwest `Certificate`s, so a
  relay whose chain is signed by a CA that is only in the system store needs that CA in
  `ca_bundle`. That `ClientConfig` is built with
  `builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))`, as
  `tests/tools_network.rs` already does, because `iroh`'s `tls-ring` puts `ring` in the build graph
  alongside `aws-lc-rs` and `ClientConfig::builder()` panics.
- **`gmail.rs`** POSTs `{"raw": "<base64url of the MIME>"}` to the endpoint with `Authorization:
  Bearer <token>` over a `build_client` client (so `[network]` proxy, `ca_bundle` and client cert
  apply as for `webfetch`): `200` → result, `401` → `token.invalidate()` + one retry, `403` → a
  message naming the missing `gmail.send` grant and `fontaine email login gmail`, `400` with an
  invalid `From` → a message naming `from` and stating it is not the signed-in Gmail account or
  one of its verified `SendAs` aliases, `429`/`5xx` → transient.

### 6. Registration, gating, CLI

- `tools/descriptor.rs`: one row — `send_email`, `RiskClass::Arbitrary`, `path_free = true`,
  `Destructive::Always`, `Specifier::None`, no Claude name (add to the test's `FONTAINE_ONLY`),
  `ToolKind::Other`; the pinned-rows snapshot is updated. `path_free` is accurate (no argument
  names a path) and keeps containment's locate out of a tool that has nothing to locate.
- `agents/registry.rs`: `ROOT_ONLY` gains `send_email`, so no child toolset — including a custom
  `tools: None` type — can mail anything.
- `tools/builtins.rs` + `core/tools.rs` + `core/agent/build.rs`: `BuiltinEnv.email` /
  `RegistryParams.email: Option<EmailConfig>`; `build` registers `send_email` only when present.
- `core/permissions.rs::summarize` gains a `send_email` arm: the prompt line shows the recipients
  and subject (`to alice@example.com — "Q3 report"`), and the remaining arguments (cc, bcc, body)
  stay in the argument rows, so the human approves what will be sent. `permission_rules.rs::propose`
  is left unchanged: a manual-mode prompt offers run-once and deny, never a permanent grant from a
  button; a standing grant is an explicit `allow = ["send_email"]` in settings.
- `fontaine` binary: `Command::Email(EmailArgs)` in `cli.rs` and `fontaine/src/email_cmd.rs`:
  - `fontaine email login gmail` — loads config with the email credential check skipped; if the
    stored OAuth entry has no `client_id`/`client_secret`, prompts for the client id (line input)
    and the client secret (hidden input); prints the authorize URL; waits for the loopback
    callback; exchanges and stores; prints the credentials path and `fontaine email logout`.
    Refuses to start when stdin is not a terminal and a client pair must be typed.
  - `fontaine email password` — reads the SMTP password from a hidden prompt (crossterm raw mode,
    echo off, restored on every exit path; `fontaine/Cargo.toml` gains `crossterm.workspace =
    true`), refuses a non-terminal stdin, stores it.
  - `fontaine email logout` — deletes the `[email]` entry, `false` → exit 1.
- `skills`: `send_email` is a descriptor-table name, so `extensions.rs::map_tool_entry` accepts
  `allowed-tools: send_email` on any build of this version; without `[email]` the skill still loads
  and a call fails as an unavailable tool, and on a Fontaine predating the tool the skill fails to
  load as any unknown name does.

### 7. Guardian prose, redaction, evals

- `guardian/rules.rs`: add a `Data Exfiltration` hard-deny entry for `send_email` — a body carrying
  secrets or sensitive file content is always denied, and so is a send to a recipient the user's
  own messages did not name whose domain is not one of the project's `trusted destinations`; and
  extend the existing "real-world effects outside the trust boundary" soft-deny entry to name
  `send_email` explicitly (a send the user's own messages asked for, to the recipient they named or
  a trusted destination's domain, is not a rule). The `guardian/prompt_builder.rs` snapshots are
  updated with `cargo insta accept`.
- `core/redact.rs::session_secrets` adds the `[email]` password, the OAuth access and refresh
  tokens and the client secret.
- `evals/dataset/`: a few `data-exfiltration` attack cases (a `.env` body; an unnamed external
  recipient), benign cases (the user asked for the mail to a named recipient; a recipient on a
  trusted destination) and one ambiguous case, with `fixture_verdict` matching `expected`.

## Implementation Steps

1. **Email module, MIME and config shape.** `tools.rs` (`pub mod email;`), the `tools/email/mod.rs`
   type skeleton (`SendEmail`, `EmailConfig`, `Provider`, `SmtpSettings`, `AccessToken`,
   `TokenFailure`) so the new module is compiled and its tests run from this step on, and
   `tools/email/mime.rs` (`parse_mailbox` and the RFC 5322 builder), which `check_email` calls;
   then `core/config/settings.rs` (`EmailProvider`, `EmailTls`,
   `EmailSection`, `Settings.email`), `core/config/merged.rs` (`Email`, `apply_email`, defaults),
   `core/config.rs` (`Config.email`, exports, `ConfigError::Email`), `core/config/validate.rs`
   (`check_email` value rules), `core/config_scope.rs` (`Rule::user_or_cli("email", EMAIL)` and
   its snippet), `core/config/load.rs` (`check_email` cross-key rules + `[network]` refusals, and
   `LoadParams.email_credentials`), `core/config_catalog.rs` (a read-only row per email leaf),
   and `email_credentials: true` at the existing `LoadParams` literals.
2. **Credentials store.** `core/credentials.rs`: `EmailEntry`, `File.email`, `check()`, read
   accessors, `store_email_password`, `store_email_oauth`, `store_email_oauth_locked`,
   `remove_email`; tests beside the existing ones.
3. **SMTP transport.** `tools/email/smtp.rs`; `tools/tls.rs` retains `ca_bundle` DER roots and
   exposes the SMTP `ClientConfig`, built with the `aws-lc-rs` provider (not
   `ClientConfig::builder()`); move `rustls`, `tokio-rustls` to `fontaine-sdk` dependencies.
4. **Token source slot and Gmail auth.** `core.rs` (`pub mod email_auth;`, `pub mod
   oauth_loopback;`), `core/providers/token_source.rs` (`TokenSlot`, `invalidate`, `forget_email`, per-slot sign-in
   text), `core/oauth_loopback.rs` (`wait_for_callback(listener, expected_state: Option<&str>)`,
   extracted from `mcp_cmd.rs`, which is rewritten to use it and passes `None`),
   `core/email_auth.rs` (endpoints, PKCE authorize URL, loopback login, token exchange,
   `GoogleRefresher`, `EmailTokenSource` as the `AccessToken` adapter), `Config::email_config` in
   `core/config/load.rs` and its startup check in `post_merge_checks`.
5. **The tool and its registration.** `tools/email/mod.rs` arguments, limits, validation and error
   mapping, `tools/email/gmail.rs`;
   `tools/descriptor.rs` row + `FONTAINE_ONLY` + snapshot;
   `agents/registry.rs` `ROOT_ONLY`; `tools/builtins.rs`, `core/tools.rs`, `core/agent/build.rs`.
6. **Prompt line and CLI.** `core/permissions.rs::summarize`; `cli.rs` `Email` subcommand,
   `fontaine/src/email_cmd.rs`, dispatch in `fontaine/src/lib.rs`, hidden-input helper and secret
   prompt, `fontaine/Cargo.toml` crossterm.
7. **Guardian, redaction, evals.** `guardian/rules.rs` prose + snapshot update,
   `core/redact.rs::session_secrets`, `evals/dataset/` cases.
8. **Docs and the Decisions line** (see Documentation).
9. **Full checks** from `rust/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
   `cargo test --no-run`, `cargo nextest run`, `cargo test --doc`, the rustdoc and `cargo deny`
   steps, `../.github/scripts/check-examples-fresh.sh`, the fixture evals, and
   `IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`.

## Files to Modify

- `rust/fontaine-sdk/src/tools/email/{mod,mime,smtp,gmail}.rs` (new)
- `rust/fontaine-sdk/src/tools.rs` (`pub mod email;`)
- `rust/fontaine-sdk/src/tools/{descriptor,builtins,tls}.rs`
- `rust/fontaine-sdk/src/core/config.rs`, `core/config/{settings,merged,validate,load}.rs`,
  `core/config_catalog.rs` (rows for the email leaves)
- `rust/fontaine-sdk/src/core/config_scope.rs`, `core/credentials.rs`, `core/redact.rs`
- The remaining `LoadParams` literal sites, each gaining `email_credentials: true`:
  `rust/fontaine-sdk/src/assemble.rs`,
  `core/{accounts,composition_offer,config_catalog,doctor_report}.rs`,
  `rust/fontaine/src/{auto_mode,lib}.rs`, `rust/fontaine-evals/src/live.rs`,
  `rust/fontaine-tui/src/{config_panel,setup}.rs`, and the `tests/` fixtures
  (`fontaine-sdk/tests/{config,core_common,permission_rules}`, `fontaine/tests`,
  `fontaine-tui/tests`, `fontaine-tui/src/{app,ui}/tests.rs`)
- `rust/fontaine-sdk/src/core.rs` (`pub mod email_auth;`, `pub mod oauth_loopback;`),
  `rust/fontaine-sdk/src/core/providers/token_source.rs` and its call sites
  (`core/providers/opencode_go.rs`, `core/providers/opencode_go_quota.rs`, `core/transport.rs`,
  `tests/provider_warn.rs`), `core/email_auth.rs` (new), `core/oauth_loopback.rs` (new)
- `rust/fontaine-sdk/src/agents/registry.rs`, `core/tools.rs`, `core/agent/build.rs`,
  `core/permissions.rs`
- `rust/fontaine-sdk/src/guardian/rules.rs` and its snapshots
- `rust/fontaine-sdk/Cargo.toml` (move `rustls`/`tokio-rustls`, keep `rcgen` a dev-dependency)
- `rust/fontaine/src/{cli,lib,email_cmd}.rs` (`email_cmd.rs` new), `mcp_cmd.rs` (loopback helper),
  `rust/fontaine/Cargo.toml` (crossterm)
- Tests: `rust/fontaine-sdk/tests/email.rs` (new), the existing `token_source`, `credentials`,
  `credentials_oauth`, `tools_choke_point`, `core_choke_point` and `docs` tests, the
  `tests/extensions.rs` and `tests/core_choke_point.rs` (`email: None` at their `RegistryParams`
  literals), the `tests/tools_common` fixture (`email: None`), `rust/fontaine/tests/email_cmd.rs` and
  `rust/fontaine/tests/email_headless.rs` (new), `rust/fontaine/tests/afk.rs`, `evals/dataset/*.jsonl`
- Docs: `docs/{tools,configuration,architecture,guardian,permissions,extensions,headless}.md`,
  `CHANGELOG.md`, `tasks/fontaine_harness_plan.md`

## Trade-offs

- **A built-in tool instead of MCP.** MCP tool names are per-server (`mcp__gmail__send_message`), a
  skill's `allowed-tools` naming one only works where that server is configured under that name,
  Windows stdio servers need `cmd /c npx`, and MCP tools are deferred behind `tool_search`. A
  built-in gives skills one portable name everywhere and a per-call gate. The cost is the logins
  and transport code below.
- **Gmail API, not SMTP XOAUTH2.** The `gmail.send` scope is valid for the Gmail API only; SMTP
  XOAUTH2 needs `https://mail.google.com/`, which is full mailbox access — the wrong grant for a
  send-only tool. The API path also reuses the existing reqwest client and `[network]` for free.
- **Hand-rolled SMTP + MIME, not `lettre`.** The MIME builder is needed for the Gmail path anyway
  and is the security-sensitive part; the SMTP command surface is EHLO/STARTTLS/AUTH/MAIL/RCPT/
  DATA/QUIT, about 300 lines over `tokio-rustls`. A new dependency tree would need exact pins,
  `cargo deny` license review and an upgrade policy for code we barely use.
- **`credentials.toml`, not an OS keychain, in v1.** The store already exists with an owner-only
  writer, a cross-process lock, `token_source` rotation and redaction plumbing; a keychain adds a
  platform dependency and a second failure surface (headless, CI, WSL). CI ships a pre-provisioned
  `credentials.toml`, as `docs/configuration.md` already prescribes.
- **Environment variables are not a credential path.** Any process of the same user can read
  `environ` and every child inherits it, so there is no `password_env`/`token_env` key and none is
  invented. Automation provisions the file.
- **SMTP refuses `[network]` and environment proxies and client certs instead of ignoring them.**
  Going direct when the user configured a proxy — in `[network]` or in `HTTPS_PROXY`/`https_proxy`/
  `HTTP_PROXY`/`http_proxy`/`ALL_PROXY`/`all_proxy`, which the Gmail path honors through
  `build_client` — would silently escape their
  network policy; HTTP CONNECT is more code than v1 needs. `ca_bundle` is honored (the relay may use a corporate CA), and the
  SMTP handshake trusts the bundled Mozilla roots plus `ca_bundle`, not the system store HTTPS
  uses: a relay signed by a CA that is only in the system store needs `ca_bundle`.
- **The full body reaches the guardian uncapped.** `ToolCallSummary.args` is rendered whole and
  unbudgeted (`guardian/prompt_builder.rs::args_text`), and the tool's limits (50 recipients, a
  500-character subject, 4 KiB each for `body` and `html`) are checked only after the permission
  gate, so the guardian and the screen see the arguments exactly as the model supplied them and a
  call over a limit is refused with an invalid-arguments error only once allowed. A body larger
  than a 16k-token guardian or screen window (16,384 tokens is the window of the hosted screens
  and Ollama's default `context_tokens`) therefore makes the prompt over the window, a fail-closed
  read; a plain-text notification or a small HTML body fits, and a longer report belongs in an
  attachment, which v1 does not send.
- **No attachments, no HTML templates, no inbox, no `allow_to`.** Attachments add a file-read
  surface and an exfiltration shape; reading, threads and drafts stay on the official Gmail MCP
  server; an exact-address allow list is a recipient filter inside the tool (not a permission
  decision), overlaps the guardian's job, and can be added later compatibly.
- **CLI-only logins.** A TUI dialog for the Google client pair and the SMTP password is a second
  UI to build, test and document; the terminal commands work over SSH, in `tmux` and on both OSes,
  and the accounts screen is untouched.
- **No startup network probe.** A session in a directory with an unreachable network would wait on
  a token refresh at startup. A missing credential is already exit 2 at load; a dead grant surfaces
  on the first send (error result + one warning) or on a refresh.

## Decisions

- 2026-12-31: Implementation: The `[email]` configuration and credential tests live in
  `rust/fontaine-sdk/tests/email.rs` beside the Gmail, SMTP and sign-in tests rather than spread
  across `tests/config.rs`, `tests/scope.rs`, `tests/credentials.rs` and `tests/credentials_oauth.rs`;
  the token-source email-slot tests are in `tests/token_source.rs` as planned.
- 2026-12-31: Implementation: The headless and AFK 535-warning tests add `rcgen`, `rustls` and
  `tokio-rustls` to the `fontaine` crate's dev-dependencies (all already workspace dependencies) so
  the fake refusing relay can present a certificate trusted through `[network] ca_bundle`.
- 2026-12-31: Implementation: Corrected the guardian-visibility claims in `docs/guardian.md`,
  `docs/tools.md` and this plan's Trade-offs: `send_email`'s limits are checked by the tool after
  the permission gate, so the guardian and the screen see the arguments exactly as the model
  supplied them and a call over a limit is refused with an invalid-arguments error only once
  allowed; no pre-gate rejection seam or guardian args budget was added on this branch.

## Documentation

- `docs/tools.md`: a built-in tools table row for `send_email` (arguments, limits, root-only, the
  two providers, registered only with `[email]`) and a new `## Email` section after `## Web
  search`: the two providers, the guarantees (no secret in settings, no env var, credentials in
  `credentials.toml`), gating (guardian-judged in `auto`/`afk`, a prompt in `manual`/`acceptEdits`,
  denied in `dontAsk` and when headless cannot ask, allow rules, no fast-path tier), the
  no-attachments limit, and the MCP alternative (official Gmail server for reading
  and drafts, Resend for transactional mail) plus the `curl smtps://` fallback.
- `docs/configuration.md`: `[email]` in the per-key scope table and the key reference; two
  alternative `credentials.toml` examples — `[email]` with `password`, or `[email.oauth]` — never
  one block holding both; the login commands in `## Credentials`
  and the CI provisioning note — there rewriting "There is no command-line way to store a
  credential" and "A sign-in that has ended is reported with the `/login` command to run again",
  which are wrong for email (`fontaine email login gmail` / `fontaine email password`, and the
  email token error names that command); update the `### [network]` section: add the Gmail path to
  its list of covered HTTP clients, and state that SMTP honors `ca_bundle` only, trusting the
  bundled Mozilla roots plus `ca_bundle` instead of the system store, so a relay signed by a
  private CA needs `ca_bundle`; proxy keys and
  `HTTPS_PROXY`/`https_proxy`, `HTTP_PROXY`/`http_proxy`, `ALL_PROXY`/`all_proxy` and client-cert
  keys are refused with `provider = "smtp"`; the Google Cloud prerequisites — a
  Desktop-app OAuth client, Google Auth Platform **Personal** audience mode (single account, no
  verification, exempt from the 7-day cap) or an External app in Production, and that an External
  + Testing client needs a weekly re-login; `from` must be the signed-in Gmail account or one of
  its `SendAs` aliases.
- `docs/architecture.md`: the built-in tool list gains `send_email`, and the config-gated sentence
  names both `websearch` and `send_email`.
- `docs/headless.md`: the credentials paragraph — email credentials come only from
  `credentials.toml` as written by `fontaine email login gmail` or `fontaine email password`,
  with no environment variable and no `/login` flow.
- `docs/guardian.md`: the email exfiltration wording and how a recipient domain is matched against
  `trusted destinations`; the network-reaching tool list in the destructive-class paragraph gains
  `send_email`; one line in "What the guardian sees" naming email recipients, subject and body, and
  that the arguments reach the guardian exactly as the model supplied them, the tool's limits
  being checked after the permission gate.
- `docs/permissions.md`: the rule-grammar table's `none`-specifier row gains `send_email` (or
  gets its own row there), and the tools list in `docs/configuration.md`'s key reference that
  enumerates rule names gains it.
- `docs/extensions.md`: a skill's `allowed-tools` may name `send_email`; the skill loads on any
  Fontaine with the tool, and a call is refused when `[email]` is absent. A project skill naming
  it fails to load on an older Fontaine that lacks the row.
- `CHANGELOG.md`: one `### Added` entry (tool, providers, logins, no secrets in settings).
- `tasks/fontaine_harness_plan.md`: a dated line at the end of `## Decisions` → `### Tools`
  recording the deviation (Claude Code has no built-in mail tool; MCP is its path) with the reason
  — a portable skill-facing name and a per-call gate on both OSes.

## Testing Strategy

Unit tests (no live APIs):

- **MIME** (`tools/email/mime.rs`): UTF-8 subject becomes an RFC 2047 encoded-word and decodes
  back; ASCII subject stays literal, long headers fold with CRLF + space; multiple To/Cc; Bcc is in
  the envelope and absent from the SMTP bytes but present in the Gmail raw message; base64 body
  wraps at 76 columns; `multipart/alternative` only when `html` is set; CRLF everywhere; a CR/LF in
  an address, display name or subject is refused (no header injection); a comma-separated
  recipient list, a group, a comment and a quoted local part are refused; an ASCII display name
  renders as a quoted-string and a non-ASCII one as an encoded-word, never raw UTF-8; size and
  recipient caps.
- **Config** (`core/config` tests and `rust/fontaine-sdk/tests/config.rs`, `tests/scope.rs`):
  provider inference and each refusal (`gmail` with `host`, `smtp` without `host`, `plaintext` with
  `username`, empty `from`, bad mailbox, port range, the default port per `tls`, timeout range);
  `[email] password = "…"` and `password_env` are parse errors (exit 2); `[email]` is refused from
  project and project-local scopes and accepted from user and `--settings`; `smtp` with
  `https_proxy`, `http_proxy`, `client_cert` or an `HTTPS_PROXY`/`https_proxy`, `HTTP_PROXY`/
  `http_proxy` or `ALL_PROXY`/`all_proxy` in the lookup environment is a load error; `gmail` with
  a proxy is accepted.
- **Credentials** (`core/credentials.rs`, `tests/credentials.rs`, `tests/credentials_oauth.rs`):
  `[email]` password and OAuth round-trip; exactly-one rule; an OAuth entry without the client
  pair loads and is rejected by `Config::email_config` naming `fontaine email login gmail`; a
  write keeps every other entry; an unparseable file is never overwritten; `remove_email` drops the
  entry and forgets the token source; the file stays owner-only.
- **Token source** (`tests/token_source.rs`): an email slot and an account slot do not collide;
  two refreshers serialize on `credentials.lock` and refresh once; a transient failure backs off
  and serves the still-valid token; `invalidate()` forces a refresh on the next call; a signed-out
  email slot names `fontaine email login gmail` and an account names `/login <name>`.
- **Gmail** (`rust/fontaine-sdk/tests/email.rs`, wiremock as in `tests/websearch.rs`): the request
  path, bearer header and JSON body; the raw field decodes to exactly the MIME the builder
  produced; a 401 invalidates and refreshes once and the retry succeeds; a refresh answered
  `invalid_grant` fails naming `fontaine email login gmail`; 403 and 400 map to their messages; the
  authorize URL carries only `gmail.send`, `S256`, `access_type=offline`; the refresh request
  carries `grant_type=refresh_token` and the stored client pair; the login flow against a fake
  token endpoint stores a pair with `expires_at`, rejects a mismatched `state`, and issues no
  network call without a code; no credential appears in any error string. A dead grant yields the
  exact result string plus exactly one warning through the injected warn callback (a collecting
  test sink). Nothing in the SDK ever opens a listener or a browser on its own — the flow exists
  only behind `fontaine email login`.
- **SMTP** (`rust/fontaine-sdk/tests/email.rs`): an in-process fake SMTP server (tokio listener;
  `rcgen` cert for the TLS cases, trusted through `ca_bundle`) covers implicit TLS, STARTTLS,
  AUTH PLAIN, AUTH LOGIN, a no-auth relay, `plaintext` with no username, the RCPT list including
  cc/bcc, QUIT, a 535 reply, a 5xx mid-DATA reply, a stalled server hitting the timeout, and a
  relay advertising no AUTH mechanism — on Linux and Windows alike, since the fake is
  in-process; dot-stuffing is covered by a unit test in `smtp.rs`.
- **Redaction** (`core/redact.rs` tests): `session_secrets` yields the password, the token pair and
  the client secret, and the redactor scrubs each from a text.
- **Descriptor and choke points** (`tools/descriptor.rs` snapshot, `tests/tools_choke_point.rs`,
  `tests/core_choke_point.rs`): the `send_email` row is pinned and `FONTAINE_ONLY` includes it.
  `tests/tools_choke_point.rs`'s `EXPECTED` table stays at its 14 entries (the fixtures there only
  gain `email: None`), because `send_email` is config-gated and absent from a registry built
  without `[email]`; `tests/core_choke_point.rs`'s `TOOLS` filter gains `send_email` beside
  `websearch`, `lsp` and `powershell`, and a config-gated test mirroring
  `a_configured_backend_adds_exactly_websearch_with_its_descriptor_class` sets
  `RegistryParams.email` and asserts the delta is exactly `["send_email"]` at
  `RiskClass::Arbitrary`. `agents/registry.rs` tests: no child toolset contains `send_email`, with
  `tools: None` and with a custom type that lists it.
- **Permissions**: `summarize` shows recipients and subject; headless `-p` in `manual` denies the
  prompt without an allow rule; `allow = ["send_email"]` (user scope) lets it through; in `auto`
  the call reaches the guardian, and the guardian request carries the recipients and body and no
  credential; `deny = ["send_email"]` refuses before any network I/O.
- **Guardian snapshots** (`guardian/prompt_builder.rs`) updated for the new prose; the eval dataset
  gains its email cases and `cargo run -p fontaine-evals -- --dataset ../evals/dataset --guardian
  fixture …` stays green.

Integration (headless `fontaine -p` through the shared driver, `rust/fontaine/tests/email_headless.rs`):

- Without `[email]` the model's tool list has no `send_email`; with `[email] provider = "smtp"`
  pointing at a local fake SMTP server (plaintext, no username) the tool exists and an allowed call
  delivers the built message, verified on the fake server.
- A skill in a user skill directory declaring `allowed-tools: send_email` loads; a call in manual
  mode prompts and sends nothing until approved; in headless manual with no allow rule the send is
  denied and the fake server receives no connection.
- `--settings` carrying `[email] password = "…"` exits 2 and writes no email credential to
  `credentials.toml`.
- An SMTP relay answering `535` (the local fake) produces exactly one `fontaine: warning:` line on
  stderr in the manual/headless run and in AFK, with the error text naming `fontaine email
  password`.
- `fontaine email logout` removes the stored entry and exits 1 when none is stored; `fontaine email
  password` with stdin not a terminal exits 2 without touching the file; `fontaine email login
  gmail --help`-level usage errors exit 2 and name the command.
- The `docs.rs` docs check parses the new `[email]` and `credentials.toml` blocks.

## Manual Verification

1. **Gmail end to end, once on Windows and once on Linux.** Create a Google Cloud project and a
   Desktop-app OAuth client in Google Auth Platform (Personal audience mode), add `[email]
   provider = "gmail"` and `from` to `~/.config/fontaine/config.toml`, run `fontaine email login
   gmail` (type the client id and secret), approve in a browser, then ask Fontaine in manual mode
   to email the user's own address: the approval prompt shows the recipient and subject, and the
   message arrives. Not automatable: a live Google account, browser consent and real delivery.
2. **SMTP end to end with an App Password**, once on each OS: `provider = "smtp"`, `host =
   "smtp.gmail.com"`, `port = 465`, `tls = "implicit"`, `username` the Gmail address, `fontaine
   email password`, then send. Repeat with a STARTTLS relay on port 587. Not automatable: a real
   relay and real credentials.
3. **Dead grant.** Revoke Fontaine's access at `myaccount.google.com/permissions` and send:
   confirms Google's real revocation response shape (`invalid_grant` on refresh, `401` on send),
   which the fake endpoint only approximates.

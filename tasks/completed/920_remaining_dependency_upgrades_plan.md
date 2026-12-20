# Remaining Workspace Dependency Upgrades Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/920

## Overview
Last slice of #920. The semver-compatible table (#924), the lockfile refresh (#962) and the
breaking table (#1013, plan `tasks/completed/920_breaking_dependency_upgrades_plan.md`) have
merged. That plan left `lsp-types` at `=0.95.1` because `async-lsp`, which Fontaine uses for
framing, still needs 0.95. This plan moves `lsp-types` to 0.97.0 anyway, with a small adapter at
the place where `async-lsp` takes typed requests. It also re-checks `cache_wire::AUTOMATIC_UPSTREAMS`
against rig 0.47.2 and picks up the pins that have fallen behind since #1013. With this PR, #920
can close.

## Current State
- `rust/Cargo.toml:112` pins `lsp-types = "=0.95.1"`, and `rust/Cargo.toml:111` pins
  `async-lsp = "=0.2.4"`. `async-lsp` 0.2.4 is the latest release and needs `lsp-types ^0.95.0`
  (its `Cargo.toml` cites gluon-lang/lsp-types#284, "The new `Uri` type in 0.96.0 is hard to
  use", still open). `Router::request::<R>`, `Router::notification::<N>`,
  `ServerSocket::request::<R>` and `ServerSocket::notify::<N>` are bounded on *its*
  `lsp_types::request::Request` and `lsp_types::notification::Notification`, which come from 0.95.
- In lsp-types 0.95, `Url` is a re-export of `url::Url`. In 0.96 and later it is
  `lsp_types::Uri`, a newtype over `fluent_uri::Uri<String>`. That type has no
  `from_file_path`/`to_file_path`, and its `Eq`/`Hash`/`Ord` compare the raw string. The
  `Request`/`Notification` traits are otherwise identical (`Params`, `Result`, `METHOD`).
- Bumping the pin alone gives 25 errors, all in `fontaine-sdk/src/tools/lsp/` (checked
  2026-12-20): `lsp_types::Url` is gone (`client.rs`, `diagnostics.rs`, `manager.rs`, `tool.rs`),
  and every typed `socket.request`/`socket.notify`/`router.request`/`router.notification` call in
  `client.rs` fails the trait bound.
- `lsp_types` is used in `fontaine-sdk/src/tools/lsp/{client,diagnostics,manager,tool}.rs` and
  `fontaine-sdk/tests/core_lsp.rs`. `async_lsp` is used only in `client.rs`.
  - `Url` is how internal state is keyed: `DiagnosticStore`'s `files`, `pending` and `reported`
    maps, `LspServers`' `docs` and `edit_locks`, and `Locator.texts`.
  - Paths become `Url`s through `Url::from_file_path`/`from_directory_path`
    (`manager.rs:432,460`, `client.rs:249`) and turn back into paths through `to_file_path`
    (`tool.rs:112,126`, `diagnostics.rs:439`, `manager.rs:399`).
  - URIs the server sends are read from four places: `PublishDiagnostics.uri`, `Location.uri`,
    `LocationLink.target_uri` and `CallHierarchyItem.uri`, plus `WorkspaceLocation.uri` in a
    nested workspace-symbol response.
- `url = "2.5.8"` is already a `fontaine-sdk` dependency (`fontaine-sdk/Cargo.toml:61`).
- `deny.toml` sets `multiple-versions = "allow"`.
- `cache_wire::AUTOMATIC_UPSTREAMS` (`fontaine-sdk/src/core/providers/cache_wire.rs:18`) is
  `["openai/", "deepseek/", "x-ai/", "groq/"]`. rig-core 0.47.2's private copy
  (`providers/openai/options.rs:622`) is the same list. The drift test
  `rig_refuses_a_long_retention_on_exactly_the_copied_upstreams` (`cache_wire.rs:231`) is
  expected to pass unchanged.
- `cargo update --dry-run --verbose` (from `rust/`, 2026-12-20) still reports:

| Crate | Now | Available | Status |
|---|---|---|---|
| lsp-types | =0.95.1 | 0.97.0 | **bump** (this plan) |
| jsonschema | =0.66.1 | 0.67.0 | **bump**; used only by `fontaine` tests (`jsonschema::validator_for`, `Validator`), and 0.67's changelog lists only additions and fixes |
| htmd | =0.8.0 | 0.8.1 | **bump** (patch) |
| libc | =0.2.191 | 0.2.192 | **bump** (patch) |
| agent-client-protocol-schema | =1.25.0 | 1.26.0 | blocked: `agent-client-protocol` 5.9.0 (latest) pins `=1.25.0` |
| generic-array | 0.14.7 | 0.14.9 | blocked: `crypto-common` 0.1.7 pins `=0.14.7` (transitive) |
| matchit | 0.8.4 | 0.8.6 | blocked: `axum` 0.8.9 pins `=0.8.4` (transitive) |
| tokenizers | =0.23.2 | 1.0.0 | out of scope: 1.0 (2026-12-15) splits the crate into `tk-encode`/`tk-serialize` and changes the `Tokenizer` API behind the `pg2` scanner, whose tests run nightly only. Tracked in a follow-up issue |

## Design

### lsp-types 0.97 alongside async-lsp 0.2.4
The tree ends up with two lsp-types versions. `async-lsp` keeps its own 0.95, which it uses only
for its trait bounds and the `Exit`/`Shutdown` helpers Fontaine does not call. Fontaine uses
0.97 for every type.

**Trait adapter** (in `client.rs`, private to the `lsp` module):

```rust
/// An lsp-types request or notification as async-lsp's older trait sees it.
struct Wire<T>(PhantomData<T>);

impl<R: lsp_types::request::Request> async_lsp::lsp_types::request::Request for Wire<R> {
    type Params = Lenient<R::Params>;
    type Result = Lenient<R::Result>;
    const METHOD: &'static str = R::METHOD;
}
impl<N: lsp_types::notification::Notification>
    async_lsp::lsp_types::notification::Notification for Wire<N> {
    type Params = Lenient<N::Params>;
    const METHOD: &'static str = N::METHOD;
}
```

Implementing a foreign trait for the local `Wire<T>` satisfies the orphan rule. The serde
bounds of the two traits are the same (`DeserializeOwned + Serialize + Send + Sync + 'static`),
and `Lenient<T>` meets them whenever `T` does. Every typed call in `client.rs` changes from
`::<X>` to `::<Wire<X>>`: the router registrations and `handshake`, `request`, `notify` and
`shutdown`. Each one wraps the value it sends in `Lenient` and unwraps the one it receives with
`.0`. That includes the `Result` a router handler returns to the server. `Client::request`/`Client::notify` keep their
public generics over the **0.97** traits, so `tool.rs` and `manager.rs` do not change at their
call sites.

**Lenient receive.** lsp-types 0.97's `Uri` deserializes through `fluent_uri`, which follows
RFC 3986 and rejects `[`, `]`, `|`, `^`, `` ` ``, `\`, a space and other characters that
`url`-based servers leave unencoded in paths (`file:///app/[id]/page.tsx`). async-lsp
deserializes a message before Fontaine sees it: `Router::notification` runs
`serde_json::from_value::<N::Params>` and returns `Break(Err)` on failure, which ends the
connection, and `ServerSocket::request` decodes `R::Result` the same way, failing the whole
request. So the repair has to happen inside that serde step. `Lenient<T>` (in `uri.rs`) does it:

- `Serialize` is transparent (`self.0.serialize`).
- `Deserialize` reads a `serde_json::Value` and walks it. For a string value under a URI-typed
  key, it leaves the string alone if it already parses as a `lsp_types::Uri`. Otherwise it
  runs the string through `to_wire`'s encoder: every byte outside RFC 3986's set, plus a `%`
  not followed by two hex digits, becomes `%XX`. Then it deserializes `T` from the result. The keys are every
  camelCase field that lsp-types 0.97 types as `Uri`: `uri`, `targetUri`, `scopeUri`, `href`,
  `target`, `document`, `rootUri`, `oldUri`, `newUri`, `resource` and `projectRoot`. The walk
  never descends into `data`, which is an opaque value the server gets back unchanged, for
  example in `CallHierarchyItem.data`. It never touches other strings either, such as hover or
  diagnostic text. The `Uri`-keyed maps (`WorkspaceEdit.changes`, `relatedDocuments`) are not
  rewritten, because Fontaine never requests the operations that return them.
- A string that still fails after encoding (for example one with no scheme) fails
  deserialization as it does today with `url::Url`.

This keeps the 0.95 behavior, where `url::Url` accepted these URIs, for every message Fontaine
receives. `from_wire` then sees the encoded form (`%5Bid%5D`) and normalizes it to the
`Url::from_file_path` key, as described below.

### `url::Url` stays the internal type; `Uri` exists only on the wire
Keeping `url::Url` inside Fontaine keeps every key, comparison and path conversion exactly as it
works today. A new module `fontaine-sdk/src/tools/lsp/uri.rs` converts at the boundary:

- `to_wire(url: &Url) -> lsp_types::Uri`: for every URI Fontaine sends (`TextDocumentItem`,
  `TextDocumentIdentifier`, `VersionedTextDocumentIdentifier`, `WorkspaceFolder`,
  `InitializeParams.root_uri`). The WHATWG serialization of `url` leaves `[`, `]`, `|`, `^`, `\`
  and `` ` `` unencoded in paths. RFC 3986 (and so `fluent_uri`) rejects them: a Next.js route
  file `app/[id]/page.tsx` is an ordinary example. So `to_wire` percent-encodes every byte
  outside RFC 3986's path/query/fragment set (unreserved, sub-delims, `:`, `@`, `/`, `?`, `#`,
  and an existing `%`) before parsing. After that the parse cannot fail, so `expect` with that
  reason.
- `from_wire(uri: &lsp_types::Uri) -> Option<Url>`: for every URI the server sends
  (`PublishDiagnostics`, `Location`, `LocationLink`, `CallHierarchyItem`, `WorkspaceLocation`).
  It parses `uri.as_str()` with `Url::parse`. For a `file:` URI whose `to_file_path` succeeds, it
  rebuilds the URI with `Url::from_file_path`. That puts `%5Bid%5D`, which the server echoes
  back, and the literal `[id]` that `Url::from_file_path` produces under one store key, so the
  diagnostics a server publishes for such a file are not missed. `None` when the string does not
  parse as a `Url`. That is rare once `Lenient` has run: it takes an RFC 3986 URI that the WHATWG
  parser rejects, such as one with an invalid host.
- What a `None` means at each caller: `Locator` shows the raw `uri.as_str()` as the label, which
  is today's fallback for a URI that is not a path. `PublishDiagnostics` drops the set and logs at
  `debug`.
- `DiagnosticStore::publish` keeps taking a `Url`. The router handler converts the URI first.
  `fontaine-sdk/tests/core_lsp.rs` imports `url::Url` in place of `lsp_types::Url`. An
  integration test can already use the package's normal dependencies, so `Cargo.toml` needs no
  change.

### Other bumps
In `rust/Cargo.toml`: `jsonschema = "=0.67.0"`, `htmd = "=0.8.1"` and `libc = "=0.2.192"`, then
`cargo update -p jsonschema -p htmd -p libc -p lsp-types`. These need no code change. If one
does, adapt it in the same step.

## Implementation Steps
1. **Pins.** In `rust/Cargo.toml`: `lsp-types = "=0.97.0"`, `jsonschema = "=0.67.0"`,
   `htmd = "=0.8.1"`, `libc = "=0.2.192"`. Then `cargo update -p lsp-types` and
   `cargo update -p jsonschema -p htmd -p libc`.
   Confirm that `cargo tree -i lsp-types@0.95.1` shows only `async-lsp`.
2. **`uri.rs`.** Add `fontaine-sdk/src/tools/lsp/uri.rs` with `to_wire`, `from_wire` and
   `Lenient<T>`, which share one percent-encoder. Declare it in `lsp/mod.rs`. Add its unit tests
   (see Testing Strategy).
3. **`client.rs`.** Add `Wire<T>` with `Lenient` associated types, and route every typed
   async-lsp call through it, wrapping what is sent and unwrapping what is received. Keep
   `Client::request`/`notify` generic over lsp-types 0.97's traits. `workspace_folder` builds
   `WorkspaceFolder { uri: to_wire(&url), .. }`. `handshake`'s `root_uri` comes from the folders'
   wire URIs. The `PublishDiagnostics` handler calls `from_wire` and passes a `Url` to
   `store.publish`, or drops the set with a `debug` log.
4. **`manager.rs`, `diagnostics.rs`, `tool.rs`.** Replace `lsp_types::Url` with `url::Url`, and
   apply `to_wire` where a document identifier or item is built and `from_wire` where a location
   is read. `Locator::place` and `Locator::location` take the wire `Uri` (or a converted `Url`),
   whichever keeps the call sites simplest. Fix whatever else the compiler reports from the
   0.95 → 0.97 changes, and record each non-mechanical change as an `Implementation:` line in
   Decisions.
5. **`tests/core_lsp.rs`.** Import `url::Url`.
   **`examples/fake_lsp.rs`, `tests/tools_lsp.rs`.** Add a `FAKE_LSP_LITERAL_URIS=1` mode in
   which the fake decodes `%5B`/`%5D` back to literal `[`/`]` in every URI it sends
   (publishDiagnostics, locations and call-hierarchy items), as `url`-based servers do. Add the
   literal-bracket integration tests (see Testing Strategy).
6. **AUTOMATIC_UPSTREAMS.** Run `cargo nextest run -p fontaine-sdk
   rig_refuses_a_long_retention_on_exactly_the_copied_upstreams`. It should pass unchanged
   (the lists match). If it fails, update the copy to match rig.
7. **Follow-up issue.** Open a GitHub issue "Upgrade tokenizers to 1.0 (pg2 scanner)" with
   labels `dependencies` and `tech-debt`. The body: the crate split, the API surface in
   `fontaine-sdk/src/guardian/scanner/pg2.rs` (`Tokenizer::from_bytes`, `with_padding`,
   `encode`, and the test's `WordLevel`/`Whitespace` builders), and the fact that the pg2 tests
   run nightly (`pg2.yml`).
8. **Re-survey.** `cargo update --dry-run --verbose 2>&1 | grep available` should list only the
   blocked and out-of-scope rows in Current State. Mention them in the PR body so that #920
   closes with the remainder recorded.
9. **Checks.** The core CI set from `rust/`: `cargo fmt --check`,
   `cargo clippy --all-targets -- -D warnings`, `cargo nextest run`, `cargo test --doc`,
   `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace` and `cargo deny check`. Also the
   Windows cross-check `IMGUI_SYS_SKIP_CC=1 cargo clippy --all-targets --target
   x86_64-pc-windows-gnu -- -D warnings`, because `tool.rs` has a `cfg(windows)` test that
   converts a URI with a drive letter.

## Files to Modify
- `rust/Cargo.toml`, `rust/Cargo.lock`
- `rust/fontaine-sdk/src/tools/lsp/{mod,client,diagnostics,manager,tool}.rs`
- `rust/fontaine-sdk/src/tools/lsp/uri.rs` (new)
- `rust/fontaine-sdk/tests/core_lsp.rs`
- `rust/fontaine-sdk/examples/fake_lsp.rs`, `rust/fontaine-sdk/tests/tools_lsp.rs`

## Trade-offs
- **Wait for async-lsp, versus an adapter.** #1013 waited. async-lsp has not released since
  2026-04, and upstream lsp-types#284 is still open, so waiting has no end date. The adapter is
  about a dozen lines plus one marker type, and it costs a second copy of lsp-types in the build.
- **Replace async-lsp with hand-rolled JSON-RPC framing.** Rejected: it is a much larger change,
  and it would re-own the framing, request-id and cancellation logic that async-lsp provides.
- **`lsp_types::Uri` as the internal key, versus keeping `url::Url`.** `Uri` compares raw
  strings, has no path conversion, and would change equality for every map in the store and the
  manager. Keeping `Url` limits the change to the wire boundary and keeps today's semantics.
- **Upgrade tokenizers 1.0 here.** Rejected: the API rewrite sits behind an opt-in security
  scanner whose tests do not run per PR. It deserves its own reviewed change.

## Decisions
- 2026-12-20 AFK: Server-sent URIs that RFC 3986 rejects (`file:///app/[id]/page.tsx`) are kept working under lsp-types 0.97 by having `Wire<T>` declare `Lenient<…>` `Params`/`Result`, whose Deserialize percent-encodes only invalid string values under lsp-types' `Uri`-typed keys (never inside `data`) before decoding, rather than keeping lsp-types at 0.95 — the issue asks for the upgrade, and async-lsp decodes these messages before `from_wire` could see them, so without this they would end the connection or fail the request.
- Implementation: 2026-12-20: `Lenient` only keeps an encoded string when it parses as a `Uri` *with a scheme*, because fluent_uri accepts a scheme-less relative reference, which would let `no scheme [here]` through instead of failing as the plan requires.
- Implementation: 2026-12-20: `Locator::place` takes the wire `Uri` (falling back to the raw string as the label when `from_wire` is `None`) and `place_url` takes the internal `Url`, because `nested_symbols` already holds a `Url` for the prepared file.

## Documentation
None. No user-facing behavior changes, and `docs/` does not name lsp-types or async-lsp. The
changelog entry is added by the PR step.

## Testing Strategy
- **Unit tests in `uri.rs`:**
  - A plain file path round-trips through `to_wire` → `from_wire` → `to_file_path`.
  - A path with `[id]`, a space and a non-ASCII character makes a valid `Uri` (`to_wire` does
    not panic) and round-trips to the same path.
  - `from_wire` of the server-encoded form (`%5Bid%5D`) equals the `Url` that
    `Url::from_file_path` gives for the literal path. This guards the store-key regression
    described in Design.
  - A non-`file` URI (`untitled:foo`, `https://…`) passes through as a `Url`.
  - On `cfg(windows)`: a drive-letter path round-trips.
  - `Lenient<PublishDiagnosticsParams>` and `Lenient<GotoDefinitionResponse>` (both a
    `Location` and a `LocationLink` with `targetUri`) deserialize a literal
    `file:///app/[id]/page.tsx`, and `from_wire` maps the result to the `Url::from_file_path`
    key. A `[`/`|` in diagnostic message text, in a `CallHierarchyItem.data` string and in an
    already-valid `%5B` URI comes through byte for byte. A string with no scheme still fails to
    deserialize. `Lenient` serializes exactly like `T`.
- **Literal-bracket integration tests** in `tools_lsp.rs`, with `FAKE_LSP_LITERAL_URIS=1` and a
  fixture file `app/[id]/page.tsx`:
  - Editing the file surfaces the published diagnostics for that path through the
    diagnostics stage. A later request on the same server succeeds, so the connection survived.
  - `definition` on the file answers with `app/[id]/page.tsx:<line>:<col>` and not an error.
- **Existing coverage:**
  - `fontaine-sdk/tests/tools_lsp.rs` drives the real `examples/fake_lsp.rs` child process. It
    exercises the handshake, `publishDiagnostics`, definition/references locations and shutdown
    through the `Wire` adapter end to end, so it catches a wrong `METHOD` or a dropped
    notification that a unit test of the adapter could not.
  - `core_lsp.rs`, `fontaine/tests/lsp.rs`, and the `client.rs`, `diagnostics.rs` and `tool.rs`
    unit tests must pass unchanged apart from the `Url` import.
  - `rig_refuses_a_long_retention_on_exactly_the_copied_upstreams` must stay green.
  - The `fontaine` headless contract tests validate against the new jsonschema.
  - `html_becomes_markdown` (`fontaine-sdk/tests/webfetch.rs`) checks htmd 0.8.1.

## Open Questions
None.

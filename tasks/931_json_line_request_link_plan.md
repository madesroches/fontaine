# Shared JSON-Line Request Link Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/931

## Overview

The ACP adapter (`fontaine/src/acp/router.rs`) and the Claude Agent SDK adapter
(`fontaine/src/claude_compat/router.rs`) each carry their own copy of the layer that sends
requests to the peer on stdout and matches the peer's answers back to the waiting caller. That
layer carries permission prompts, so it must fail closed; two copies mean a fix to one silently
skips the other. Extract it into one module, `fontaine/src/json_line.rs`, that owns the pending
map, the drop guard, id allocation, the end-of-input state and the writer task. Each protocol
keeps only its framing (how a request, a cancel and a response look on the wire) and its reader.

## Current State

Both routers hold the same pieces:

| Piece | ACP (`acp/router.rs`) | Claude SDK (`claude_compat/router.rs`) |
|---|---|---|
| `RequestError` | `:22` `Disconnected / Cancelled / Client(String)` | `:25` `Disconnected / Cancelled / Host(String)` |
| writer item | `Out::{Line, Flush}` `:83` | `Out::{Line, Flush}` `:92` |
| pending entry | `Pending { tx, scope }` `:76` | bare `oneshot::Sender` `:99` |
| drop guard | `PendingGuard` `:98`, sends `wire::cancel_request` | `PendingGuard` `:115`, sends `wire::control_cancel` |
| id format | `fontaine-{n}` `:166` | `fontaine-{n}` `:192` |
| `send` / `flush` | `:139` / `:148` | `:166` / `:172` |
| `request` | `:159`, framing `wire::request(id, method, params)` | `:191`, framing `wire::control_request(id, request)` |
| `resolve` | `:211` | `:215` |
| fail every pending | `end_input` `:218` | `fail_all` `:223`, from `end_input` `:231` and `close` `:426` |
| `READ_IDLE` | `:117` | `:134` |
| `write_loop` | `:239`, on a write error: `end_input()` | `:431`, on a write error: `cancel.trigger()` + `end_input(None)` |

What differs and stays per protocol:

- **Framing.** ACP: `wire::request` / `wire::cancel_request` (`acp/wire.rs:90,106`). Claude SDK:
  `wire::control_request` / `wire::control_cancel` (`claude_compat/wire.rs:220,224`).
- **Response mapping.** ACP maps JSON-RPC code `-32800` to `Cancelled` and any other error to
  `Client(message)` (`acp/router.rs:310-320`), and drops a response whose id is not a string.
  The Claude SDK maps an error response to `Host(error)` and a `control_cancel_request` to
  `Cancelled` (`claude_compat/router.rs:497-510`).
- **Scopes.** Only ACP tags a request with the session that asked, so `session/cancel` withdraws
  it (`cancel_scope`, `acp/router.rs:191`). The Claude SDK has one session and no scopes.
- **Readers and everything else.** ACP's `read_loop` dispatches JSON-RPC requests and
  notifications to a `Handler`. The Claude SDK router also owns the inbox, steering, control
  handlers and interrupts. None of that moves.

One defect sits in the copies today. ACP's `request` reads `ended` and then inserts into
`pending` without a lock that spans both (`acp/router.rs:167-177`), while `end_input` sets
`ended` and then drains `pending` (`:218-224`). If the end lands between the check and the
insert, the request is never resolved, and the caller waits forever instead of denying. The
Claude SDK copy avoids this by doing the check and the insert under its inbox lock.

Callers of `RequestError`:
- ACP: `acp/approver.rs` (`decode`, `read`, `decode_form`, `decode_answers`, tests), and
  `acp/session.rs:37,100`.
- Claude SDK: `claude_compat/approver.rs:17,152,291` and tests, `hooks.rs:51` (the error as a
  `source`), and `mcp.rs:70` (the error's `Display` in a JSON-RPC error message).

## Design

### Module `fontaine/src/json_line.rs` (bin-private, `mod json_line;` in `lib.rs`)

It lives in the bin, not the SDK, because both of its users are in the bin and the SDK's crate
root is a semver-stable surface.

```rust
/// Why a request to the peer got no answer. Every one is a denial for the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestError {
    /// The peer closed its end, or the run ended.
    Disconnected,
    /// The request was withdrawn: its turn was cancelled, or the peer cancelled it.
    Cancelled,
    /// The peer answered with an error.
    Rejected(String),
}
// Display: "the other end disconnected", "the request was cancelled",
//          "the other end answered with an error: {why}"; impl std::error::Error.

/// How long a reader waits for a chunk: forever, in effect.
pub const READ_IDLE: Duration = /* one year, as today */;

pub struct Link {
    out: mpsc::UnboundedSender<Out>,
    table: Mutex<Table>,          // pending map + `ended`, under one lock
    next_id: AtomicU64,
    ended: watch::Sender<bool>,   // for `wait_ended`
    cancel_frame: fn(&str) -> Value,
}

struct Table { pending: HashMap<String, Pending>, ended: bool }
struct Pending { tx: oneshot::Sender<Result<Value, RequestError>>, scope: Option<String> }

pub struct Outbox(mpsc::UnboundedReceiver<Out>);   // handed to `write_loop`

impl Link {
    pub fn new(cancel_frame: fn(&str) -> Value) -> (Link, Outbox);
    pub fn send(&self, line: Value);
    pub async fn flush(&self);
    /// Allocates `fontaine-{n}`, registers it, writes `frame(id)`, and waits without a time
    /// limit. Fails at once with `Disconnected` once the link has ended.
    pub async fn request(&self, scope: Option<&str>, frame: impl FnOnce(&str) -> Value)
        -> Result<Value, RequestError>;
    /// Resolves request `id`; an answer to nothing is ignored.
    pub fn resolve(&self, id: &str, answer: Result<Value, RequestError>);
    /// Withdraws every request tagged `scope`: sends its cancel frame and resolves it Cancelled.
    pub fn cancel_scope(&self, scope: &str);
    /// The peer is gone: marks the link ended and fails every pending request as Disconnected.
    pub fn end(&self);
    pub fn has_ended(&self) -> bool;
    pub async fn wait_ended(&self);
}

/// Writes each line, newline-terminated, and answers flushes in order. A write error calls
/// `on_closed` once and stops.
pub async fn write_loop<W: AsyncWrite + Unpin>(outbox: Outbox, out: W, on_closed: impl FnOnce());
```

The drop guard (`PendingGuard`) is private to `json_line`. A request dropped before its answer
is removed from the table and its `cancel_frame` is written, exactly as both copies do today.

`request` checks `ended` and inserts the pending entry under the one `table` lock, and `end`
sets `ended` and drains the map under that same lock. That closes the ACP race described above.

### ACP router

- `Connection` holds `link: Link` in place of `out`, `pending`, `next_id` and `ended`.
  `Link::new(wire::cancel_request)`.
- `send`, `flush`, `wait_ended` and `cancel_scope` forward to the link. `notify` stays.
- `request(scope, method, params)` becomes
  `self.link.request(scope, |id| wire::request(id, method, params)).await`.
- The `Inbound::Response` arm keeps its own mapping (`-32800` → `Cancelled`, other →
  `Rejected(message)`) and calls `link.resolve`.
- `end_input` becomes `link.end()`. `write_loop`'s `on_closed` is `conn.link.end()`.
- `pub use crate::json_line::RequestError;` keeps `super::router::RequestError` paths working
  for `approver.rs` and `session.rs`. `RequestError::Client(..)` becomes `Rejected(..)` in
  `acp/approver.rs`'s tests.

### Claude SDK router

- `Router` holds `link: Link` in place of `out`, `pending` and `next_id`.
  `Link::new(wire::control_cancel)`.
- `request(body)` becomes `self.link.request(None, |id| wire::control_request(id, body))`. The
  current inbox-based guard (`inbox.eof || inbox.failed.is_some()`) is replaced by the link's own
  `ended` check: every place that sets `inbox.eof` already goes through `end_input`, which now
  calls `link.end()`.
- `fail_all` goes. `end_input` calls `link.end()` after updating the inbox. `close()` calls
  `link.end()`. That also makes a request made after `close` fail at once instead of hanging on
  a peer nobody reads; nothing makes such a request today.
- The `ControlResponse` arm maps an error to `Rejected(error)`; the `ControlCancel` arm keeps
  `resolve(.., Cancelled)` and its handler abort.
- `write_loop`'s `on_closed` keeps today's behaviour: `cancel.trigger()` then `end_input(None)`.
- `pub use crate::json_line::RequestError;` as for ACP. `RequestError::Host(..)` becomes
  `Rejected(..)` in its tests and in `claude_compat/approver.rs`'s tests.

### Error wording

The two `Display` texts collapse into one neutral text, since one enum no longer knows which
peer it came from. That text reaches a person in three places, each already prefixed with who
the peer is: `the host's permission callback gave no answer: …`
(`claude_compat/approver.rs:159`), the hook failure's `source`, and the SDK MCP bridge's
JSON-RPC error message. ACP's approver never shows the text. No test asserts the old wording.

## Implementation Steps

1. Add `rust/fontaine/src/json_line.rs` with `RequestError`, `READ_IDLE`, `Link`, `Outbox`,
   the private `Out`, `Table`, `Pending` and `PendingGuard`, and `write_loop`. Register
   `mod json_line;` in `rust/fontaine/src/lib.rs`.
2. Rewrite the correlation half of `rust/fontaine/src/acp/router.rs` on `Link`, as above.
3. Rewrite the correlation half of `rust/fontaine/src/claude_compat/router.rs` on `Link`, as
   above.
4. Rename `Client`/`Host` to `Rejected` in `acp/approver.rs` and `claude_compat/approver.rs`
   (tests), and fix any other use the compiler finds.
5. Add the shared tests below to `json_line.rs`. Keep every existing router test unchanged
   apart from the variant rename.

## Files to Modify

- `rust/fontaine/src/json_line.rs` (new)
- `rust/fontaine/src/lib.rs`
- `rust/fontaine/src/acp/router.rs`
- `rust/fontaine/src/claude_compat/router.rs`
- `rust/fontaine/src/acp/approver.rs`
- `rust/fontaine/src/claude_compat/approver.rs`

## Trade-offs

- **Bin module, not the SDK next to `line_reader`.** Only the bin uses it, and putting it in the
  SDK would add it to the documented semver surface for no outside user.
- **Framing as a closure plus a `fn` pointer, not a protocol trait.** The only per-protocol
  inputs to the shared layer are "build the request line for this id" and "build the cancel line
  for this id". The response matching stays in each reader, which already parses its own wire
  format, so a trait with three methods would wrap two one-liners and still not own the reader.
- **One `RequestError`, not a generic error type.** Both enums have the same three meanings and
  every caller treats them alike (any `Err` is a denial). A type parameter for the peer's name
  would only preserve two wordings of the same message.
- **Scopes in the shared table for both protocols.** The Claude SDK passes `None`. One
  `Option<String>` per pending entry is cheaper than two table types.

## Decisions

## Documentation

None. The layer is internal, and no page under `docs/` describes it. The changelog entry is
added at PR time.

## Testing Strategy

Unit tests in `json_line.rs` over a `tokio::io::duplex` pipe, with a toy framing
(`{"id": …}` requests, `{"cancel": …}` cancels):

- A request writes `frame(id)` with an id `fontaine-<n>`, and `resolve` with that id returns
  the answer to the caller.
- A response with an unknown id is ignored and leaves the pending request waiting; the real
  answer still resolves it.
- `end` while a request is pending resolves it `Disconnected`; a request made after `end`
  fails at once with `Disconnected` and writes nothing.
- `cancel_scope` writes the cancel frame and resolves only the requests of that scope as
  `Cancelled`.
- Dropping a pending request (aborting its task) writes the cancel frame once; an answered
  request writes none.
- A write error on the output calls `on_closed`, and `flush` returns once earlier lines are
  written.
- The end-versus-request race: many `request` tasks racing one `end` all finish (under a
  timeout) with `Disconnected` or a written request that `end` then failed. None waits forever.
  This pins the ACP hang.

The existing tests of both routers (`acp/router.rs`, `claude_compat/router.rs`,
`claude_compat/mcp.rs`, both approvers) keep their protocol-specific coverage and are the
regression net for the rewiring. The `fontaine` integration tests for both surfaces
(`cargo test -p fontaine`) run unchanged.

## Open Questions

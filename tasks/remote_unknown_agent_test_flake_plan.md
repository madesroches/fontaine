# Remote Unknown-Agent Test Flake Plan

**GitHub Issue**: https://github.com/madesroches/fontaine/issues/994

## Overview

`a_message_or_stop_for_an_unknown_agent_is_refused_with_a_notice_and_audited`
(`rust/fontaine-tui/tests/remote.rs`) fails under load with `a client event in time: Elapsed(())`.
The test assumes the host's `Accepted` ack reaches the device before the refusal notice. The product
does not guarantee that order, and under load the notice arrives first. The test's `Accepted` wait
then reads and throws away the notice, and the next wait runs out its 30 s timeout waiting for a
notice that already went by. The fix is in the test: wait for the ack and the effect in either order.
One sibling test, `a_device_clear_clears_the_host_and_keeps_the_device_attached`, has the same race
and gets the same fix.

## Current State

### Reproduction

The issue lists four possible causes. A reproduction separated them. The setup ran 40 copies of the
test binary at once, in three waves, on a 20-core machine:
`target/debug/.../remote-* --exact a_message_or_stop_for_an_unknown_agent_is_refused_with_a_notice_and_audited`.
3 of 120 runs failed, all at `remote.rs:74` (`until`'s timeout). A temporary `eprintln!` of every
client event in `until` showed what a failing run received:

```
Paired
Connected
Snapshot { seq: 7, .. }
Notice { text: "there is no agent no-such-agent" }   <- before the ack
Accepted { message_id: "am1" }
<30 s of silence, then the timeout>
```

A passing run gets `Accepted` and then `Notice`. The audit-read race and the "event coalesced into a
snapshot" causes are ruled out: the run never got as far as the audit read, and the notice did
arrive as a `Notice` event. The timeout was not too short; the event it waited for had already been
consumed.

### Why the order varies

When a device message arrives, the connection task (`fontaine-remote/src/server.rs`, `dispatch`)
calls `HostSession::client_message`. Only after that call returns does it push the reply to the
device's queue (`tell(registration, ...)`, `server.rs:743`).

For `ClientMsg::AgentMessage`, `RemoteSurface::client_message`
(`fontaine-tui/src/remote/surface.rs:590-603`) pushes a `DeviceInput::AgentMessage`, calls
`self.wake()`, and returns `Handled::Accepted`. The wake lets the terminal UI loop
(`fontaine-tui/src/ui/remote.rs:839`) run `apply_agent_message` on another thread. For an unknown
agent, that call writes the `agent_message_refused` audit record and then pushes the notice to the
same device queue with `hub().notice_to` (`ui/remote.rs:1255-1270`). The loop's notice push and the
connection task's `tell` race for the queue. The ack is not ordered before the effects it acknowledges.

Every message the surface queues and wakes on has the same shape: `queue_line` (prompts, lines,
commands, shell lines) wakes before it returns `Accepted`. The order is not documented anywhere.
`docs/remote.md` says only that `accepted` means queued. No client depends on it either:
`send_message` (`fontaine-remote/src/client.rs:466`) skips every event other than its own
ack/rejection, and the Android app and `client_ui` ignore `Accepted`.

### Sibling tests in `remote.rs`

The issue asks for a check of every test that uses the same patterns:

| Test | Waits | Race? |
|---|---|---|
| unknown agent (this one) | `Accepted am1`, then a `Notice` the UI loop pushes | **yes** (reproduced) |
| `a_device_clear_clears_the_host_and_keeps_the_device_attached` | `Accepted s1`, then `Truncate { len: 0 }` the loop publishes after it runs `/clear` | **yes**, same shape; not seen in 120 loaded runs because the clear does more work before it publishes |
| same test, `Accepted m2` | only the ack | no |
| `a_paired_device_prompts_…`, `a_device_shell_line_…` | `Accepted`, then the **host screen** | no: the screen is not a client event, so nothing is consumed |
| `a_device_cannot_run_guardian_disable_…`, `a_device_cannot_pick_dont_ask_…` | a `Notice` the connection task sends itself (`Handled::Notice`), or one the loop sends with no ack (`Handled::Silent`) | no: nothing comes before it |
| `an_afk_session_asks_no_device_…`, every `Connected` wait | `Connected` is emitted by the client itself before it reads any frame (`client.rs:360`) | no |
| `rules(w)` read after `w.run` | every refusal and acceptance is audited synchronously (`record_decision` appends before it returns) before its notice/ack is pushed | no |

## Design

Add one helper to `rust/fontaine-tui/tests/remote.rs` that waits for two client events in either
order. It is built on `until`, so the 30 s bound, the `Failed` panic and the reading of the same
`client.events` stream all stay as they are:

```rust
/// Waits for both events, in either order: an ack and an effect the session loop produces race
/// for the device's queue.
async fn until_both<A, B>(
    client: &mut Client,
    mut first: impl FnMut(&ClientEvent) -> Option<A>,
    mut second: impl FnMut(&ClientEvent) -> Option<B>,
) -> (A, B) {
    let (mut a, mut b) = (None, None);
    until(client, |e| {
        if a.is_none() { a = first(e); }
        if b.is_none() { b = second(e); }
        // take both once both are in
        ...
    })
    .await
}
```

(The implementer picks the exact closure shape. Since `until` takes `FnMut(&ClientEvent) -> Option<T>`,
the closure fills both slots and returns `Some(())` once both are filled. The values are then taken
out after the call.)

Use it in:

1. **The unknown-agent test**: wait for `Accepted am1` and the `"no agent"` notice together. The
   `StopAgent` step is unchanged, since `StopAgent` is `Handled::Silent` and its notice is the only
   event.
2. **`a_device_clear_clears_the_host_and_keeps_the_device_attached`**: wait for `Accepted s1` and
   `Truncate { len: 0 }` together. Keep the `Bye => panic!` guard as part of the `second` pick.

No product code changes, and the timeout stays at 30 s.

## Implementation Steps

1. In `rust/fontaine-tui/tests/remote.rs`, add `until_both` next to `until`.
2. Rewrite the two waits in the unknown-agent test as one `until_both` call. Keep the
   `text.contains("no-such-agent")` assertion.
3. Rewrite the `s1` ack and the `Truncate` waits in `a_device_clear_clears_the_host_and_keeps_the_device_attached`
   as one `until_both` call.
4. Run the stress loop below on both tests and check for 0 failures.

## Files to Modify

- `rust/fontaine-tui/tests/remote.rs`

## Trade-offs

- **Make the product order the ack first** (defer the surface's `wake()` until after `tell`, or have
  the surface push the ack itself before it publishes the input). This would make the order a
  guarantee. But the decision would have to cross the `HostSession` trait into `fontaine-remote`'s
  connection task, or the ack would be pushed from two places. No client relies on the order, and
  `docs/remote.md` never promised it. A protocol guarantee nobody consumes is not worth a trait
  change, so the test is wrong to assume the order.
- **Raise the timeout or retry**: ruled out by the issue and by AGENTS.md. A longer timeout would
  not help in any case, because the awaited event was already consumed.
- **A deterministic regression test that forces the notice-first order**: the race sits between
  two production threads with no seam to hold one back, and adding a test-only hook to the surface
  would be product code for a test. The rewritten test pins the bug instead: it passes in both
  orders, and the order that failed comes up about 2.5% of the time under the stress loop.

## Decisions

## Documentation

None. No behavior changes, and `docs/remote.md` already describes `accepted` as "queued" without
promising an order.

## Testing Strategy

- The two rewritten tests are the regression coverage for this bug. They now accept either order,
  including the notice-first order the reproduction captured.
- CI runs `cargo test -p fontaine-tui --test remote` as usual.
- The verification for this change is the stress loop that reproduced the failure. Before the fix
  it failed 3 times in 120 runs; after it, run it on both tests and expect 0 failures:

  ```sh
  # from rust/, after `cargo test -p fontaine-tui --test remote --no-run`
  for wave in 1 2 3 4 5; do
    for i in $(seq 1 40); do
      ( "$BIN" --exact "$TEST" >/dev/null 2>&1 || echo FAIL ) &
    done; wait
  done
  ```

## Open Questions

None.

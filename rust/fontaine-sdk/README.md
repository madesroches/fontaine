# fontaine-sdk

The embeddable Fontaine agent: a guarded coding agent another Rust program runs in process. Build a
session with `SessionBuilder`, register tools (`HostTool`) and hooks (`CallbackHook`), answer
approvals through an `Approver`, and read the run as a stream of `Event`s, which serialize to the
same `headless-v1` JSON that `fontaine -p` prints.

## Guarded by design

Every consequential tool call first passes a deterministic floor (deny, then ask, then protected
paths) that no permission mode reaches past, then a guardian model judges it. The guardian is
fail-closed: an error, a timeout or an unparseable verdict is a denial. See the
[guardian documentation](https://madesroches.github.io/fontaine/guardian.html).

## Example

```rust,no_run
use fontaine_sdk::{PermissionMode, SessionBuilder};
use futures::StreamExt;

# async fn demo() -> Result<(), fontaine_sdk::EmbedError> {
let mut session = SessionBuilder::new(".")
    .mode(PermissionMode::Manual)
    .build()
    .await?;
let mut turn = session.send("list the files here");
while let Some(event) = turn.next().await {
    println!("{}", serde_json::to_string(&event?).expect("an event serializes"));
}
drop(turn);
session.close().await?;
# Ok(())
# }
```

## Stability

The crate is `0.x`. The crate root and the `permissions`, `config` and `error` modules are the
stable surface, and so are `Event`, the serialization of its payload types and `SCHEMA_VERSION`. The
`events` builder functions take core types and are not stable. The `core`, `tools`, `agents`,
`guardian`, `assemble`, `run`, `procgroup`, `error_chain` and `lock` modules are public because the `fontaine` binary, its terminal UI
and the evals are built on them; they carry no stability promise.

## Features

`pg2` enables the PromptGuard 2 tool-result scanner. Its weights are Meta's, under the Llama 4
Community License, a gated Hugging Face download that Fontaine never bundles. See
[the license section](https://madesroches.github.io/fontaine/guardian.html#promptguard-2-and-the-llama-4-community-license)
of the guardian documentation.

## Links

- [Documentation site](https://madesroches.github.io/fontaine/)
- [Embedding guide](https://madesroches.github.io/fontaine/embedding.html)
- [API reference on docs.rs](https://docs.rs/fontaine-sdk)
- [Repository](https://github.com/madesroches/fontaine)
- [License (Apache-2.0)](https://github.com/madesroches/fontaine/blob/main/LICENSE)

use super::*;
use rig_memory::MemoryStore;

#[tokio::test]
async fn appends_to_an_empty_log() {
    let store = MemoryStore::default();
    append_messages(&store, "main", &[Arc::new(Message::user("one"))])
        .await
        .unwrap();
    let conversation = load_async(&store, "main").await.unwrap();
    let texts: Vec<_> = conversation
        .messages()
        .iter()
        .map(|m| format!("{m:?}"))
        .collect();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains("one"));
}

#[tokio::test]
async fn appends_onto_an_existing_log() {
    let store = MemoryStore::default();
    append_messages(&store, "main", &[Arc::new(Message::user("one"))])
        .await
        .unwrap();
    append_messages(&store, "main", &[Arc::new(Message::assistant("two"))])
        .await
        .unwrap();
    let conversation = load_async(&store, "main").await.unwrap();
    assert_eq!(conversation.messages().len(), 2);
}

#[tokio::test]
async fn a_torn_log_remains_readable() {
    let dir = tempfile::tempdir().unwrap();
    let store = rig_memory::DirStore::open(dir.path()).unwrap();
    append_messages(&store, "main", &[Arc::new(Message::user("one"))])
        .await
        .unwrap();
    // A crash mid-write leaves a torn tail: bytes after the last newline.
    let log = dir.path().join("logs").join("main.jsonl");
    let mut bytes = std::fs::read(&log).unwrap();
    bytes.extend_from_slice(b"{\"torn");
    std::fs::write(&log, bytes).unwrap();
    let conversation = load_async(&store, "main").await.unwrap();
    assert_eq!(conversation.messages().len(), 1);
    append_messages(&store, "main", &[Arc::new(Message::user("two"))])
        .await
        .unwrap();
    let conversation = load_async(&store, "main").await.unwrap();
    assert_eq!(conversation.messages().len(), 2);
}

#[derive(Default)]
struct Warnings(std::sync::Mutex<Vec<String>>);

impl Approver for Warnings {
    fn approve<'a>(
        &'a self,
        _request: crate::core::permissions::ApprovalRequest,
    ) -> futures::future::BoxFuture<'a, crate::core::permissions::Answer> {
        Box::pin(async { crate::core::permissions::Answer::Deny { feedback: None } })
    }

    fn warn(&self, message: &str) {
        self.0.lock().unwrap().push(message.to_string());
    }
}

fn hook(store: Arc<MemoryStore>) -> (InflightHook<Arc<MemoryStore>>, Arc<Warnings>) {
    let warnings = Arc::new(Warnings::default());
    let hook = InflightHook::new(store, "agent-1".into(), warnings.clone());
    (hook, warnings)
}

fn user(text: &str) -> Arc<Message> {
    Arc::new(Message::user(text))
}

async fn journal(store: &MemoryStore) -> Vec<String> {
    let c = load_async(store, "agent-1.inflight").await.unwrap();
    c.messages().iter().map(|m| format!("{m:?}")).collect()
}

async fn save_main(store: &MemoryStore, messages: &[Arc<Message>]) {
    append_messages(store, "agent-1", messages).await.unwrap();
}

/// A run that makes two model calls: the prompt, then an assistant turn and a tool result.
async fn two_calls<S: AsyncStore + Send + Sync>(
    hook: &InflightHook<S>,
    pad: &Scratchpad,
    prompt: &str,
) {
    hook.call(pad, &[], &Message::user(prompt)).await;
    let history = [user(prompt), Arc::new(Message::assistant("calling"))];
    hook.call(pad, &history, &Message::user("tool result"))
        .await;
}

#[tokio::test]
async fn the_journal_holds_the_committed_messages_in_order() {
    let store = Arc::new(MemoryStore::default());
    let (hook, _) = hook(store.clone());
    let pad = Scratchpad::default();
    hook.start(&pad, 0).await;
    hook.call(&pad, &[], &Message::user("go")).await;
    assert_eq!(journal(&store).await.len(), 1);
    let history = [user("go"), Arc::new(Message::assistant("calling"))];
    hook.call(&pad, &history, &Message::user("tool result"))
        .await;
    let lines = journal(&store).await;
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].contains("go") && lines[1].contains("calling"));
    assert!(lines[2].contains("tool result"));
}

#[tokio::test]
async fn input_history_is_not_journaled() {
    let store = Arc::new(MemoryStore::default());
    let (hook, _) = hook(store.clone());
    let pad = Scratchpad::default();
    let input = [user("old"), Arc::new(Message::assistant("older"))];
    hook.start(&pad, input.len()).await;
    let history = input.to_vec();
    hook.call(&pad, &history, &Message::user("new")).await;
    let lines = journal(&store).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("new"));
}

#[tokio::test]
async fn a_response_settle_empties_the_journal() {
    let store = Arc::new(MemoryStore::default());
    let (hook, _) = hook(store.clone());
    let pad = Scratchpad::default();
    hook.start(&pad, 0).await;
    two_calls(&hook, &pad, "go").await;
    hook.settle(&pad, None).await;
    assert!(journal(&store).await.is_empty());
}

#[tokio::test]
async fn an_error_settle_empties_the_journal_once_the_log_holds_the_messages() {
    let store = Arc::new(MemoryStore::default());
    let (hook, warnings) = hook(store.clone());
    let pad = Scratchpad::default();
    hook.start(&pad, 0).await;
    two_calls(&hook, &pad, "go").await;
    save_main(&store, &[user("go"), user("a"), user("b")]).await;
    hook.settle(&pad, Some(3)).await;
    assert!(journal(&store).await.is_empty());
    assert!(warnings.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_error_settle_keeps_the_journal_when_the_log_lacks_the_messages() {
    let store = Arc::new(MemoryStore::default());
    let (hook, warnings) = hook(store.clone());
    let pad = Scratchpad::default();
    hook.start(&pad, 0).await;
    two_calls(&hook, &pad, "go").await;
    hook.settle(&pad, Some(3)).await;
    assert_eq!(journal(&store).await.len(), 3);
    assert_eq!(warnings.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_kept_journal_is_carried_through_the_next_run() {
    let store = Arc::new(MemoryStore::default());
    let (hook, _) = hook(store.clone());
    let first = Scratchpad::default();
    hook.start(&first, 0).await;
    two_calls(&hook, &first, "first").await;
    hook.settle(&first, Some(3)).await;
    let kept = journal(&store).await;
    assert_eq!(kept.len(), 3);

    let second = Scratchpad::default();
    hook.start(&second, 0).await;
    assert_eq!(journal(&store).await, kept, "run start must not truncate");
    two_calls(&hook, &second, "second").await;
    assert_eq!(journal(&store).await.len(), 6);
    hook.settle(&second, None).await;
    assert_eq!(journal(&store).await, kept);
}

#[tokio::test]
async fn a_settle_without_a_run_start_leaves_the_journal_alone() {
    let store = Arc::new(MemoryStore::default());
    let (hook, warnings) = hook(store.clone());
    let started = Scratchpad::default();
    hook.start(&started, 0).await;
    hook.call(&started, &[], &Message::user("go")).await;
    let fresh = Scratchpad::default();
    hook.call(&fresh, &[], &Message::user("ignored")).await;
    hook.settle(&fresh, Some(0)).await;
    hook.settle(&fresh, None).await;
    assert_eq!(journal(&store).await.len(), 1);
    assert!(warnings.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_torn_journal_still_loads_and_is_carried() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(rig_memory::DirStore::open(dir.path()).unwrap());
    let warnings = Arc::new(Warnings::default());
    let hook = InflightHook::new(store.clone(), "agent-1".into(), warnings);
    let pad = Scratchpad::default();
    hook.start(&pad, 0).await;
    hook.call(&pad, &[], &Message::user("go")).await;
    let log = dir.path().join("logs").join("agent-1.inflight.jsonl");
    let mut bytes = std::fs::read(&log).unwrap();
    bytes.extend_from_slice(b"{\"torn");
    std::fs::write(&log, bytes).unwrap();
    let loaded = load_async(&*store, "agent-1.inflight").await.unwrap();
    assert_eq!(loaded.messages().len(), 1);

    let next = Scratchpad::default();
    hook.start(&next, 0).await;
    hook.call(&next, &[], &Message::user("again")).await;
    assert_eq!(
        load_async(&*store, "agent-1.inflight")
            .await
            .unwrap()
            .messages()
            .len(),
        2
    );
    hook.settle(&next, None).await;
    assert_eq!(
        load_async(&*store, "agent-1.inflight")
            .await
            .unwrap()
            .messages()
            .len(),
        1
    );
}

/// A store whose reads fail.
struct Broken;

impl AsyncStore for Broken {
    async fn read_log_async(&self, _: &str) -> std::io::Result<Vec<u8>> {
        Err(std::io::Error::other("disk gone"))
    }
    async fn append_log_async(
        &self,
        _: &str,
        _: u64,
        _: &[u8],
    ) -> Result<(), rig_memory::LogWriteError> {
        Err(std::io::Error::other("disk gone").into())
    }
    async fn replace_log_async(
        &self,
        _: &str,
        _: u64,
        _: &[u8],
    ) -> Result<(), rig_memory::LogWriteError> {
        Err(std::io::Error::other("disk gone").into())
    }
    async fn read_file_async(&self, _: &str) -> std::io::Result<Vec<u8>> {
        Err(std::io::Error::other("disk gone"))
    }
    async fn write_file_async(&self, _: &str, _: &[u8]) -> std::io::Result<()> {
        Err(std::io::Error::other("disk gone"))
    }
}

#[tokio::test]
async fn a_store_failure_warns_once_and_the_run_continues() {
    let warnings = Arc::new(Warnings::default());
    let hook = InflightHook::new(Broken, "agent-1".into(), warnings.clone());
    let pad = Scratchpad::default();
    hook.start(&pad, 0).await;
    hook.call(&pad, &[], &Message::user("go")).await;
    hook.call(&pad, &[user("go")], &Message::user("more")).await;
    hook.settle(&pad, None).await;
    let warned = warnings.0.lock().unwrap();
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(warned[0].contains("disk gone"), "{warned:?}");
}

/// A store whose first read of the in-flight journal fails, then heals: a
/// transient read hiccup.
struct FlakyRead {
    inner: MemoryStore,
    failed: std::sync::atomic::AtomicBool,
}

impl AsyncStore for FlakyRead {
    async fn read_log_async(&self, name: &str) -> std::io::Result<Vec<u8>> {
        if name.ends_with(".inflight")
            && !self.failed.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(std::io::Error::other("disk gone"));
        }
        self.inner.read_log_async(name).await
    }
    async fn append_log_async(
        &self,
        name: &str,
        len: u64,
        bytes: &[u8],
    ) -> Result<(), rig_memory::LogWriteError> {
        self.inner.append_log_async(name, len, bytes).await
    }
    async fn replace_log_async(
        &self,
        name: &str,
        len: u64,
        bytes: &[u8],
    ) -> Result<(), rig_memory::LogWriteError> {
        self.inner.replace_log_async(name, len, bytes).await
    }
    async fn read_file_async(&self, name: &str) -> std::io::Result<Vec<u8>> {
        self.inner.read_file_async(name).await
    }
    async fn write_file_async(&self, name: &str, bytes: &[u8]) -> std::io::Result<()> {
        self.inner.write_file_async(name, bytes).await
    }
}

/// The regression the root hook's run-start stop guards: a transient journal
/// read failure must not let the root run continue unjournaled, completing tool
/// rounds an interrupt would fold away. The stop settles the run through the error
/// path before its first model call; the recovery save writes the run's committed
/// messages to `main`, and the settle clears the partial evidence.
#[tokio::test]
async fn a_root_hook_stops_when_the_journal_read_fails_and_the_turn_is_saved() {
    let inner = MemoryStore::default();
    let store = FlakyRead {
        inner: inner.clone(),
        failed: std::sync::atomic::AtomicBool::new(false),
    };
    let warnings = Arc::new(Warnings::default());
    let hook = InflightHook::root(store, "main".into(), warnings);
    let pad = Scratchpad::default();
    let err = hook
        .start(&pad, 0)
        .await
        .expect("the read failure surfaces");
    hook.record_run(&Message::user("go"), 0).await;
    let RunStartAction::Stop(reason) = hook.unreadable_start(&err) else {
        panic!("the root run is stopped: {err}");
    };
    assert!(
        reason.contains("the turn could not be journaled"),
        "{reason}"
    );
    assert!(reason.contains("disk gone"), "{reason}");
    // The stop lands before the run's first model call, so no call can commit a
    // round an interrupt would lose; the guard stays up after the store heals.
    assert!(hook.call(&pad, &[], &Message::user("go")).await.is_none());

    // rig settles the stopped run as an error. Its history is the prompt alone; the
    // recovery hook saves it to `main`, and the settle clears the run record.
    append_messages(&inner, "main", &[user("go")])
        .await
        .unwrap();
    hook.settle(&pad, Some(1)).await;
    let main = texts(&inner, "main").await;
    assert_eq!(main.len(), 1, "{main:?}");
    assert!(main[0].contains("go"), "{main:?}");
    assert!(texts(&inner, "main.inflight").await.is_empty());
    assert!(RUN_RECORD.read(&inner, "main").await.unwrap().is_none());
    // The fold before the next turn finds a settled conversation: nothing is
    // unsettled, so no marker and no second copy of the prompt.
    let folded = fold_unsettled(&inner, "main", Unsettled::User, None)
        .await
        .unwrap();
    assert!(!folded);
    assert_eq!(texts(&inner, "main").await.len(), 1);
}

/// A child agent cannot journal either, but its own recovery append makes the whole
/// run retriable, so it warns and goes on.
#[tokio::test]
async fn a_child_hook_warns_and_continues_when_the_journal_read_fails() {
    let store = FlakyRead {
        inner: MemoryStore::default(),
        failed: std::sync::atomic::AtomicBool::new(false),
    };
    let warnings = Arc::new(Warnings::default());
    let hook = InflightHook::new(store, "agent-1".into(), warnings.clone());
    let pad = Scratchpad::default();
    let err = hook
        .start(&pad, 0)
        .await
        .expect("the read failure surfaces");
    assert!(
        matches!(hook.unreadable_start(&err), RunStartAction::Continue),
        "a child run is not stopped on a journal read hiccup"
    );
    let warned = warnings.0.lock().unwrap();
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(warned[0].contains("disk gone"), "{warned:?}");
}

/// A store whose append after `grace` successful ones fails once, then
/// heals: a transient journal hiccup.
struct Flaky {
    inner: MemoryStore,
    grace: std::sync::Mutex<usize>,
    failed: std::sync::atomic::AtomicBool,
}

impl AsyncStore for Flaky {
    async fn read_log_async(&self, name: &str) -> std::io::Result<Vec<u8>> {
        self.inner.read_log_async(name).await
    }
    async fn append_log_async(
        &self,
        name: &str,
        len: u64,
        bytes: &[u8],
    ) -> Result<(), rig_memory::LogWriteError> {
        if !self.failed.load(std::sync::atomic::Ordering::SeqCst) {
            let mut grace = self.grace.lock().unwrap();
            if *grace > 0 {
                *grace -= 1;
            } else {
                self.failed.store(true, std::sync::atomic::Ordering::SeqCst);
                return Err(std::io::Error::other("disk full").into());
            }
        }
        self.inner.append_log_async(name, len, bytes).await
    }
    async fn replace_log_async(
        &self,
        name: &str,
        len: u64,
        bytes: &[u8],
    ) -> Result<(), rig_memory::LogWriteError> {
        self.inner.replace_log_async(name, len, bytes).await
    }
    async fn read_file_async(&self, name: &str) -> std::io::Result<Vec<u8>> {
        self.inner.read_file_async(name).await
    }
    async fn write_file_async(&self, name: &str, bytes: &[u8]) -> std::io::Result<()> {
        self.inner.write_file_async(name, bytes).await
    }
}

#[tokio::test]
async fn a_child_hook_warns_and_continues_on_a_failed_append() {
    let inner = MemoryStore::default();
    let store = Flaky {
        inner: inner.clone(),
        grace: std::sync::Mutex::new(1),
        failed: std::sync::atomic::AtomicBool::new(false),
    };
    let warnings = Arc::new(Warnings::default());
    let hook = InflightHook::new(store, "agent-1".into(), warnings.clone());
    let pad = Scratchpad::default();
    hook.start(&pad, 0).await;
    assert!(hook.call(&pad, &[], &Message::user("go")).await.is_none());
    let history = [user("go"), Arc::new(Message::assistant("calling"))];
    let reason = hook
        .call(&pad, &history, &Message::user("tool result"))
        .await;
    assert!(
        reason.is_none(),
        "a child run is not stopped on a journal hiccup: {reason:?}"
    );
    // The store healed; the next call journals what the failed append lost.
    hook.call(&pad, &history, &Message::user("tool result"))
        .await;
    assert_eq!(texts(&inner, "agent-1.inflight").await.len(), 3);
}

/// The regression the root hook's stop guards: a transient append failure
/// after a finished tool round must not let a later interrupt fold a
/// partial journal and lose the round. The stop settles the run through
/// the error path; the recovery save writes the run's full committed
/// messages to `main`, and the settle cuts the partial journal.
#[tokio::test]
async fn a_root_hook_stops_on_a_failed_append_and_the_full_turn_is_saved() {
    let inner = MemoryStore::default();
    let store = Flaky {
        inner: inner.clone(),
        grace: std::sync::Mutex::new(1),
        failed: std::sync::atomic::AtomicBool::new(false),
    };
    let warnings = Arc::new(Warnings::default());
    let hook = InflightHook::root(store, "main".into(), warnings);
    let pad = Scratchpad::default();
    hook.start(&pad, 0).await;
    hook.record_run(&Message::user("go"), 0).await;
    assert!(hook.call(&pad, &[], &Message::user("go")).await.is_none());
    let history = [user("go"), Arc::new(Message::assistant("calling"))];
    let reason = hook
        .call(&pad, &history, &Message::user("tool result"))
        .await
        .expect("the root hook stops the attempt");
    assert!(
        reason.contains("the turn could not be journaled"),
        "{reason}"
    );
    assert!(reason.contains("disk full"), "{reason}");
    // The journal holds only the first call's message: the finished round
    // the failed append lost.
    assert_eq!(texts(&inner, "main.inflight").await.len(), 1);

    // rig settles the stopped run as an error. The recovery hook runs
    // first and saves the run's full committed messages, the finished
    // round included — not the partial journal.
    let committed = [
        user("go"),
        Arc::new(Message::assistant("calling")),
        user("tool result"),
    ];
    append_messages(&inner, "main", &committed).await.unwrap();
    hook.settle(&pad, Some(3)).await;

    let main = texts(&inner, "main").await;
    assert_eq!(main.len(), 3, "{main:?}");
    assert!(
        main[1].contains("calling") && main[2].contains("tool result"),
        "{main:?}"
    );
    assert!(texts(&inner, "main.inflight").await.is_empty());
    assert!(RUN_RECORD.read(&inner, "main").await.unwrap().is_none());
    // The fold before the next turn finds a settled conversation: nothing
    // is unsettled, so no marker and no second copy of the turn.
    let folded = fold_unsettled(&inner, "main", Unsettled::User, None)
        .await
        .unwrap();
    assert!(!folded);
    assert_eq!(texts(&inner, "main").await.len(), 3);
}

async fn texts(store: &(impl AsyncStore + ?Sized), log: &str) -> Vec<String> {
    let c = load_async(store, log).await.unwrap();
    c.messages().iter().map(|m| format!("{m:?}")).collect()
}

/// A main log holding one earlier exchange, and a journal holding a run's prompt, its
/// tool-call turn and the tool result.
async fn interrupted(store: &MemoryStore) {
    append_messages(
        store,
        "main",
        &[user("earlier"), Arc::new(Message::assistant("answered"))],
    )
    .await
    .unwrap();
    append_messages(
        store,
        "main.inflight",
        &[
            user("go"),
            Arc::new(Message::assistant("calling")),
            user("tool result"),
        ],
    )
    .await
    .unwrap();
}

fn fallback(prompt: &str, log_len_before: usize) -> Option<Fallback> {
    Some(Fallback {
        prompt: Message::user(prompt),
        log_len_before,
    })
}

#[tokio::test]
async fn a_fold_appends_the_journal_then_the_marker_and_empties_the_journal() {
    let store = MemoryStore::default();
    interrupted(&store).await;
    let folded = fold_unsettled(&store, "main", Unsettled::User, None)
        .await
        .unwrap();
    assert!(folded);
    let main = texts(&store, "main").await;
    assert_eq!(main.len(), 6, "{main:?}");
    assert!(
        main[0].contains("earlier") && main[2].contains("go"),
        "{main:?}"
    );
    assert!(main[3].contains("calling") && main[4].contains("tool result"));
    assert!(
        main[5].contains("[Request interrupted by user]"),
        "{main:?}"
    );
    assert!(texts(&store, "main.inflight").await.is_empty());
}

#[tokio::test]
async fn an_empty_journal_folds_the_fallback_prompt_and_the_marker() {
    let store = MemoryStore::default();
    let folded = fold_unsettled(&store, "main", Unsettled::User, fallback("go", 0))
        .await
        .unwrap();
    assert!(folded);
    let main = texts(&store, "main").await;
    assert_eq!(main.len(), 2, "{main:?}");
    assert!(main[0].contains("go") && main[1].contains("interrupted"));
}

#[tokio::test]
async fn an_empty_journal_without_a_fallback_folds_nothing() {
    let store = MemoryStore::default();
    let folded = fold_unsettled(&store, "main", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    assert!(!folded);
    assert!(texts(&store, "main").await.is_empty());
}

#[tokio::test]
async fn a_journal_wins_over_the_fallback_so_the_prompt_is_not_doubled() {
    let store = MemoryStore::default();
    interrupted(&store).await;
    fold_unsettled(&store, "main", Unsettled::User, fallback("go", 2))
        .await
        .unwrap();
    let main = texts(&store, "main").await;
    assert_eq!(main.len(), 6, "{main:?}");
    assert_eq!(main.iter().filter(|m| m.contains("\"go\"")).count(), 1);
}

#[tokio::test]
async fn after_a_saved_failed_attempt_only_the_marker_is_appended() {
    let store = MemoryStore::default();
    // The recovery hook saved the failed attempt's prompt and cut the journal back.
    append_messages(&store, "main", &[user("go")])
        .await
        .unwrap();
    fold_unsettled(&store, "main", Unsettled::User, fallback("go", 0))
        .await
        .unwrap();
    let main = texts(&store, "main").await;
    assert_eq!(main.len(), 2, "{main:?}");
    assert!(main[0].contains("go") && main[1].contains("interrupted"));
}

#[tokio::test]
async fn each_cause_has_its_marker() {
    for (cause, words) in [
        (Unsettled::User, "[Request interrupted by user]"),
        (Unsettled::AfkStop, "AFK temperature ceiling was reached"),
        (
            Unsettled::SessionEnded,
            "the session ended before this turn",
        ),
    ] {
        let store = MemoryStore::default();
        fold_unsettled(&store, "main", cause, fallback("go", 0))
            .await
            .unwrap();
        let main = texts(&store, "main").await;
        assert!(main[1].contains(words), "{cause:?}: {main:?}");
    }
    assert!(Unsettled::AfkStop.marker().starts_with("[Harness note"));
    assert!(
        Unsettled::SessionEnded
            .marker()
            .starts_with("[Harness note")
    );
}

/// A memory store whose log writes to the logs named in `appends` and `replaces` fail.
struct Failing {
    inner: MemoryStore,
    appends: Vec<&'static str>,
    replaces: Vec<&'static str>,
}

impl AsyncStore for Failing {
    async fn read_log_async(&self, name: &str) -> std::io::Result<Vec<u8>> {
        self.inner.read_log_async(name).await
    }
    async fn append_log_async(
        &self,
        name: &str,
        len: u64,
        bytes: &[u8],
    ) -> Result<(), rig_memory::LogWriteError> {
        if self.appends.contains(&name) {
            return Err(std::io::Error::other("disk full").into());
        }
        self.inner.append_log_async(name, len, bytes).await
    }
    async fn replace_log_async(
        &self,
        name: &str,
        len: u64,
        bytes: &[u8],
    ) -> Result<(), rig_memory::LogWriteError> {
        if self.replaces.contains(&name) {
            return Err(std::io::Error::other("disk full").into());
        }
        self.inner.replace_log_async(name, len, bytes).await
    }
    async fn read_file_async(&self, name: &str) -> std::io::Result<Vec<u8>> {
        self.inner.read_file_async(name).await
    }
    async fn write_file_async(&self, name: &str, bytes: &[u8]) -> std::io::Result<()> {
        self.inner.write_file_async(name, bytes).await
    }
}

#[tokio::test]
async fn a_failed_append_leaves_the_journal_for_the_next_fold() {
    let inner = MemoryStore::default();
    interrupted(&inner).await;
    let store = Failing {
        inner: inner.clone(),
        appends: vec!["main"],
        replaces: vec!["main"],
    };
    let result = fold_unsettled(&store, "main", Unsettled::User, None).await;
    assert!(result.is_err());
    assert_eq!(texts(&inner, "main").await.len(), 2);
    assert_eq!(texts(&inner, "main.inflight").await.len(), 3);
    // The next fold, on a healthy store, keeps the turn once.
    fold_unsettled(&inner, "main", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    assert_eq!(texts(&inner, "main").await.len(), 6);
    assert!(texts(&inner, "main.inflight").await.is_empty());
}

/// A store whose empty file writes fail: sidecar clears die, content writes land.
struct ClearFailing {
    inner: MemoryStore,
}

impl AsyncStore for ClearFailing {
    async fn read_log_async(&self, name: &str) -> std::io::Result<Vec<u8>> {
        self.inner.read_log_async(name).await
    }
    async fn append_log_async(
        &self,
        name: &str,
        len: u64,
        bytes: &[u8],
    ) -> Result<(), rig_memory::LogWriteError> {
        self.inner.append_log_async(name, len, bytes).await
    }
    async fn replace_log_async(
        &self,
        name: &str,
        len: u64,
        bytes: &[u8],
    ) -> Result<(), rig_memory::LogWriteError> {
        self.inner.replace_log_async(name, len, bytes).await
    }
    async fn read_file_async(&self, name: &str) -> std::io::Result<Vec<u8>> {
        self.inner.read_file_async(name).await
    }
    async fn write_file_async(&self, name: &str, bytes: &[u8]) -> std::io::Result<()> {
        if bytes.is_empty() {
            return Err(std::io::Error::other("disk full"));
        }
        self.inner.write_file_async(name, bytes).await
    }
}

#[tokio::test]
async fn a_cleanup_failure_does_not_strand_the_fallback_prompt() {
    let inner = MemoryStore::default();
    let store = ClearFailing {
        inner: inner.clone(),
    };
    // The fold's append lands; its sidecar cleanup fails. The error is reported, but
    // the only copy of the prompt is not stranded.
    let result = fold_unsettled(&store, "main", Unsettled::SessionEnded, fallback("go", 0)).await;
    assert!(result.is_err());
    let main = texts(&inner, "main").await;
    assert_eq!(
        main.len(),
        2,
        "the prompt survives the failed cleanup: {main:?}"
    );
    assert!(
        main[0].contains("go") && main[1].contains("session ended"),
        "{main:?}"
    );
    // The fold mark the fold wrote ahead of its append proves it landed: a retry on a
    // healthy store cuts and clears without a second append.
    let folded = fold_unsettled(&inner, "main", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    assert!(folded);
    let main = texts(&inner, "main").await;
    assert_eq!(main.len(), 2, "no second append: {main:?}");
    assert!(RUN_RECORD.read(&inner, "main").await.unwrap().is_none());
}

#[tokio::test]
async fn a_fold_whose_cut_failed_is_only_cut_the_next_time() {
    let inner = MemoryStore::default();
    interrupted(&inner).await;
    let store = Failing {
        inner: inner.clone(),
        appends: Vec::new(),
        replaces: vec!["main.inflight"],
    };
    assert!(
        fold_unsettled(&store, "main", Unsettled::User, None)
            .await
            .is_err()
    );
    assert_eq!(texts(&inner, "main").await.len(), 6);
    assert_eq!(texts(&inner, "main.inflight").await.len(), 3);
    fold_unsettled(&inner, "main", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    let main = texts(&inner, "main").await;
    assert_eq!(main.len(), 6, "no second append: {main:?}");
    assert!(main[5].contains("interrupted by user"), "{main:?}");
    assert!(texts(&inner, "main.inflight").await.is_empty());
    // The mark is cleared, so a later journal folds as usual.
    append_messages(&inner, "main.inflight", &[user("next")])
        .await
        .unwrap();
    fold_unsettled(&inner, "main", Unsettled::User, None)
        .await
        .unwrap();
    assert_eq!(texts(&inner, "main").await.len(), 8);
}

#[tokio::test]
async fn a_mark_whose_count_does_not_fit_folds_as_usual() {
    let store = MemoryStore::default();
    interrupted(&store).await;
    let journal_bytes = store.read_log_async("main.inflight").await.unwrap().len() as u64;
    // The mark says the log held what it holds now: the append did not land.
    FOLD_MARK
        .write(
            &store,
            "main",
            &FoldMark {
                log_len: 2,
                journal_bytes,
                appended: 4,
            },
        )
        .await
        .unwrap();
    fold_unsettled(&store, "main", Unsettled::User, None)
        .await
        .unwrap();
    assert_eq!(texts(&store, "main").await.len(), 6);
}

#[tokio::test]
async fn a_mark_for_another_journal_folds_as_usual() {
    let store = MemoryStore::default();
    interrupted(&store).await;
    // A count that would fit, but the journal is not the one the mark was made for.
    append_messages(
        &store,
        "main",
        &[user("a"), user("b"), user("c"), user("d")],
    )
    .await
    .unwrap();
    FOLD_MARK
        .write(
            &store,
            "main",
            &FoldMark {
                log_len: 2,
                journal_bytes: 1,
                appended: 4,
            },
        )
        .await
        .unwrap();
    fold_unsettled(&store, "main", Unsettled::User, None)
        .await
        .unwrap();
    assert_eq!(texts(&store, "main").await.len(), 10);
    assert!(texts(&store, "main.inflight").await.is_empty());
}

#[tokio::test]
async fn a_settled_turn_is_not_folded_again_after_a_lost_cut() {
    let inner = MemoryStore::default();
    let warnings = Arc::new(Warnings::default());
    let store = Failing {
        inner: inner.clone(),
        appends: Vec::new(),
        replaces: vec!["agent-1.inflight"],
    };
    let hook = InflightHook::new(store, "agent-1".into(), warnings);
    let pad = Scratchpad::default();
    hook.start(&pad, 0).await;
    two_calls(&hook, &pad, "go").await;
    // rig saved the run's messages before the settle hook ran: the journal, plus the
    // final answer a completion call never journals.
    save_main(
        &inner,
        &[
            user("go"),
            Arc::new(Message::assistant("calling")),
            user("tool result"),
            user("done"),
        ],
    )
    .await;
    hook.settle(&pad, None).await;
    assert_eq!(
        journal(&inner).await.len(),
        3,
        "the lost cut keeps the journal"
    );
    // The fold finds the settled mark, so the journal is only cut: no second append of
    // messages the log already holds.
    fold_unsettled(&inner, "agent-1", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    let main = texts(&inner, "agent-1").await;
    assert_eq!(main.len(), 4, "no second append: {main:?}");
    assert!(journal(&inner).await.is_empty());
}

#[tokio::test]
async fn a_stale_mark_does_not_discard_a_same_sized_later_journal() {
    let store = MemoryStore::default();
    append_messages(
        &store,
        "main",
        &[user("one"), user("two"), user("three"), user("four")],
    )
    .await
    .unwrap();
    append_messages(&store, "main.inflight", &[user("later turn")])
        .await
        .unwrap();
    let journal_bytes = store.read_log_async("main.inflight").await.unwrap().len() as u64;
    // The journal is cut but its mark's clear is lost. The stale count would fit a
    // same-sized later journal: log_len 2 + 2 appended (the turn and its marker) == 4
    // held.
    cut_journal(&store, "main", 0).await.unwrap();
    FOLD_MARK
        .write(
            &store,
            "main",
            &FoldMark {
                log_len: 2,
                journal_bytes,
                appended: 2,
            },
        )
        .await
        .unwrap();
    // The empty journal's fold clears the stale mark.
    let folded = fold_unsettled(&store, "main", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    assert!(!folded);
    // The later interrupted turn folds; the stale mark does not cut it as landed.
    append_messages(&store, "main.inflight", &[user("later turn")])
        .await
        .unwrap();
    let folded = fold_unsettled(&store, "main", Unsettled::User, None)
        .await
        .unwrap();
    assert!(folded);
    let main = texts(&store, "main").await;
    assert_eq!(main.len(), 6, "{main:?}");
    assert!(
        main[4].contains("later turn") && main[5].contains("interrupted"),
        "{main:?}"
    );
    assert!(texts(&store, "main.inflight").await.is_empty());
}

/// The state a failed attempt's recovery save and a lost settle leaves: the log holds
/// the attempt's messages — exactly the journal's — and no mark was written.
async fn saved_but_unmarked(store: &MemoryStore, log: &str) {
    let messages = [user("go"), user("a"), user("b")];
    append_messages(store, log, &messages).await.unwrap();
    append_messages(store, &journal_log(log), &messages)
        .await
        .unwrap();
}

/// The state a kill between a successful run's save and its settled mark leaves: the
/// log holds the run's messages — the journal's, plus the final response a completion
/// call never journals — the journal still holds the journal's messages, and the run
/// record ties them to their positions.
async fn saved_run_unmarked(store: &MemoryStore, log: &str) {
    let messages = [user("go"), user("a"), user("b")];
    append_messages(
        store,
        log,
        &[
            messages[0].clone(),
            messages[1].clone(),
            messages[2].clone(),
            user("done"),
        ],
    )
    .await
    .unwrap();
    append_messages(store, &journal_log(log), &messages)
        .await
        .unwrap();
    RUN_RECORD
        .write(
            store,
            log,
            &RunRecord {
                prompt: Message::user("go"),
                log_len_before: 0,
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_saved_run_is_cut_without_a_second_append() {
    let store = MemoryStore::default();
    // rig saved the run — the journal's messages plus the final response — and the
    // process died before the settle hook could record it.
    saved_run_unmarked(&store, "agent-1").await;
    let folded = fold_unsettled(&store, "agent-1", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    assert!(folded);
    let main = texts(&store, "agent-1").await;
    assert_eq!(main.len(), 4, "no second append: {main:?}");
    assert!(
        main[3].contains("done") && main.iter().all(|m| !m.contains("Harness note")),
        "a run that saved its whole turn owes no marker: {main:?}"
    );
    assert!(journal(&store).await.is_empty());
    assert!(RUN_RECORD.read(&store, "agent-1").await.unwrap().is_none());
}

#[tokio::test]
async fn a_landed_journal_still_owes_an_interrupted_run_its_marker() {
    let store = MemoryStore::default();
    saved_run_unmarked(&store, "agent-1").await;
    fold_unsettled(&store, "agent-1", Unsettled::User, fallback("go", 0))
        .await
        .unwrap();
    let main = texts(&store, "agent-1").await;
    assert_eq!(main.len(), 5, "the marker follows the saved turn: {main:?}");
    assert!(
        main[3].contains("done") && main[4].contains("interrupted by user"),
        "{main:?}"
    );
    assert_eq!(
        main.iter().filter(|m| m.contains("\"go\"")).count(),
        1,
        "{main:?}"
    );
    assert!(journal(&store).await.is_empty());
}

/// A repeated prompt can produce a journal identical to messages already ending `log`,
/// from an earlier attempt of the same task. Without run-tied evidence — a run record
/// or a valid mark — that content match proves nothing: the fold must keep the new
/// turn, never cut it as already landed.
#[tokio::test]
async fn a_content_only_tail_match_without_run_evidence_folds_normally() {
    let store = MemoryStore::default();
    let identical = [
        user("go"),
        Arc::new(Message::assistant("calling")),
        user("tool result"),
    ];
    append_messages(&store, "main", &identical).await.unwrap();
    append_messages(&store, "main.inflight", &identical)
        .await
        .unwrap();
    let folded = fold_unsettled(&store, "main", Unsettled::User, None)
        .await
        .unwrap();
    assert!(folded);
    let main = texts(&store, "main").await;
    assert_eq!(
        main.len(),
        7,
        "the new turn is kept, not discarded: {main:?}"
    );
    assert!(main[6].contains("interrupted by user"), "{main:?}");
    assert!(texts(&store, "main.inflight").await.is_empty());
}

#[tokio::test]
async fn a_run_record_positions_the_journal_inside_the_saved_run() {
    let store = MemoryStore::default();
    // An earlier turn, then a run that saved its journal plus the final response. The
    // run record says the run began after the earlier turn.
    append_messages(&store, "main", &[user("earlier")])
        .await
        .unwrap();
    let messages = [user("go"), user("a"), user("b")];
    append_messages(
        &store,
        "main",
        &[
            messages[0].clone(),
            messages[1].clone(),
            messages[2].clone(),
            user("done"),
        ],
    )
    .await
    .unwrap();
    append_messages(&store, "main.inflight", &messages)
        .await
        .unwrap();
    RUN_RECORD
        .write(
            &store,
            "main",
            &RunRecord {
                prompt: Message::user("go"),
                log_len_before: 1,
            },
        )
        .await
        .unwrap();
    fold_unsettled(&store, "main", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    let main = texts(&store, "main").await;
    assert_eq!(main.len(), 5, "no second append: {main:?}");
    assert!(main[0].contains("earlier"), "{main:?}");
    assert!(journal(&store).await.is_empty());
}

#[tokio::test]
async fn a_run_record_with_a_mismatched_count_folds_as_usual() {
    let store = MemoryStore::default();
    saved_run_unmarked(&store, "agent-1").await;
    // The journal moved: what the record places at its positions is not the journal.
    RUN_RECORD
        .write(
            &store,
            "agent-1",
            &RunRecord {
                prompt: Message::user("go"),
                log_len_before: 1,
            },
        )
        .await
        .unwrap();
    fold_unsettled(&store, "agent-1", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    let main = texts(&store, "agent-1").await;
    assert_eq!(
        main.len(),
        8,
        "a doubled rare-crash turn beats a lost one: {main:?}"
    );
    assert!(main[7].contains("session ended"), "{main:?}");
    assert!(journal(&store).await.is_empty());
}

/// What a kill before the run's first model call leaves: an empty journal, and the run
/// record the surface wrote at run start. The fold reads the record as its fallback.
#[tokio::test]
async fn a_run_record_is_the_fallback_of_a_fold_after_a_kill() {
    let store = MemoryStore::default();
    append_messages(&store, "main", &[user("earlier")])
        .await
        .unwrap();
    RUN_RECORD
        .write(
            &store,
            "main",
            &RunRecord {
                prompt: Message::user("go"),
                // The count predates a compaction that shrank the log: it is evidence of
                // the run, not of the log's length now.
                log_len_before: 2,
            },
        )
        .await
        .unwrap();
    let folded = fold_unsettled(&store, "main", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    assert!(folded);
    let main = texts(&store, "main").await;
    assert_eq!(main.len(), 3, "{main:?}");
    assert!(
        main[1].contains("go") && main[2].contains("session ended"),
        "{main:?}"
    );
    assert!(RUN_RECORD.read(&store, "main").await.unwrap().is_none());
    // The record went with its fold: a later fold has nothing to repeat.
    let folded = fold_unsettled(&store, "main", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    assert!(!folded);
    assert_eq!(texts(&store, "main").await.len(), 3);
}

#[tokio::test]
async fn a_settled_failed_attempt_still_gets_its_marker_when_the_cut_failed() {
    let store = MemoryStore::default();
    saved_but_unmarked(&store, "agent-1").await;
    // The settle wrote its mark, then the cut failed: journal and settled mark both stay.
    let journal_bytes = store
        .read_log_async("agent-1.inflight")
        .await
        .unwrap()
        .len() as u64;
    SETTLED_MARK
        .write(
            &store,
            "agent-1",
            &FoldMark {
                log_len: 0,
                journal_bytes,
                appended: 0,
            },
        )
        .await
        .unwrap();
    RUN_RECORD
        .write(
            &store,
            "agent-1",
            &RunRecord {
                prompt: Message::user("go"),
                log_len_before: 0,
            },
        )
        .await
        .unwrap();
    fold_unsettled(&store, "agent-1", Unsettled::User, fallback("go", 0))
        .await
        .unwrap();
    let main = texts(&store, "agent-1").await;
    assert_eq!(main.len(), 4, "{main:?}");
    assert_eq!(
        main.iter()
            .filter(|m| m.contains("interrupted by user"))
            .count(),
        1,
        "{main:?}"
    );
    assert_eq!(
        main.iter().filter(|m| m.contains("\"go\"")).count(),
        1,
        "{main:?}"
    );
    assert!(journal(&store).await.is_empty());
    assert!(FOLD_MARK.read(&store, "agent-1").await.unwrap().is_none());
    assert!(
        SETTLED_MARK
            .read(&store, "agent-1")
            .await
            .unwrap()
            .is_none()
    );
    assert!(RUN_RECORD.read(&store, "agent-1").await.unwrap().is_none());
}

#[tokio::test]
async fn a_marker_that_lost_its_cut_is_not_appended_again() {
    let inner = MemoryStore::default();
    saved_but_unmarked(&inner, "agent-1").await;
    let journal_bytes = inner
        .read_log_async("agent-1.inflight")
        .await
        .unwrap()
        .len() as u64;
    SETTLED_MARK
        .write(
            &inner,
            "agent-1",
            &FoldMark {
                log_len: 0,
                journal_bytes,
                appended: 0,
            },
        )
        .await
        .unwrap();
    // The fold appends the marker, then the cut fails.
    let store = Failing {
        inner: inner.clone(),
        appends: Vec::new(),
        replaces: vec!["agent-1.inflight"],
    };
    assert!(
        fold_unsettled(&store, "agent-1", Unsettled::User, fallback("go", 0))
            .await
            .is_err()
    );
    // The fold's retry finds the fold mark and only cuts: one marker, no second append.
    fold_unsettled(&inner, "agent-1", Unsettled::User, fallback("go", 0))
        .await
        .unwrap();
    let main = texts(&inner, "agent-1").await;
    assert_eq!(main.len(), 4, "{main:?}");
    assert_eq!(
        main.iter()
            .filter(|m| m.contains("interrupted by user"))
            .count(),
        1,
        "{main:?}"
    );
    assert!(journal(&inner).await.is_empty());
}

#[tokio::test]
async fn a_root_hook_writes_a_run_record_and_its_settle_clears_it() {
    let store = Arc::new(MemoryStore::default());
    let warnings = Arc::new(Warnings::default());
    let hook = InflightHook::root(store.clone(), "main".into(), warnings);
    let pad = Scratchpad::default();
    hook.start(&pad, 1).await;
    // What on_run_start does for every attempt, the retry's prompt included.
    hook.record_run(&Message::user("go on"), 1).await;
    let record = RUN_RECORD
        .read(&store, "main")
        .await
        .unwrap()
        .expect("the attempt's record");
    assert_eq!(record.log_len_before, 1);
    assert!(format!("{:?}", record.prompt).contains("go on"));
    two_calls(&hook, &pad, "go").await;
    hook.settle(&pad, None).await;
    assert!(journal(&store).await.is_empty());
    assert!(
        RUN_RECORD.read(&store, "main").await.unwrap().is_none(),
        "the settled mark replaced the record, so it is cleared"
    );
}

#[tokio::test]
async fn an_error_settle_whose_recovery_append_is_unconfirmed_keeps_the_run_record() {
    let store = Arc::new(MemoryStore::default());
    let (hook, warnings) = hook(store.clone());
    let pad = Scratchpad::default();
    hook.start(&pad, 0).await;
    // The record a root hook wrote at the attempt's start.
    hook.record_run(&Message::user("go"), 0).await;
    two_calls(&hook, &pad, "go").await;
    // The log never gained the failed attempt's messages: no settled mark may claim
    // the journal landed, and the record stays the run-tied evidence a later fold needs.
    hook.settle(&pad, Some(3)).await;
    assert!(
        RUN_RECORD.read(&store, "agent-1").await.unwrap().is_some(),
        "without a settled mark the record must survive the settle"
    );
    assert_eq!(journal(&store).await.len(), 3);
    assert_eq!(warnings.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_retry_empties_a_kept_failed_attempt_already_in_the_log() {
    let inner = MemoryStore::default();
    let warnings = Arc::new(Warnings::default());
    let store = Failing {
        inner: inner.clone(),
        appends: Vec::new(),
        replaces: vec!["agent-1.inflight"],
    };
    let hook = InflightHook::new(store, "agent-1".into(), warnings.clone());
    let first = Scratchpad::default();
    hook.start(&first, 0).await;
    two_calls(&hook, &first, "go").await;
    // The recovery hook saved the failed attempt; the settle's cut failed, so the
    // journal and the settled mark both survive.
    save_main(
        &inner,
        &[
            user("go"),
            Arc::new(Message::assistant("calling")),
            user("tool result"),
        ],
    )
    .await;
    hook.settle(&first, Some(3)).await;
    assert_eq!(journal(&inner).await.len(), 3);

    // The retry starts against the same journal on disk and resolves the kept prefix.
    let retry = InflightHook::new(inner.clone(), "agent-1".into(), warnings);
    let second = Scratchpad::default();
    retry.start(&second, 0).await;
    assert!(
        journal(&inner).await.is_empty(),
        "the kept prefix is cut at run start"
    );
    match inner.read_file_async("agent-1.inflight.settled").await {
        Ok(bytes) => assert!(bytes.is_empty(), "{bytes:?}"),
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "{e}"),
    }
    // The fold before the next turn appends nothing: the failed attempt is already in
    // the log, once.
    let folded = fold_unsettled(&inner, "agent-1", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    assert!(!folded);
    let main = texts(&inner, "agent-1").await;
    assert_eq!(main.len(), 3, "{main:?}");
    assert_eq!(
        main.iter().filter(|m| m.contains("\"go\"")).count(),
        1,
        "{main:?}"
    );
}

/// The state a failed run's save leaves when the process dies before the settled
/// mark: `log` holds exactly the journal — the failed-run save writes no final
/// response — and the run record ties the journal to its positions.
#[tokio::test]
async fn a_failed_run_saved_whole_is_cut_without_a_second_append() {
    let store = MemoryStore::default();
    let messages = [user("go"), user("a"), user("b")];
    append_messages(&store, "agent-1", &messages).await.unwrap();
    append_messages(&store, "agent-1.inflight", &messages)
        .await
        .unwrap();
    RUN_RECORD
        .write(
            &store,
            "agent-1",
            &RunRecord {
                prompt: Message::user("go"),
                log_len_before: 0,
            },
        )
        .await
        .unwrap();
    let folded = fold_unsettled(&store, "agent-1", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    assert!(folded);
    let main = texts(&store, "agent-1").await;
    assert_eq!(main.len(), 3, "no second append: {main:?}");
    assert!(
        main.iter().all(|m| !m.contains("Harness note")),
        "a failed run that saved its whole turn owes no marker: {main:?}"
    );
    assert!(journal(&store).await.is_empty());
    assert!(RUN_RECORD.read(&store, "agent-1").await.unwrap().is_none());
}

/// A stale settled mark must not cut a retry's journal merely because its message
/// count and byte length match: only the fingerprint at the mark's positions proves
/// the landed journal is the one the mark guarded.
#[tokio::test]
async fn a_stale_settled_mark_does_not_cut_a_same_sized_retry_journal() {
    let store = MemoryStore::default();
    // The first attempt failed; its save landed and its journal was cut, but the
    // settled mark's clear was lost.
    let first = [user("go"), user("a"), user("b")];
    append_messages(&store, "agent-1", &first).await.unwrap();
    append_messages(&store, "agent-1.inflight", &first)
        .await
        .unwrap();
    cut_journal(&store, "agent-1", 0).await.unwrap();
    // The retry is interrupted with a same-sized journal; its message count fits the
    // stale mark's count check, so the mark is written with the retry journal's own
    // byte length, as a same-sized attempt's would be.
    let retry = [user("xy"), user("c"), user("d")];
    append_messages(&store, "agent-1.inflight", &retry)
        .await
        .unwrap();
    let journal_bytes = store
        .read_log_async("agent-1.inflight")
        .await
        .unwrap()
        .len() as u64;
    SETTLED_MARK
        .write(
            &store,
            "agent-1",
            &FoldMark {
                log_len: 0,
                journal_bytes,
                appended: 0,
            },
        )
        .await
        .unwrap();
    let folded = fold_unsettled(&store, "agent-1", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    assert!(folded);
    let main = texts(&store, "agent-1").await;
    assert_eq!(
        main.len(),
        7,
        "the retry's turn is folded, not cut: {main:?}"
    );
    assert!(
        main[3].contains("xy") && main[6].contains("session ended"),
        "{main:?}"
    );
    assert!(journal(&store).await.is_empty());
}

#[tokio::test]
async fn run_start_clears_a_stale_settled_mark_on_an_empty_journal() {
    let store = Arc::new(MemoryStore::default());
    let (hook, warnings) = hook(store.clone());
    let pad = Scratchpad::default();
    SETTLED_MARK
        .write(
            &store,
            "agent-1",
            &FoldMark {
                log_len: 0,
                journal_bytes: 10,
                appended: 0,
            },
        )
        .await
        .unwrap();
    // The previous attempt's journal was cut; only its settled mark is left.
    hook.start(&pad, 0).await;
    match store.read_file_async("agent-1.inflight.settled").await {
        Ok(bytes) => assert!(bytes.is_empty(), "{bytes:?}"),
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "{e}"),
    }
    assert!(warnings.0.lock().unwrap().is_empty());
}

/// A store whose empty writes to the run record alone fail: a settle's record clear
/// dies while its mark write, cut, and mark clear land.
struct RecordClearFailing {
    inner: MemoryStore,
}

impl AsyncStore for RecordClearFailing {
    async fn read_log_async(&self, name: &str) -> std::io::Result<Vec<u8>> {
        self.inner.read_log_async(name).await
    }
    async fn append_log_async(
        &self,
        name: &str,
        len: u64,
        bytes: &[u8],
    ) -> Result<(), rig_memory::LogWriteError> {
        self.inner.append_log_async(name, len, bytes).await
    }
    async fn replace_log_async(
        &self,
        name: &str,
        len: u64,
        bytes: &[u8],
    ) -> Result<(), rig_memory::LogWriteError> {
        self.inner.replace_log_async(name, len, bytes).await
    }
    async fn read_file_async(&self, name: &str) -> std::io::Result<Vec<u8>> {
        self.inner.read_file_async(name).await
    }
    async fn write_file_async(&self, name: &str, bytes: &[u8]) -> std::io::Result<()> {
        if bytes.is_empty() && name.ends_with(".run") {
            return Err(std::io::Error::other("disk full"));
        }
        self.inner.write_file_async(name, bytes).await
    }
}

/// A settle whose run-record clear fails leaves a stale record behind. The next fold
/// reads it with an empty journal; the saved turn it records already landed, so no
/// marker is owed and the record is cleared, not folded.
#[tokio::test]
async fn a_stale_run_record_after_a_settled_turn_owes_no_marker() {
    let inner = MemoryStore::default();
    let warnings = Arc::new(Warnings::default());
    let store = RecordClearFailing {
        inner: inner.clone(),
    };
    let hook = InflightHook::new(store, "agent-1".into(), warnings);
    let pad = Scratchpad::default();
    hook.start(&pad, 0).await;
    hook.record_run(&Message::user("go"), 0).await;
    two_calls(&hook, &pad, "go").await;
    // rig saved the run before the settle hook ran.
    save_main(
        &inner,
        &[
            user("go"),
            Arc::new(Message::assistant("calling")),
            user("tool result"),
            user("done"),
        ],
    )
    .await;
    hook.settle(&pad, None).await;
    assert!(journal(&inner).await.is_empty());
    assert!(
        RUN_RECORD.read(&inner, "agent-1").await.unwrap().is_some(),
        "the lost clear keeps the record"
    );
    // The fold before the next run appends nothing and clears the record.
    let folded = fold_unsettled(&inner, "agent-1", Unsettled::SessionEnded, None)
        .await
        .unwrap();
    assert!(!folded);
    let main = texts(&inner, "agent-1").await;
    assert_eq!(main.len(), 4, "no marker after a settled turn: {main:?}");
    assert!(
        main.iter().all(|m| !m.contains("session ended")),
        "{main:?}"
    );
    assert!(RUN_RECORD.read(&inner, "agent-1").await.unwrap().is_none());
}

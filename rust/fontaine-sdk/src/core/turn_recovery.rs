//! Saves a failed or abandoned run's committed messages into its conversation store. rig-agent
//! writes the conversation only when a run finishes, so without this the next run starts
//! without the interrupted turn: a `retry` would read as a new task, an auto-retry would start
//! over instead of continuing, and a prompt after Esc would find the task gone.

use std::marker::PhantomData;
use std::sync::Arc;

use crate::tools::error_chain::chain;
use rig_agent::agent::{
    AgentHook, CompletionCallAction, CompletionCallEvent, HookContext, RunSettled, RunStart,
    RunStartAction, Scratchpad, SettledOutcome,
};
use rig_core::message::Message;
use rig_memory::{AsyncStore, SessionError, load_async, save_async};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::core::permissions::Approver;

/// Appends a failed run's committed messages to `log` in `store`, the same save the engine
/// makes when a run finishes.
pub(crate) async fn append_messages<S: AsyncStore + ?Sized>(
    store: &S,
    log: &str,
    messages: &[Arc<Message>],
) -> Result<(), SessionError> {
    let mut conversation = load_async(store, log).await?;
    conversation.extend(messages.iter().cloned());
    save_async(store, log, &mut conversation).await
}

/// Persists what a failed run committed, so a retried or next run continues the same task.
/// Registered on the root agent and on subagents: every agent's own store holds its
/// conversation, and the retry primitive relies on the failed attempt being there.
pub struct RecoveryHook<S> {
    store: S,
    log: String,
    approver: Arc<dyn Approver>,
}

impl<S> RecoveryHook<S> {
    pub fn new(store: S, log: String, approver: Arc<dyn Approver>) -> RecoveryHook<S> {
        RecoveryHook {
            store,
            log,
            approver,
        }
    }
}

impl<S: AsyncStore + Send + Sync> AgentHook for RecoveryHook<S> {
    async fn on_run_settled(&self, _ctx: &HookContext, event: RunSettled<'_>) {
        let (SettledOutcome::Error(_), Some(messages)) = (event.outcome, event.messages) else {
            return;
        };
        if let Err(e) = append_messages(&self.store, &self.log, messages).await {
            let message = format!(
                "the interrupted turn could not be saved to the conversation: {}",
                chain(&e)
            );
            tracing::warn!("{message}");
            self.approver.warn(&message);
        }
    }
}

/// The log holding the messages an agent's run in progress has committed, beside the agent's
/// own log `id`.
pub(crate) fn journal_log(id: &str) -> String {
    format!("{id}.inflight")
}

/// Cuts the journal of the log `log` back to its first `keep` bytes, which end on a line
/// boundary. A missing journal is already cut.
async fn cut_journal<S: AsyncStore + ?Sized>(
    store: &S,
    log: &str,
    keep: u64,
) -> std::io::Result<()> {
    let journal = journal_log(log);
    let bytes = match store.read_log_async(&journal).await {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let keep_len = usize::try_from(keep).expect("a journal prefix fits in memory");
    if bytes.len() <= keep_len {
        return Ok(());
    }
    store
        .replace_log_async(&journal, bytes.len() as u64, &bytes[..keep_len])
        .await
        .map_err(std::io::Error::from)
}

/// Why a run ended without settling; picks the marker the model reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsettled {
    /// Esc or Ctrl-C.
    User,
    /// The AFK temperature ceiling stopped the session.
    AfkStop,
    /// The process ended, or an earlier fold failed, before the turn finished.
    SessionEnded,
}

impl Unsettled {
    /// Every cause, for matching a marker back to its cause.
    pub const ALL: [Unsettled; 3] = [Unsettled::User, Unsettled::AfkStop, Unsettled::SessionEnded];

    /// The cause whose marker is exactly `text`.
    pub fn from_marker(text: &str) -> Option<Unsettled> {
        Self::ALL.into_iter().find(|cause| cause.marker() == text)
    }

    /// What follows the kept turn in the conversation. The user's interrupt reads as Claude
    /// Code's; the other causes are not the user's doing, so they are harness notes.
    pub fn marker(self) -> &'static str {
        match self {
            Unsettled::User => "[Request interrupted by user]",
            Unsettled::AfkStop => {
                "[Harness note, not the user's words: the turn was stopped because the AFK \
                 temperature ceiling was reached.]"
            }
            Unsettled::SessionEnded => {
                "[Harness note, not the user's words: the session ended before this turn \
                 finished.]"
            }
        }
    }
}

/// The prompt an unsettled run sent, and how many messages its log held when the run started
/// (after any compaction).
pub struct Fallback {
    pub prompt: Message,
    pub log_len_before: usize,
}

/// What a fold or a settle records beside the journal: with it, a journal whose messages
/// already landed in `log` but whose cut failed is recognised and not appended twice.
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq, Debug)]
struct FoldMark {
    /// For a fold mark, the messages `log` held before the append. For a settled mark, the
    /// position in `log` where the saved journal begins: the messages `log` held when the
    /// run started.
    log_len: usize,
    /// The journal's length in bytes when the mark was made.
    journal_bytes: u64,
    /// How many messages the guarded append wrote, marker included: a retry whose log holds
    /// exactly `log_len + appended` knows the append landed and only cuts.
    #[serde(default)]
    appended: usize,
}

/// What a run's start records beside the journal: the prompt it sent and how many messages
/// `log` held when the run began. A fold after a kill before the run's first model call has
/// no fallback of its own; this is the fallback then, and the run-tied evidence that
/// positions the journal inside a run rig saved before the process died. Cleared when the
/// run settles.
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct RunRecord {
    pub prompt: Message,
    pub log_len_before: usize,
}

/// A small JSON file beside a log's journal. The store has no removal, so a cleared file is
/// empty; an absent, empty or unparseable file reads as none, which folds as usual. The names
/// are an on-disk format a resumed session reads.
pub(crate) struct MarkFile<T> {
    suffix: &'static str,
    kind: PhantomData<fn() -> T>,
}

pub(crate) const RUN_RECORD: MarkFile<RunRecord> = MarkFile::new("run");
const FOLD_MARK: MarkFile<FoldMark> = MarkFile::new("fold");
const SETTLED_MARK: MarkFile<FoldMark> = MarkFile::new("settled");

impl<T: Serialize + DeserializeOwned> MarkFile<T> {
    const fn new(suffix: &'static str) -> Self {
        MarkFile {
            suffix,
            kind: PhantomData,
        }
    }

    fn file(&self, log: &str) -> String {
        format!("{}.{}", journal_log(log), self.suffix)
    }

    pub(crate) async fn read<S: AsyncStore + ?Sized>(
        &self,
        store: &S,
        log: &str,
    ) -> std::io::Result<Option<T>> {
        match store.read_file_async(&self.file(log)).await {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(crate) async fn write<S: AsyncStore + ?Sized>(
        &self,
        store: &S,
        log: &str,
        value: &T,
    ) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(value).expect("a mark file's value serializes");
        store.write_file_async(&self.file(log), &bytes).await
    }

    pub(crate) async fn clear<S: AsyncStore + ?Sized>(
        &self,
        store: &S,
        log: &str,
    ) -> std::io::Result<()> {
        store.write_file_async(&self.file(log), &[]).await
    }
}

/// A cheap content fingerprint of a loaded message. rig-memory normalizes some messages on
/// load, so loaded messages cannot be compared by equality; the Debug render is stable for
/// identical content.
fn fingerprint(message: &Message) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{message:?}").hash(&mut hasher);
    hasher.finish()
}

/// Whether the journal occupies `log` starting exactly where the run record says the run
/// began: rig saves [prefix][journal][final response] before the settle hook can record
/// the save, and the failed-run save is [prefix][journal] alone, the final response never
/// existing. A save ending where the journal ends is landed too; the run record's
/// positions plus the fingerprint authenticate it. Only this run-tied evidence proves a
/// save the marks cannot; a content-only tail match is inconclusive, because a repeated
/// prompt can replay an earlier attempt's journal and cutting there would discard the new
/// turn.
fn journal_is_landed_at(
    journaled: &[Arc<Message>],
    held: &[Arc<Message>],
    count_before: usize,
) -> bool {
    let Some(end) = count_before.checked_add(journaled.len()) else {
        return false;
    };
    held.len() >= end
        && held[count_before..end]
            .iter()
            .zip(journaled)
            .all(|(held, journaled)| fingerprint(held) == fingerprint(journaled))
}

/// The turn is resolved: empties the journal and forgets every piece of evidence about it.
async fn finish<S: AsyncStore + ?Sized>(store: &S, log: &str) -> std::io::Result<()> {
    cut_journal(store, log, 0).await?;
    FOLD_MARK.clear(store, log).await?;
    SETTLED_MARK.clear(store, log).await?;
    RUN_RECORD.clear(store, log).await
}

/// `finish` for a fold whose decision already cleared the settled mark or found no readable
/// one.
async fn finish_settled_cleared<S: AsyncStore + ?Sized>(
    store: &S,
    log: &str,
) -> std::io::Result<()> {
    cut_journal(store, log, 0).await?;
    FOLD_MARK.clear(store, log).await?;
    RUN_RECORD.clear(store, log).await
}

/// Writes the fold mark guarding `messages`, then appends them: a crash after the append
/// re-enters as `AlreadyFolded` and only cleans up, so the append never runs twice, and a
/// cleanup failure cannot strand the only copy of what the append wrote.
async fn guarded_append<S: AsyncStore + ?Sized>(
    store: &S,
    log: &str,
    held: usize,
    journal_bytes: u64,
    messages: &[Arc<Message>],
) -> Result<(), SessionError> {
    FOLD_MARK
        .write(
            store,
            log,
            &FoldMark {
                log_len: held,
                journal_bytes,
                appended: messages.len(),
            },
        )
        .await?;
    append_messages(store, log, messages).await
}

/// Forgets a log's pending journal, marks, and run record. `/clear` and `/rewind` reset the
/// conversation, and an unsettled turn must not be folded into the reset one.
pub(crate) async fn discard_unsettled<S: AsyncStore + ?Sized>(
    store: &S,
    log: &str,
) -> std::io::Result<()> {
    finish(store, log).await
}

/// What a fold owes an unsettled turn.
enum Recovery {
    /// An earlier fold's append landed: only its cleanup is owed.
    AlreadyFolded,
    /// Nothing is unsettled: spent evidence is forgotten. A fallback resolved from the run
    /// record belongs to a run whose save already advanced the log past `log_len_before`, so
    /// the record is spent and no marker is owed; a clear the settle lost would otherwise
    /// read as a cut-short turn and insert a false one.
    Nothing { spent_record: bool },
    /// The journal is already in `log`, proven by the settled mark or by the run record's or
    /// fallback's position: only the marker, if the run was cut short, is owed.
    Landed { owes_marker: bool },
    /// Append `messages`. An empty journal is cleaned up with every mark; a non-empty one
    /// only after `decide` cleared or found no settled mark.
    Fold {
        messages: Vec<Arc<Message>>,
        empty_journal: bool,
    },
}

struct Decision {
    recovery: Recovery,
    /// Stale marks the decision rejected; cleared before the recovery runs.
    stale_fold: bool,
    stale_settled: bool,
}

struct FoldInputs<'a> {
    journal_bytes: u64,
    journaled: &'a [Arc<Message>],
    main: &'a [Arc<Message>],
    marker: &'a Arc<Message>,
    cut_short: bool,
    fallback: Option<Fallback>,
}

/// Decides what the unsettled turn needs, reading the marks lazily and writing nothing.
async fn decide<S: AsyncStore + ?Sized>(
    store: &S,
    log: &str,
    inputs: FoldInputs<'_>,
) -> std::io::Result<Decision> {
    let FoldInputs {
        journal_bytes,
        journaled,
        main,
        marker,
        cut_short,
        fallback,
    } = inputs;
    // Counting, not comparing: rig-memory changes some messages on load.
    let held = main.len();
    let mut stale_fold = false;
    let mut stale_settled = false;
    if journaled.is_empty() {
        // A fold that crashed after its append left its mark behind, guarding this empty
        // journal; the log already holds what the append wrote. The mark is only cleared
        // where it does not fit: a later same-sized journal would satisfy a stale count and
        // be cut without folding.
        if let Some(mark) = FOLD_MARK.read(store, log).await? {
            if mark.journal_bytes == 0 && held == mark.log_len + mark.appended {
                return Ok(Decision {
                    recovery: Recovery::AlreadyFolded,
                    stale_fold: false,
                    stale_settled: false,
                });
            }
            // Stale: whatever it recorded, it does not guard this empty journal.
            stale_fold = true;
        }
        let Some(fallback) = fallback else {
            // The settled mark outlives its journal only the same way; it goes with it.
            return Ok(Decision {
                recovery: Recovery::Nothing {
                    spent_record: false,
                },
                stale_fold,
                stale_settled: false,
            });
        };
        // A log past the run's start holds a failed attempt the recovery hook saved, prompt
        // included, so only the interruption is left to mark — but only when the surface
        // passed the fallback.
        let past_start = held > fallback.log_len_before;
        if past_start && !cut_short {
            return Ok(Decision {
                recovery: Recovery::Nothing { spent_record: true },
                stale_fold,
                stale_settled: false,
            });
        }
        let messages = if past_start {
            vec![marker.clone()]
        } else {
            vec![Arc::new(fallback.prompt), marker.clone()]
        };
        return Ok(Decision {
            recovery: Recovery::Fold {
                messages,
                empty_journal: true,
            },
            stale_fold,
            stale_settled: false,
        });
    }
    // A fold that crashed after its append left its mark behind; the log already holds what
    // the append wrote. The mark fits whether the append carried the journal's messages and
    // the marker (a normal fold) or the marker alone (a settled journal owed its marker).
    if FOLD_MARK.read(store, log).await?.is_some_and(|mark| {
        mark.journal_bytes == journal_bytes && mark.log_len + mark.appended == held
    }) {
        return Ok(Decision {
            recovery: Recovery::AlreadyFolded,
            stale_fold: false,
            stale_settled: false,
        });
    }
    // A settled run's messages were saved before its journal was cut; a process that died
    // between the save and the cut, or a cut that failed, leaves both full. The settled mark
    // says the journal already landed in `log`, so only the cut is owed: appending again
    // would double the turn and repeat its tool-call ids. A run the surface cut short still
    // owes its marker, though.
    if let Some(mark) = SETTLED_MARK.read(store, log).await? {
        // A same-sized retry journal would pass a count-only check on a stale mark;
        // only the fingerprint at the mark's positions proves the journal in `log` is
        // the one the mark guarded.
        if mark.journal_bytes == journal_bytes
            && journal_is_landed_at(journaled, main, mark.log_len)
        {
            return Ok(Decision {
                recovery: Recovery::Landed {
                    owes_marker: cut_short,
                },
                stale_fold: false,
                stale_settled: false,
            });
        }
        // Stale: whatever it recorded, this journal is not the settled one it guarded.
        stale_settled = true;
    }
    // No mark proves the run settled, but the save may have landed just before the process
    // died (rig saves before the settle hook; so does the failed-run path) or every mark
    // write may have failed. Only run-tied evidence decides: the run record says the run
    // began when `log` held `count_before` messages, so a saved run holds the journal at
    // [count_before..count_before+journal_len], the final response after it or nothing —
    // the failed-run save writes no final response. Without it, a tail content match stays
    // inconclusive and the fold proceeds as usual: a doubled rare-crash turn beats a lost
    // one.
    if let Some(count_before) = fallback.as_ref().map(|fallback| fallback.log_len_before)
        && journal_is_landed_at(journaled, main, count_before)
    {
        return Ok(Decision {
            recovery: Recovery::Landed {
                owes_marker: cut_short,
            },
            stale_fold: false,
            stale_settled,
        });
    }
    let mut messages = journaled.to_vec();
    messages.push(marker.clone());
    Ok(Decision {
        recovery: Recovery::Fold {
            messages,
            empty_journal: false,
        },
        stale_fold: false,
        stale_settled,
    })
}

/// Carries out a decision; returns whether anything was folded.
async fn execute<S: AsyncStore + ?Sized>(
    store: &S,
    log: &str,
    decision: Decision,
    held: usize,
    journal_bytes: u64,
    marker: &Arc<Message>,
) -> Result<bool, SessionError> {
    if decision.stale_fold {
        FOLD_MARK.clear(store, log).await?;
    }
    if decision.stale_settled {
        SETTLED_MARK.clear(store, log).await?;
    }
    match decision.recovery {
        Recovery::AlreadyFolded => {
            finish(store, log).await?;
            Ok(true)
        }
        Recovery::Nothing { spent_record } => {
            SETTLED_MARK.clear(store, log).await?;
            if spent_record {
                RUN_RECORD.clear(store, log).await?;
            }
            Ok(false)
        }
        Recovery::Landed { owes_marker } => {
            if owes_marker {
                guarded_append(
                    store,
                    log,
                    held,
                    journal_bytes,
                    std::slice::from_ref(marker),
                )
                .await?;
            }
            finish(store, log).await?;
            Ok(true)
        }
        Recovery::Fold {
            messages,
            empty_journal: true,
        } => {
            guarded_append(store, log, held, 0, &messages).await?;
            finish(store, log).await?;
            Ok(true)
        }
        Recovery::Fold {
            messages,
            empty_journal: false,
        } => {
            guarded_append(store, log, held, journal_bytes, &messages).await?;
            finish_settled_cleared(store, log).await?;
            Ok(true)
        }
    }
}

/// Appends what an unsettled run committed to `log`, then the marker for `cause`, then empties
/// the journal. `fallback` is used when the journal holds nothing: the run was dropped before
/// its first model call, or every journal write failed. Returns whether anything was folded.
pub(crate) async fn fold_unsettled<S: AsyncStore + ?Sized>(
    store: &S,
    log: &str,
    cause: Unsettled,
    fallback: Option<Fallback>,
) -> Result<bool, SessionError> {
    let journal = journal_log(log);
    let journal_bytes = match store.read_log_async(&journal).await {
        Ok(bytes) => bytes.len() as u64,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e.into()),
    };
    let journaled = load_async(store, &journal).await?;
    let main = load_async(store, log).await?;
    let marker = Arc::new(Message::user(cause.marker()));
    // Whether the surface passed its own fallback: only that says the run was cut short. A
    // fallback resolved from the run record below may belong to a run that saved its whole
    // turn before the process died, which owes no marker.
    let cut_short = fallback.is_some();
    // A fold after a kill has no fallback of its own; the run record the surface wrote at
    // run start is the fallback then, and the evidence tying the journal to its positions.
    // The surface's fallback outranks the record: it is fresher, taken after compaction.
    let record = RUN_RECORD.read(store, log).await?;
    let fallback = fallback.or_else(|| {
        record.map(|record| Fallback {
            prompt: record.prompt,
            log_len_before: record.log_len_before,
        })
    });
    let held = main.messages().len();
    let decision = decide(
        store,
        log,
        FoldInputs {
            journal_bytes,
            journaled: journaled.messages(),
            main: main.messages(),
            marker: &marker,
            cut_short,
            fallback,
        },
    )
    .await?;
    execute(store, log, decision, held, journal_bytes, &marker).await
}

/// Per-run journal bookkeeping, kept in the run's scratchpad so a reused agent starts each
/// run clean.
#[derive(Clone)]
struct JournalRun {
    input_len: usize,
    journaled: usize,
    /// Bytes of whole lines the journal held at run start: a journal an earlier failed run
    /// kept, which this run appends after and cuts back to.
    carried_bytes: u64,
    warned: bool,
}

/// Journals an agent run's committed messages as it progresses, because rig-agent saves the
/// conversation only when the run settles, and neither a dropped run nor a killed process gets
/// there. The journal is a log of its own: appending to the agent's log would make the engine's
/// final save refuse a log that moved under it.
pub struct InflightHook<S> {
    store: S,
    id: String,
    approver: Arc<dyn Approver>,
    /// The root agent's hook alone writes the run record: a child agent's runs settle into
    /// their own store and log, which no fold reads.
    run_records: bool,
}

impl<S> InflightHook<S> {
    pub fn new(store: S, id: String, approver: Arc<dyn Approver>) -> InflightHook<S> {
        InflightHook {
            store,
            id,
            approver,
            run_records: false,
        }
    }

    /// The hook of the agent whose log the run record guards: also writes a fresh record at
    /// every run start, so each retry attempt carries one after the attempt before it
    /// settled and cleared its own.
    pub fn root(store: S, id: String, approver: Arc<dyn Approver>) -> InflightHook<S> {
        InflightHook {
            store,
            id,
            approver,
            run_records: true,
        }
    }
}

impl<S: AsyncStore> InflightHook<S> {
    fn warn(&self, pad: &Scratchpad, detail: &str, e: &(dyn std::error::Error + 'static)) {
        let first = pad.get::<JournalRun>().is_none_or(|mut run| {
            let first = !run.warned;
            run.warned = true;
            pad.insert(run);
            first
        });
        if !first {
            return;
        }
        let message = format!("{detail}: {}", chain(e));
        tracing::warn!("{message}");
        self.approver.warn(&message);
    }

    /// Cuts the journal back to its first `keep` bytes, which end on a line boundary.
    async fn cut_back(&self, keep: u64) -> std::io::Result<()> {
        cut_journal(&self.store, &self.id, keep).await
    }

    /// What `on_run_start` does after the journal's read failed. The root hook stops the
    /// run before it spends a model call it cannot journal: an interrupt of the unjournaled
    /// run would fold only the fallback prompt, losing every round the run committed. The
    /// stop settles the run through the error path, and the recovery hook saves what it
    /// committed. A child agent's own recovery append is its durable path, so it warns (in
    /// `start`) and goes on.
    fn unreadable_start(&self, e: &std::io::Error) -> RunStartAction {
        if self.run_records {
            RunStartAction::Stop(format!("the turn could not be journaled: {}", chain(e)))
        } else {
            RunStartAction::Continue
        }
    }

    /// Writes the run record a root hook keeps per attempt. A failure is warned; the attempt
    /// goes unrecorded rather than unrun.
    async fn record_run(&self, prompt: &Message, log_len_before: usize) {
        let record = RunRecord {
            prompt: prompt.clone(),
            log_len_before,
        };
        if let Err(e) = RUN_RECORD.write(&self.store, &self.id, &record).await {
            let message = format!(
                "the run's pending record could not be written: {}",
                chain(&e)
            );
            tracing::warn!("{message}");
            self.approver.warn(&message);
        }
    }

    /// Resolves a journal prefix an earlier failed run kept only because its cut failed: the
    /// recovery hook saved the attempt, the settled mark says so, and the log's tail confirms
    /// the prefix already landed. The journal is cut to empty and the mark cleared, so the
    /// new run journals only its own messages and the prefix is not folded again. Any doubt
    /// keeps the journal, which folds as it does today. Returns whether the journal was
    /// emptied.
    async fn resolve_carried(&self, pad: &Scratchpad) -> bool {
        let Ok(Some(mark)) = SETTLED_MARK.read(&self.store, &self.id).await else {
            return false;
        };
        let Ok(bytes) = self.store.read_log_async(&journal_log(&self.id)).await else {
            return false;
        };
        if bytes.is_empty() || mark.journal_bytes != bytes.len() as u64 {
            return false;
        }
        let (Ok(held), Ok(journaled)) = (
            load_async(&self.store, &self.id).await,
            load_async(&self.store, &journal_log(&self.id)).await,
        ) else {
            return false;
        };
        if mark.log_len + journaled.messages().len() != held.messages().len() {
            return false;
        }
        if !journal_is_landed_at(journaled.messages(), held.messages(), mark.log_len) {
            return false;
        }
        if let Err(e) = cut_journal(&self.store, &self.id, 0).await {
            self.warn(pad, "the kept in-flight journal could not be cleared", &e);
            return false;
        }
        if let Err(e) = SETTLED_MARK.clear(&self.store, &self.id).await {
            self.warn(pad, "the settled mark could not be cleared", &e);
        }
        true
    }
}

impl<S: AsyncStore + Send + Sync> InflightHook<S> {
    /// Returns the read failure, if any: `on_run_start` stops the root run on it, since
    /// the run would otherwise complete its tool rounds unjournaled.
    async fn start(&self, pad: &Scratchpad, input_len: usize) -> Option<std::io::Error> {
        let log = journal_log(&self.id);
        let carried_bytes = match self.store.read_log_async(&log).await {
            Ok(bytes) => bytes
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(0, |at| at as u64 + 1),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => {
                // Unreadable now means the run goes unjournaled rather than risk cutting
                // back to the wrong prefix at settle.
                pad.insert(JournalRun {
                    input_len,
                    journaled: usize::MAX,
                    carried_bytes: 0,
                    warned: false,
                });
                self.warn(pad, "the in-flight journal could not be read", &e);
                return Some(e);
            }
        };
        // An empty journal spends the previous attempt's evidence: its journal was cut
        // or never written, so a settled or fold mark left behind is stale and must not
        // cut a same-sized retry journal later.
        if carried_bytes == 0 {
            if let Err(e) = SETTLED_MARK.clear(&self.store, &self.id).await {
                self.warn(pad, "the stale settled mark could not be cleared", &e);
            }
            if let Err(e) = FOLD_MARK.clear(&self.store, &self.id).await {
                self.warn(pad, "the stale fold mark could not be cleared", &e);
            }
        }
        // A kept prefix whose failed attempt is already the log's tail (its save landed, its
        // cut failed) is resolved before this run journals, so the retry folds nothing of it.
        let carried_bytes = if self.resolve_carried(pad).await {
            0
        } else {
            carried_bytes
        };
        pad.insert(JournalRun {
            input_len,
            journaled: 0,
            carried_bytes,
            warned: false,
        });
        None
    }

    /// Journals the newly committed messages; on an append failure returns
    /// the stop reason for the root hook's caller, `None` otherwise.
    async fn call(
        &self,
        pad: &Scratchpad,
        history: &[Arc<Message>],
        prompt: &Message,
    ) -> Option<String> {
        let mut run = pad.get::<JournalRun>()?;
        if run.journaled == usize::MAX {
            return None;
        }
        let committed: Vec<Arc<Message>> = history
            .iter()
            .skip(run.input_len)
            .cloned()
            .chain(std::iter::once(Arc::new(prompt.clone())))
            .collect();
        let new = committed
            .get(run.journaled..)
            .filter(|new| !new.is_empty())?;
        match append_messages(&self.store, &journal_log(&self.id), new).await {
            Ok(()) => {
                run.journaled = committed.len();
                pad.insert(run);
                None
            }
            Err(e) => {
                self.warn(pad, "the in-flight journal could not be written", &e);
                // The root hook alone stops the run: continuing leaves a
                // non-empty but partial journal, which an interrupt would fold
                // without the round the failed append lost. Stopping settles
                // the run through the error path, and the recovery hook saves
                // the full committed history. A child agent's recovery append
                // makes its whole run retriable, so it warns and goes on.
                self.run_records
                    .then(|| format!("the turn could not be journaled: {}", chain(&e)))
            }
        }
    }

    /// Records, ahead of the cut, that the journal's messages are in the agent's log: the
    /// engine saved before `on_run_settled` ran, or the failed-run check in
    /// [`InflightHook::settle`] confirmed the recovery append landed. The mark records
    /// where the run's journal begins in a saved log, so a later fold can fingerprint the
    /// journal at those positions instead of trusting a count a same-sized retry journal
    /// would also satisfy. A fold that later finds the mark and the match cuts the journal
    /// without appending, so a settled turn is never folded twice. Nothing is recorded
    /// while the journal carries an earlier run's kept prefix: those messages are not in
    /// the log, so the mark cannot claim the whole journal landed.
    async fn mark_settled(&self, run: &JournalRun) -> std::io::Result<()> {
        if run.carried_bytes != 0 {
            return Ok(());
        }
        let bytes = self.store.read_log_async(&journal_log(&self.id)).await?;
        if bytes.is_empty() {
            return Ok(());
        }
        SETTLED_MARK
            .write(
                &self.store,
                &self.id,
                &FoldMark {
                    log_len: run.input_len,
                    journal_bytes: bytes.len() as u64,
                    appended: 0,
                },
            )
            .await
    }

    async fn clear_record(&self, pad: &Scratchpad) {
        if let Err(e) = RUN_RECORD.clear(&self.store, &self.id).await {
            self.warn(pad, "the run record could not be cleared", &e);
        }
    }

    /// `failed_with` is the number of messages the failed run committed, `None` on success.
    async fn settle(&self, pad: &Scratchpad, failed_with: Option<usize>) {
        let Some(run) = pad.get::<JournalRun>() else {
            // Nothing was journaled, so no settled mark will replace the run record; the
            // saved conversation (or the empty log) is the durable evidence now.
            self.clear_record(pad).await;
            return;
        };
        if run.journaled == usize::MAX {
            self.clear_record(pad).await;
            return;
        }
        if let Some(committed) = failed_with {
            // The engine did not save, so the messages are in the agent's log only if the
            // recovery hook's append landed. The settled mark is only valid once that is
            // confirmed; until then the run record stays, the run-tied evidence a later
            // fold needs. Counting, because rig-memory changes some messages on load and
            // equality is unreliable.
            match load_async(&self.store, &self.id).await {
                Ok(c) if c.messages().len() == run.input_len + committed => {}
                Ok(_) => {
                    let e = std::io::Error::other("the conversation lacks the run's messages");
                    self.warn(pad, "the in-flight journal is kept", &e);
                    return;
                }
                Err(e) => {
                    self.warn(
                        pad,
                        "the conversation could not be checked, so the in-flight journal is kept",
                        &e,
                    );
                    return;
                }
            }
        }
        if let Err(e) = self.mark_settled(&run).await {
            // The mark matters only when the cut below fails too, and that failure is warned.
            tracing::warn!("the settled mark could not be written: {}", chain(&e));
        }
        // The settled mark on disk now ties the journal to the saved log, so the run
        // record is done: kept, a later kill would fold the prompt again. The clear comes
        // only after the mark: a kill between rig's save and the mark must find the record
        // still there, and a kill after the mark finds the mark.
        self.clear_record(pad).await;
        if let Err(e) = self.cut_back(run.carried_bytes).await {
            self.warn(pad, "the in-flight journal could not be cleared", &e);
            return;
        }
        if let Err(e) = SETTLED_MARK.clear(&self.store, &self.id).await {
            self.warn(pad, "the settled mark could not be cleared", &e);
        }
    }
}

impl<S: AsyncStore + Send + Sync> AgentHook for InflightHook<S> {
    async fn on_run_start(&self, ctx: &HookContext, event: RunStart<'_>) -> RunStartAction {
        let action = match self.start(ctx.scratchpad(), event.history.len()).await {
            Some(e) => self.unreadable_start(&e),
            None => RunStartAction::Continue,
        };
        if self.run_records {
            // Every attempt gets its own record, the retry's prompt included: the attempt
            // before it settled and cleared its record, and a kill before this attempt's
            // settled mark must still find run-tied evidence on disk.
            self.record_run(event.prompt, event.history.len()).await;
        }
        action
    }

    async fn on_completion_call(
        &self,
        ctx: &HookContext,
        event: CompletionCallEvent<'_>,
    ) -> CompletionCallAction {
        match self
            .call(ctx.scratchpad(), event.history, event.prompt)
            .await
        {
            Some(reason) => CompletionCallAction::Stop(reason),
            None => CompletionCallAction::Continue,
        }
    }

    async fn on_run_settled(&self, ctx: &HookContext, event: RunSettled<'_>) {
        let total = event.messages.map_or(0, <[_]>::len);
        let failed_with = match event.outcome {
            SettledOutcome::Error(_) => Some(total),
            SettledOutcome::Response(_) => None,
        };
        self.settle(ctx.scratchpad(), failed_with).await;
    }
}

#[cfg(test)]
mod tests;

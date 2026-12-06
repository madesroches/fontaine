use crate::commands;
use crate::reports;
use crate::ui::turn::{Serve, TurnEnd};
use crate::{App, Ui};
use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::core::session::{CompactReason, CompactResult};
use fontaine_sdk::tools::display::compact_count;

impl<R: FnMut(&mut App)> Ui<R> {
    /// `/clear`: empties the model's context and the transcript, and keeps the session.
    /// Returns whether the conversation was actually cleared.
    pub(crate) async fn clear(&mut self, runtime: &AgentRuntime, name: &str) -> bool {
        if !name.is_empty() {
            self.app.transcript.error(
                "/clear takes no name; /rename names this session, and /resume returns to a session later",
            );
            return false;
        }
        let had_goal = runtime.session.goal().is_active();
        match runtime.clear_conversation().await {
            Ok(()) => {
                // Only a clear that happened drops the queue; a failed one keeps it, since it
                // still belongs to the surviving conversation.
                let dropped = self.remote_clear(runtime);
                self.refresh_context(runtime).await;
                self.app.transcript.clear();
                self.app.reset_suggestions();
                // The old conversation would otherwise stay on screen and in scrollback, which
                // is not what clearing it means; the reprint drops the rows the clear retired.
                self.app.reprint = true;
                self.app.todos.set_items(runtime.session.todos().root());
                // They described the conversation that is gone.
                self.app.pending_notices.clear();
                // So do the cached per-agent transcripts, and a view onto a pruned agent
                // would route input to a dead agent.
                self.app.agent_views.clear();
                if self.app.viewing.is_some() {
                    self.app.view(None);
                }
                // Before the notices, so devices get a truncate to zero (which the attach TUI
                // reprints on) rather than one that keeps the notices' length.
                self.publish_remote();
                self.app.transcript.notice(
                    "cleared the conversation; the session, its permissions and its mode carry on",
                );
                if had_goal {
                    self.app.transcript.notice("the goal was cleared with it");
                }
                if dropped > 0 {
                    self.app.transcript.notice(format!(
                        "dropped {dropped} queued remote message(s) with it; their senders were told `accepted`, which meant queued"
                    ));
                }
                true
            }
            Err(e) => {
                self.app
                    .transcript
                    .error(fontaine_sdk::tools::error_chain::chain(&e));
                false
            }
        }
    }

    /// `/context`: what fills the window.
    pub(crate) async fn context(&mut self, runtime: &AgentRuntime, argument: &str) {
        let all = match commands::context_all(argument) {
            Ok(all) => all,
            Err(e) => {
                self.app.transcript.error(e);
                return;
            }
        };
        match runtime.context_usage().await {
            Ok(usage) => self.app.transcript.notice(reports::context(&usage, all)),
            Err(e) => self
                .app
                .transcript
                .error(fontaine_sdk::tools::error_chain::chain(&e)),
        }
    }

    /// `/compact`: summarizes the conversation while still serving keys. Esc drops the call and
    /// leaves the saved conversation as it was; text typed meanwhile is queued like a turn's and
    /// handed back to the input afterwards, since no turn is there to receive it.
    pub(crate) async fn compact(
        &mut self,
        runtime: &AgentRuntime,
        focus: String,
    ) -> std::ops::ControlFlow<()> {
        use std::ops::ControlFlow::{Break, Continue};
        let _scope = runtime.state.activity().turn_scope();
        // Compaction rewrites `main`, which a still-pending journal's fold mark relies on
        // for its counts; resolve the journal first, and skip the compaction rather than
        // fold the turn twice.
        if let Err(e) = runtime
            .resolve_unsettled_turn(
                fontaine_sdk::core::turn_recovery::Unsettled::SessionEnded,
                None,
            )
            .await
        {
            self.app.transcript.error(format!(
                "the unfinished turn could not be kept, so the conversation was not compacted: \
                 {}",
                fontaine_sdk::tools::error_chain::chain(&e)
            ));
            return Continue(());
        }
        let (result, closed) = self
            .serve_queued(
                runtime,
                Box::pin(runtime.compact_with(CompactReason::Asked { focus })),
            )
            .await;
        match result {
            Some(CompactResult::Compacted { before, after, .. }) => {
                self.app.transcript.notice(format!(
                    "compacted the conversation: ~{} → ~{} tokens",
                    compact_count(before),
                    compact_count(after)
                ));
            }
            Some(CompactResult::Skipped) => self.app.transcript.notice("nothing to compact"),
            // Already warned through the approver.
            Some(CompactResult::Failed { .. }) => {}
            None => self.app.transcript.notice("interrupted"),
        }
        self.refresh_context(runtime).await;
        if closed { Break(()) } else { Continue(()) }
    }

    /// `/btw`: a side question on the main model, over the conversation as text. Served like
    /// `/compact`, so Esc drops the call and text typed meanwhile comes back to the input. The
    /// answer is a transcript notice only; nothing reaches the conversation or the ledger.
    pub(crate) async fn btw(
        &mut self,
        runtime: &AgentRuntime,
        question: String,
    ) -> std::ops::ControlFlow<()> {
        use std::ops::ControlFlow::{Break, Continue};
        let _scope = runtime.state.activity().turn_scope();
        if question.is_empty() {
            self.app.transcript.error("usage: /btw <question>");
            return Continue(());
        }
        let (result, closed) = self
            .serve_queued(runtime, Box::pin(runtime.ask_side_question(&question)))
            .await;
        match result {
            Some(Ok(answer)) => self
                .app
                .transcript
                .notice(format!("btw: {question}\n{}", answer.text)),
            Some(Err(e)) => self.app.transcript.error(format!(
                "the side question was not answered: {}",
                fontaine_sdk::tools::error_chain::chain(&e)
            )),
            None => self.app.transcript.notice("interrupted"),
        }
        if closed { Break(()) } else { Continue(()) }
    }

    /// Runs `run` while serving keys, queueing typed text; the text is handed back to the input
    /// afterwards. Returns the output (`None` if interrupted) and whether the input closed.
    async fn serve_queued<F: std::future::Future + Unpin>(
        &mut self,
        runtime: &AgentRuntime,
        mut run: F,
    ) -> (Option<F::Output>, bool) {
        let _scope = runtime.state.activity().turn_scope();
        self.app.set_running(true);
        let mut closed = false;
        let result = match self.serve_while(runtime, &mut run, Serve::Queueing).await {
            Ok(result) => Some(result),
            Err(end) => {
                closed = matches!(end, TurnEnd::InputClosed);
                None
            }
        };
        // Remote entries stay queued: only what the human typed goes back to the draft.
        let queued = runtime.steering.retract_typed();
        if !queued.is_empty() {
            let raws: Vec<&str> = queued.iter().map(|entry| entry.raw()).collect();
            self.app.restore_to_input(&raws.join("\n\n"));
        }
        self.app.set_running(false);
        self.app.deny_pending();
        self.drain_prompts();
        (result, closed)
    }
}

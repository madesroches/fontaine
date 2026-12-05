//! `/goal` and the turns it leads to: the evaluation between turns, its verdict notices and
//! the goal turn that follows a verdict of not met.

use std::collections::VecDeque;
use std::ops::ControlFlow::{self, Break, Continue};
use std::path::Path;

use fontaine_sdk::core::agent::AgentRuntime;
use fontaine_sdk::core::goal::{
    Applied, Due, GoalArg, Judgment, Step, first_turn_prompt, parse_goal_arg,
};
use fontaine_sdk::core::ledger::{GoalEvent, MessageOrigin, Record};
use fontaine_sdk::core::turn::TurnOutcome;

use crate::ui::turn::{CommandOutcome, EndOfTurn, Serve, Submission, TurnEnd, end_of_turn};
use crate::{App, Ui};

impl<R: FnMut(&mut App)> Ui<R> {
    /// `/goal`: shows or clears the goal, or sets one and starts its first turn.
    pub(crate) async fn goal_command(
        &mut self,
        runtime: &mut AgentRuntime,
        raw: &str,
        argument: &str,
    ) -> ControlFlow<(), CommandOutcome> {
        match parse_goal_arg(argument) {
            GoalArg::Status => {
                let status = runtime.session.goal().status(runtime.tree_spend());
                self.app.transcript.notice(status.describe());
                Continue(CommandOutcome::Done)
            }
            GoalArg::Clear => {
                match runtime.clear_goal() {
                    Some(cleared) => self
                        .app
                        .transcript
                        .notice(format!("Goal cleared: {}", cleared.condition)),
                    None => self.app.transcript.notice("No goal set"),
                }
                Continue(CommandOutcome::Done)
            }
            GoalArg::Set(condition) => {
                if self.refuse_if_stopped(runtime, raw) {
                    return Continue(CommandOutcome::Done);
                }
                match self.prompt_passes(runtime, raw).await {
                    Break(()) => return Break(()),
                    Continue(false) => return Continue(CommandOutcome::Done),
                    Continue(true) => {}
                }
                if let Err(e) = runtime.set_goal(&condition) {
                    runtime.clear_prompt_context();
                    self.app
                        .transcript
                        .error(fontaine_sdk::tools::error_chain::chain(&e));
                    return Continue(CommandOutcome::Done);
                }
                self.app
                    .transcript
                    .notice(format!("Goal set: {}", condition.trim()));
                // The first turn is the user's: the line they typed is the intent the
                // guardian reads, and later goal turns are harness notes.
                runtime.append(Record::UserMessage {
                    remote: self.current_remote.clone(),
                    origin: Default::default(),
                    text: raw.to_string(),
                    attachments: Vec::new(),
                    agent: None,
                });
                Continue(CommandOutcome::Turn(Submission::Expanded {
                    text: raw.to_string(),
                    prompt: first_turn_prompt(&condition),
                }))
            }
        }
    }

    /// Shows how a turn ended for the goal: a pause the turn caused.
    pub(super) fn goal_after_turn(&mut self, runtime: &AgentRuntime, end: &TurnEnd) {
        let paused = match end {
            TurnEnd::Finished(outcome) => runtime.goal_turn_ended(Some(outcome)),
            TurnEnd::Interrupted => runtime.goal_turn_ended(None),
            // The stop handler paused the goal before the turn's end was reported.
            TurnEnd::Stopped | TurnEnd::InputClosed => None,
        };
        if let Some(reason) = paused {
            self.app.transcript.notice(reason.notice());
        }
    }

    /// Evaluates the goal when a turn has ended with one due, then runs what the verdict leads
    /// to. `None` when nothing was due.
    pub(super) async fn goal_step(
        &mut self,
        runtime: &mut AgentRuntime,
        launch_dir: &Path,
    ) -> Option<ControlFlow<()>> {
        if self.quitting() {
            return Some(Break(()));
        }
        let pending = match runtime.next_goal_step(true)? {
            Due::Evaluate(pending) => pending,
            Due::CheckIn(check) => {
                self.app
                    .transcript
                    .notice("goal: checking on background work".to_string());
                let prompt = runtime.checkin_prompt(&check);
                return Some(self.goal_turn(runtime, launch_dir, prompt).await);
            }
            Due::IdleExhausted => return None,
            Due::Paused(reason) => {
                self.app.transcript.notice(reason.notice());
                return Some(Continue(()));
            }
        };
        // The evaluation, its retract of the queue and the prompt of the turn it leads to are all
        // work the session is doing.
        let _scope = runtime.state.activity().turn_scope();
        self.app.set_running(true);
        let mut evaluation = Box::pin(runtime.evaluate_goal(&pending));
        let result = self
            .serve_while(runtime, &mut evaluation, Serve::Queueing)
            .await;
        drop(evaluation);
        self.app.set_running(false);
        let applied = match result {
            Ok(applied) => applied,
            Err(TurnEnd::InputClosed) => return Some(Break(())),
            Err(end) => {
                self.app.deny_pending();
                self.drain_prompts();
                self.goal_after_turn(runtime, &end);
                self.app.transcript.notice("interrupted");
                match end_of_turn(&end, runtime.steering.retract()) {
                    EndOfTurn::RestoreToInput(back, remote) => {
                        self.settle_restore(runtime, &back, remote);
                    }
                    EndOfTurn::Closed(dropped) => {
                        self.drop_remote_entries(
                            runtime,
                            dropped,
                            "the session ended before they ran",
                        );
                    }
                    EndOfTurn::Submit(_) | EndOfTurn::Nothing => {}
                }
                return Some(Continue(()));
            }
        };
        let step = applied.as_ref().map(|applied| self.show_verdict(applied));
        // What the human typed during the evaluation runs next, ahead of any goal turn.
        let finished = TurnEnd::Finished(TurnOutcome::Answer(String::new()));
        if let EndOfTurn::Submit(submissions) = end_of_turn(&finished, runtime.steering.retract()) {
            return Some(
                self.converse(
                    runtime,
                    launch_dir,
                    VecDeque::from(submissions),
                    MessageOrigin::Other,
                )
                .await,
            );
        }
        match step.flatten() {
            Some(next) => {
                let prompt = runtime.goal_prompt(&next).await;
                Some(self.goal_turn(runtime, launch_dir, prompt).await)
            }
            None => Some(Continue(())),
        }
    }

    /// Shows a verdict and hands back the turn it asks for, if any.
    fn show_verdict(&mut self, applied: &Applied) -> Option<fontaine_sdk::core::goal::Continue> {
        let transcript = &mut self.app.transcript;
        match &applied.step {
            Step::Continue(next) => {
                transcript.notice(format!("goal: not met — {}", next.reason));
                return Some(next.clone());
            }
            Step::Done { event, summary } => {
                transcript.notice(match event {
                    GoalEvent::Met => summary.achieved(),
                    _ => format!("Goal impossible: {}", applied.reason),
                });
            }
            Step::Pause(reason) => {
                if applied.judgment == Some(Judgment::NotMet) {
                    transcript.notice(format!("goal: not met — {}", applied.reason));
                }
                transcript.notice(reason.notice());
            }
        }
        None
    }
}

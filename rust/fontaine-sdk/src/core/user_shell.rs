//! Commands the human runs with `!`. They are the user's own action: they run as the user,
//! outside the permission pipeline and the guardian, and are written to the ledger and the audit
//! log so the session still shows they happened.

use crate::tools::builtins::{ShellSettings, powershell_for, shell_for};
use rig_core::tool::ExitStatus;
use rig_tools::{ShellArgs, ShellRun};
use serde_json::json;

use crate::core::RuntimeError;
use crate::core::agent::AgentRuntime;
use crate::core::audit::{Decision, DecisionRecord, args_digest};
use crate::core::ledger::{Record, RemoteSender};
use crate::core::permissions::record_decision;
use crate::core::tier::Tier;
use crate::core::tools;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserShellRun {
    pub command: String,
    pub run: ShellRun,
}

impl UserShellRun {
    /// The exit code; `None` when the command did not exit with one.
    pub fn exit_code(&self) -> Option<i32> {
        match self.run.status {
            ExitStatus::Exited(code) => Some(code),
            _ => None,
        }
    }
}

impl AgentRuntime {
    /// Runs `command` in the primary root with the agent's shell defaults (killed after 120 s, or
    /// 60 s without output; no stdin), the scrubbed environment and the same output cut, because
    /// the output goes to the model. Dropping the future kills the process group. Writes no
    /// record: the caller does, so an interrupted command is recorded too. On Windows without
    /// Git Bash the command runs in PowerShell.
    pub async fn run_user_shell(&self, command: &str) -> Result<UserShellRun, RuntimeError> {
        let settings = ShellSettings {
            scrub_env: self.setup.scrub_env.clone(),
            set_env: tools::subprocess_env(&self.config),
            posix: self.setup.posix.clone(),
            git_bash: self.setup.git_bash.clone(),
            ..ShellSettings::default()
        };
        let root = self.primary_root();
        let args = ShellArgs::new(command);
        let run = match (
            &self.setup.powershell,
            settings.posix_shell_available(cfg!(windows)),
        ) {
            (Some(interpreter), false) => {
                powershell_for(&root, &settings, interpreter)
                    .run(args)
                    .await
            }
            _ => {
                shell_for(&root, &settings, self.state.scope())
                    .run(args)
                    .await
            }
        }
        .map_err(|e| RuntimeError::caused("could not run the command", e))?;
        Ok(UserShellRun {
            command: command.to_string(),
            run,
        })
    }

    /// The ledger record and the audit record of a `!` command, for one that finished
    /// (`exit_code` its code) and for one that was interrupted (`None`). `remote` names the paired
    /// device that sent the line, `None` for one typed at the host.
    pub fn record_user_shell(
        &self,
        command: &str,
        exit_code: Option<i32>,
        latency_ms: u64,
        remote: Option<RemoteSender>,
    ) {
        let explanation = remote.as_ref().map(|sender| {
            format!(
                "the user ran this command from their paired device {}",
                sender.node
            )
        });
        self.append(Record::UserShell {
            command: command.to_string(),
            exit_code,
            remote,
        });
        let mut record = DecisionRecord::new(
            self.session.id.clone(),
            "user".to_string(),
            "shell".to_string(),
            args_digest(&json!({ "command": command })),
            Tier::Human,
            Decision::Allow,
            self.state.mode().rules().as_str().to_string(),
            false,
        );
        record.rule = Some("user_shell".to_string());
        record.explanation = explanation;
        record.latency_ms = latency_ms;
        record_decision(&self.state, &record);
    }
}

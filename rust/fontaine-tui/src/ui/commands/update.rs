use crate::Ui;
use crate::commands::UpdateCommand;

impl<R: FnMut(&mut crate::App)> Ui<R> {
    /// `/update [--rollback]`: starts the shell's update job and says so at once. The result is
    /// the job's notice on the feed, so nothing here waits for a download.
    pub(crate) fn update_command(&mut self, parsed: Result<UpdateCommand, String>) {
        let command = match parsed {
            Ok(command) => command,
            Err(usage) => {
                self.app.transcript.notice(usage);
                return;
            }
        };
        let Some(update) = &self.update else {
            self.app
                .transcript
                .notice("/update is not available in this terminal session");
            return;
        };
        if !update.start(command.rollback) {
            self.app.transcript.notice("an update is already running");
        } else if !command.rollback {
            self.app.transcript.notice("checking for a newer build…");
        }
    }
}

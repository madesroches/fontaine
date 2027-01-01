//! The shell's half of `/update`: the handle the terminal UI holds, the job thread that runs the
//! update and the notices it reports.

use std::path::Path;

use fontaine_sdk::core::config::Config;
use fontaine_sdk::core::dirs::Dirs;
use fontaine_sdk::core::notice::Notice;
use fontaine_sdk::tools::error_chain::chain;
use fontaine_tui::{UpdateState, Updater};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

use super::{Applied, Outcome, ROLLBACK_REFUSAL, Rollback, UpdateError, helper};

/// The updater the terminal UI offers as `/update` and on the welcome block, with the state the
/// shell's own threads publish into. `receipt_path` and `current_exe` are what the shell captured
/// at startup, each `None` when it captured none: a swap renames the running binary, after which
/// `current_exe()` names a `<path> (deleted)` file `receipt::locate` refuses, so a second
/// `/update` or a `/update --rollback` in the same process must not ask the OS for it again. The
/// updater is built with whatever startup captured; the job is where a missing one becomes the
/// warning below.
pub fn updater(
    state: watch::Sender<UpdateState>,
    config: &Config,
    dirs: &Dirs,
    receipt_path: Option<&Path>,
    current_exe: Option<&Path>,
    notices: &UnboundedSender<Notice>,
) -> Updater {
    let config = config.clone();
    let data_dir = dirs.data.clone();
    let receipt_path = receipt_path.map(Path::to_path_buf);
    let current_exe = current_exe.map(Path::to_path_buf);
    let notices = notices.clone();
    let publisher = state.clone();
    Updater::new(state, move |rollback, replaced| {
        let (config, data_dir) = (config.clone(), data_dir.clone());
        let (receipt_path, current_exe) = (receipt_path.clone(), current_exe.clone());
        let (notices, publisher) = (notices.clone(), publisher.clone());
        let restored = replaced.clone();
        let job_notices = notices.clone();
        let job_publisher = publisher.clone();
        // The job runs on its own thread, as the background and plugin passes do: a tokio runtime
        // waits for blocking tasks when it drops, and the interface must not wait for a download.
        let started = std::thread::Builder::new()
            .name("manual-update".into())
            .spawn(move || {
                let (state, notice) = job(
                    &config,
                    &data_dir,
                    receipt_path.as_deref(),
                    current_exe.as_deref(),
                    rollback,
                    restored,
                );
                // The state first: the notice wakes the loop and redraws the frame showing it.
                job_publisher.send_replace(state);
                let _ = job_notices.send(notice);
            });
        if let Err(e) = started {
            publisher.send_replace(replaced);
            let _ = notices.send(Notice::warning(
                format!("the update did not start: {}", chain(&e)),
                None,
            ));
        }
    })
}

/// What the job publishes and reports: the row the welcome shows afterwards and the notice that
/// lands in the transcript. Every failure that could not reach `apply_now` or `rollback`
/// republishes the state `Updating` replaced, so `Updating` is never left standing.
fn job(
    config: &Config,
    data_dir: &Path,
    receipt_path: Option<&Path>,
    current_exe: Option<&Path>,
    rollback: bool,
    replaced: UpdateState,
) -> (UpdateState, Notice) {
    let (Some(receipt_path), Some(current_exe)) = (receipt_path, current_exe) else {
        let e = super::unknown_install();
        return (replaced, error_notice(&e));
    };
    if rollback && cfg!(windows) {
        return (replaced, Notice::warning(ROLLBACK_REFUSAL, None));
    }
    // A rollback does no network I/O, so it runs before the session is built: a broken network
    // configuration must not block restoring the previous binary.
    if rollback {
        let result = super::rollback(receipt_path, current_exe, data_dir);
        let state = match &result {
            Ok(Rollback::Restored { .. }) => UpdateState::Idle,
            _ => replaced,
        };
        return (state, report_rollback(result));
    }
    let session = match super::session(
        config,
        receipt_path.to_path_buf(),
        current_exe.to_path_buf(),
    ) {
        Ok(session) => session,
        Err(e) => return not_started(replaced, &e),
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => return not_started(replaced, &e),
    };
    let result = runtime.block_on(super::apply_now(
        &session.client,
        &session.params,
        data_dir,
        cfg!(windows),
        &helper::launch,
    ));
    let state = match &result {
        Ok(Applied::Outcome(Outcome::Updated { channel, to, .. })) => UpdateState::Installed {
            version: super::short_version(*channel, to),
        },
        Ok(Applied::Staged { version }) => UpdateState::Staged {
            version: version.clone(),
        },
        _ => replaced,
    };
    (state, report(result))
}

fn not_started(
    replaced: UpdateState,
    e: &(dyn std::error::Error + 'static),
) -> (UpdateState, Notice) {
    (
        replaced,
        Notice::warning(format!("the update did not start: {}", chain(e)), None),
    )
}

/// The notice a manual update reports: `updated to dev.5 (…) — restart to use it`,
/// `already up to date (0.3.0, dev channel)`, `v0.4.1 staged — it installs when you quit
/// Fontaine`, or a warning carrying the `UpdateError` chain, with `upgrade_hint` as its hint when
/// the install cannot update itself. A set `receipt_warning` makes it a `Notice::warning` whose
/// headline is the success line and whose hint is the CLI's receipt text.
pub fn report(result: Result<Applied, UpdateError>) -> Notice {
    match result {
        Ok(Applied::Outcome(outcome)) => {
            let headline = match &outcome {
                Outcome::Updated { .. } => format!("{} — restart to use it", outcome.report()),
                Outcome::UpToDate { .. } => outcome.report(),
            };
            match &outcome {
                Outcome::Updated {
                    receipt_warning: Some(why),
                    ..
                } => Notice::warning(
                    headline,
                    Some(format!(
                        "the binary was replaced but the install receipt was not updated: {why}"
                    )),
                ),
                _ => Notice::info(headline),
            }
        }
        Ok(Applied::Staged { version }) => Notice::info(format!(
            "{version} staged — it installs when you quit Fontaine"
        )),
        Err(e) => error_notice(&e),
    }
}

/// The same for `--rollback`: `rolled back from X to Y (dev channel)`, or the reason nothing was
/// restored; a set `receipt_warning` adds the CLI's receipt text as the warning's hint.
pub fn report_rollback(result: Result<Rollback, UpdateError>) -> Notice {
    match result {
        Ok(Rollback::Restored {
            channel,
            from,
            to,
            receipt_warning,
        }) => {
            let headline = format!("rolled back from {from} to {to} ({channel} channel)");
            match receipt_warning {
                Some(why) => Notice::warning(
                    headline,
                    Some(format!(
                        "the binary was restored but the install receipt was not updated: {why}"
                    )),
                ),
                None => Notice::info(headline),
            }
        }
        Ok(Rollback::NothingToRestore(why)) => Notice::info(why),
        Err(e) => error_notice(&e),
    }
}

fn error_notice(e: &UpdateError) -> Notice {
    let hint = match e {
        UpdateError::NotSelfUpdatable { channel, .. } => Some(super::upgrade_hint(*channel)),
        _ => None,
    };
    Notice::warning(chain(e), hint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release_signature::Channel;

    fn updated(channel: Channel, to: &str, receipt_warning: Option<&str>) -> Applied {
        Applied::Outcome(Outcome::Updated {
            channel,
            from: "0.1.0-dev.3+aaaaaaa".into(),
            to: to.into(),
            receipt_warning: receipt_warning.map(str::to_string),
        })
    }

    #[test]
    fn an_installed_update_says_to_restart_in_the_cli_spelling() {
        let notice = report(Ok(updated(Channel::Dev, "0.1.0-dev.5+bbbbbbb", None)));
        assert_eq!(notice.severity, fontaine_sdk::core::notice::Severity::Info);
        assert_eq!(
            notice.headline,
            "updated to dev.5 (0.1.0-dev.5+bbbbbbb) — restart to use it"
        );
        assert_eq!(notice.hint, None);

        let notice = report(Ok(updated(Channel::Release, "0.4.1", None)));
        assert_eq!(notice.headline, "updated to 0.4.1 — restart to use it");
    }

    #[test]
    fn a_receipt_warning_is_a_warning_with_the_cli_receipt_text_as_its_hint() {
        let notice = report(Ok(updated(Channel::Release, "0.4.1", Some("read-only"))));
        assert_eq!(
            notice.severity,
            fontaine_sdk::core::notice::Severity::Warning
        );
        assert_eq!(notice.headline, "updated to 0.4.1 — restart to use it");
        assert_eq!(
            notice.hint.as_deref(),
            Some("the binary was replaced but the install receipt was not updated: read-only")
        );
    }

    #[test]
    fn an_up_to_date_answer_is_the_cli_line() {
        let notice = report(Ok(Applied::Outcome(Outcome::UpToDate {
            channel: Channel::Dev,
            version: "0.3.0".into(),
        })));
        assert_eq!(notice.headline, "already up to date (0.3.0, dev channel)");
        assert_eq!(notice.hint, None);
    }

    #[test]
    fn a_staged_update_says_it_installs_on_quit() {
        let notice = report(Ok(Applied::Staged {
            version: "v0.4.1".into(),
        }));
        assert_eq!(
            notice.headline,
            "v0.4.1 staged — it installs when you quit Fontaine"
        );
    }

    #[test]
    fn a_failed_update_warns_with_the_chain_and_a_hint_only_when_it_cannot_update_itself() {
        let e = UpdateError::Install("disk full".into());
        let notice = report(Err(e));
        assert_eq!(
            notice.severity,
            fontaine_sdk::core::notice::Severity::Warning
        );
        assert_eq!(
            notice.headline,
            "the update could not be installed: disk full"
        );
        assert_eq!(notice.hint, None);

        let notice = report(Err(UpdateError::NotSelfUpdatable {
            channel: Some(Channel::Dev),
            cause: "no receipt".into(),
        }));
        assert_eq!(
            notice.headline,
            "this install cannot update itself: no receipt"
        );
        let hint = notice
            .hint
            .expect("an unupdatable install gets the installer hint");
        assert!(
            hint.contains("download/dev/fontaine-installer.sh"),
            "{hint}"
        );
    }

    #[test]
    fn a_rollback_reports_what_it_restored_or_why_it_did_not() {
        let notice = report_rollback(Ok(Rollback::Restored {
            channel: Channel::Dev,
            from: "0.1.0-dev.5+bbbbbbb".into(),
            to: "0.1.0-dev.3+aaaaaaa".into(),
            receipt_warning: None,
        }));
        assert_eq!(
            notice.headline,
            "rolled back from 0.1.0-dev.5+bbbbbbb to 0.1.0-dev.3+aaaaaaa (dev channel)"
        );
        assert_eq!(notice.hint, None);

        let notice = report_rollback(Ok(Rollback::NothingToRestore(
            "there is no previous version to restore",
        )));
        assert_eq!(notice.headline, "there is no previous version to restore");

        let notice = report_rollback(Err(UpdateError::NotSelfUpdatable {
            channel: None,
            cause: "no receipt".into(),
        }));
        assert!(
            notice
                .hint
                .as_deref()
                .is_some_and(|h| h.contains("fontaine-installer.sh")),
            "{notice:?}"
        );
    }

    #[test]
    fn a_rollback_receipt_warning_is_a_warning_with_the_cli_receipt_text_as_its_hint() {
        let notice = report_rollback(Ok(Rollback::Restored {
            channel: Channel::Dev,
            from: "0.1.0-dev.5+bbbbbbb".into(),
            to: "0.1.0-dev.3+aaaaaaa".into(),
            receipt_warning: Some("read-only".into()),
        }));
        assert_eq!(
            notice.severity,
            fontaine_sdk::core::notice::Severity::Warning
        );
        assert_eq!(
            notice.headline,
            "rolled back from 0.1.0-dev.5+bbbbbbb to 0.1.0-dev.3+aaaaaaa (dev channel)"
        );
        assert_eq!(
            notice.hint.as_deref(),
            Some("the binary was restored but the install receipt was not updated: read-only")
        );
    }
}

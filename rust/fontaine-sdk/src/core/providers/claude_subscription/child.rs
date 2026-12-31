//! The per-launch temp files and the child process guard that kills a CLI's whole process tree.

use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout};

use super::cli::base_settings;
use super::{ClaudeError, ErrorKind};
use crate::core::line_reader::{LineReader, ReadFail};
use crate::core::owner_only;
use crate::core::providers::warn::Warn;
use crate::procgroup;
use crate::tools::lock::lock_recovering;

/// The model's settings, prompt and tool manifest, written inside the scratch directory.
pub(crate) struct ChildFiles {
    pub settings: PathBuf,
    pub mcp_config: PathBuf,
    pub system_prompt: PathBuf,
}

impl ChildFiles {
    /// The files of a process that only lists models: no tools, an empty prompt.
    pub(super) fn empty(scratch: &Scratch) -> std::io::Result<Self> {
        Ok(ChildFiles {
            settings: scratch.write("settings.json", &serde_json::to_vec(&base_settings())?)?,
            mcp_config: scratch.write("mcp.json", br#"{"mcpServers":{}}"#)?,
            system_prompt: scratch.write("system.txt", b"")?,
        })
    }
}

/// An owner-only temporary directory, removed when dropped.
pub(crate) struct Scratch {
    pub path: PathBuf,
    warn: Warn,
}

impl Scratch {
    pub fn new(warn: Warn) -> std::io::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("fontaine-claude-")
            .tempdir()?;
        Ok(Scratch {
            path: dir.keep(),
            warn,
        })
    }

    /// Writes `name` into the directory, readable only by the current user.
    pub fn write(&self, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
        use std::io::Write;
        let path = self.path.join(name);
        owner_only::create_new(&path)?.write_all(bytes)?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = owner_only::remove_dir_all_retrying(&self.path) {
            self.warn.emit(&format!(
                "could not remove the Claude CLI's temporary directory {}: {}",
                self.path.display(),
                crate::tools::error_chain::chain(&e)
            ));
        }
    }
}

pub(crate) fn scratch_error(error: std::io::Error) -> ClaudeError {
    ClaudeError::new(
        ErrorKind::Cli,
        "could not prepare a private working directory for the Claude CLI",
    )
    .with_source(error)
}

const STDERR_CAP: usize = 64 * 1024;

async fn drain_stderr(mut stderr: tokio::process::ChildStderr, tail: Arc<Mutex<Vec<u8>>>) {
    let mut chunk = [0u8; 4096];
    loop {
        match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                // The pipe is always drained so the child never blocks; only a prefix is kept.
                // Advisory text used only to classify a failure.
                let mut kept = lock_recovering(&tail);
                let room = STDERR_CAP.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..n.min(room)]);
            }
        }
    }
}

pub(super) fn protocol(message: &str) -> ClaudeError {
    ClaudeError::new(ErrorKind::Protocol, message)
}

/// A running CLI process, its pipes and its working directory. Dropping it, whether by
/// cancellation, a timeout, a failure or normal completion, kills the whole process tree and
/// removes the directory.
pub(crate) struct CliChild {
    child: Option<Child>,
    pid: Option<u32>,
    stdin: Option<ChildStdin>,
    stdout: LineReader<ChildStdout>,
    stderr: Arc<Mutex<Vec<u8>>>,
    drain: Option<tokio::task::JoinHandle<()>>,
    // Dropped after the process is signalled, so the directory outlives the CLI's use of it.
    _scratch: Scratch,
}

const STOP_GRACE: Duration = Duration::from_millis(500);

impl CliChild {
    /// Takes over a freshly spawned process: its pipes, and a drain that keeps its stderr tail.
    pub(super) fn new(mut child: Child, scratch: Scratch) -> CliChild {
        let pid = child.id();
        let stdout = child.stdout.take().expect("stdout was piped");
        let stderr = child.stderr.take().expect("stderr was piped");
        let stdin = child.stdin.take();
        let tail = Arc::new(Mutex::new(Vec::new()));
        let drain = tokio::spawn(drain_stderr(stderr, tail.clone()));
        CliChild {
            child: Some(child),
            pid,
            stdin,
            stdout: LineReader::new(stdout),
            stderr: tail,
            drain: Some(drain),
            _scratch: scratch,
        }
    }

    /// Reads stdout up to `cap` bytes, ignoring a read error, then waits for the process.
    pub(super) async fn read_to_end(&mut self, cap: u64) -> (Vec<u8>, std::io::Result<ExitStatus>) {
        let mut stdout = Vec::new();
        (&mut self.stdout.inner)
            .take(cap)
            .read_to_end(&mut stdout)
            .await
            .ok();
        let status = self
            .child
            .as_mut()
            .expect("the child lives until stopped")
            .wait()
            .await;
        (stdout, status)
    }

    /// Writes one JSON line to the CLI's stdin.
    pub async fn write_line(&mut self, value: &Value, idle: Duration) -> Result<(), ClaudeError> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(protocol("the Claude CLI's input was already closed"));
        };
        let mut bytes = serde_json::to_vec(value).expect("a JSON value serializes");
        bytes.push(b'\n');
        let write = async {
            stdin.write_all(&bytes).await?;
            stdin.flush().await
        };
        match tokio::time::timeout(idle, write).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(protocol("the Claude CLI stopped reading its input")),
            Err(_) => Err(ClaudeError::new(
                ErrorKind::SetupTimeout,
                "the Claude CLI did not accept its input in time",
            )),
        }
    }

    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// The next stdout line; `None` at the end of the stream. `idle` bounds the wait.
    pub async fn next_line(&mut self, idle: Duration) -> Result<Option<Vec<u8>>, ReadFail> {
        self.stdout.next_line(idle).await
    }

    /// The exit status when the process has already ended.
    pub async fn exit_status(&mut self) -> Option<std::process::ExitStatus> {
        let child = self.child.as_mut()?;
        tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .ok()?
            .ok()
    }

    /// Waits briefly for the stderr drain to reach EOF so the tail is complete; a grandchild
    /// that holds the pipe open must not stall the failure.
    pub async fn settle_stderr(&mut self) {
        let Some(mut drain) = self.drain.take() else {
            return;
        };
        if tokio::time::timeout(Duration::from_millis(500), &mut drain)
            .await
            .is_err()
        {
            drain.abort();
        }
    }

    /// What the CLI said on stderr, for classifying a failure. Never shown or logged.
    pub fn stderr_text(&self) -> String {
        // Advisory text used only to classify a failure.
        let kept = lock_recovering(&self.stderr);
        String::from_utf8_lossy(&kept).into_owned()
    }

    /// Kills the process tree and waits for it.
    pub async fn stop(&mut self) {
        self.stdin = None;
        let Some(mut child) = self.child.take() else {
            return;
        };
        kill_tree(&mut child, self.pid, true).await;
        if let Some(drain) = self.drain.take() {
            drain.abort();
        }
    }
}

impl Drop for CliChild {
    fn drop(&mut self) {
        if let Some(drain) = self.drain.take() {
            drain.abort();
        }
        let Some(child) = self.child.take() else {
            return;
        };
        detached_kill(child, self.pid);
    }
}

#[cfg(unix)]
async fn kill_tree(child: &mut Child, pid: Option<u32>, wait: bool) {
    if wait {
        procgroup::stop(child, pid, STOP_GRACE).await;
    } else {
        procgroup::terminate(pid);
    }
}

#[cfg(unix)]
fn detached_kill(child: Child, pid: Option<u32>) {
    procgroup::terminate(pid);
    procgroup::detached_settle(child, pid, STOP_GRACE);
}

#[cfg(windows)]
async fn kill_tree(child: &mut Child, pid: Option<u32>, _wait: bool) {
    procgroup::force_kill(child, pid);
    let _ = child.wait().await;
}

#[cfg(windows)]
fn detached_kill(mut child: Child, pid: Option<u32>) {
    procgroup::force_kill(&mut child, pid);
    procgroup::detached_settle(child, pid, STOP_GRACE);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_scratch_that_cannot_be_removed_warns_with_the_error_chain() {
        use std::os::unix::fs::PermissionsExt;
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = seen.clone();
        // `Scratch::new` puts its directory in the system temp dir, whose mode cannot be taken
        // away, so the parent that fails the removal is one the test owns.
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("scratch");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("f"), b"x").unwrap();
        let scratch = Scratch {
            path: path.clone(),
            warn: Warn::to(move |m| sink.lock().unwrap().push(m.to_owned())),
        };
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        // Permission bits do not bind root, so the removal cannot fail there.
        let bound = std::fs::write(temp.path().join("probe"), b"x").is_err();
        drop(scratch);
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let leftover = path.exists();
        let _ = std::fs::remove_dir_all(&path);
        if !bound {
            assert!(!leftover);
            return;
        }
        assert!(leftover);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(seen[0].contains("temporary directory"), "{seen:?}");
        assert!(
            seen[0].contains("denied") || seen[0].contains("ermission"),
            "{seen:?}"
        );
    }
}

#![allow(dead_code)]

pub mod claude_cli;
pub mod pipeline;
pub mod runtime;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use fontaine_sdk::core::config::{self, Config, ConfigError, LoadParams};
use tempfile::TempDir;

/// A scratch world: a launch dir, a config dir and a data dir, all canonical and separate.
pub struct World {
    /// Makes runtimes built in this world run as if `--max-budget-usd` were given.
    pub explicit_budget_cap: std::sync::atomic::AtomicBool,
    /// The credential variables runtimes built in this world withhold from tool subprocesses.
    pub scrub_env: std::sync::Mutex<Vec<OsString>>,
    /// The POSIX command shell runtimes built in this world run `shell` commands in.
    pub posix: fontaine_sdk::tools::command_shell::PosixShell,
    _tmp: TempDir,
    pub root: PathBuf,
    pub work: PathBuf,
    pub config: PathBuf,
    pub data: PathBuf,
}

impl World {
    pub fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let work = root.join("work");
        let config = root.join("config");
        let data = root.join("data");
        for dir in [&work, &config, &data] {
            std::fs::create_dir_all(dir).unwrap();
        }
        World {
            explicit_budget_cap: Default::default(),
            scrub_env: Default::default(),
            posix: fontaine_sdk::tools::command_shell::PosixShell::sh(),
            _tmp: tmp,
            root,
            work,
            config,
            data,
        }
    }

    /// Where a runtime built in this world keeps auto memory, once `enable_memory` made it.
    pub fn memory_dir(&self) -> PathBuf {
        self.data.join("memory").join("test-project")
    }

    /// Makes runtimes built in this world run with auto memory on, as a session whose
    /// `[memory] auto` is on and whose store could be created.
    pub fn enable_memory(&self) -> PathBuf {
        let dir = self.memory_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(dir).unwrap()
    }

    /// Makes runtimes built in this world run with a session scratch directory, as the binary
    /// gives every session.
    pub fn enable_scratch(&self) -> PathBuf {
        let dir = self.root.join("scratch");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn load(&self) -> Result<Config, ConfigError> {
        self.load_from(&self.work, None, &no_env)
    }

    pub fn load_with_settings(&self, settings: &Path) -> Result<Config, ConfigError> {
        self.load_from(&self.work, Some(settings), &no_env)
    }

    pub fn load_from(
        &self,
        launch_dir: &Path,
        settings: Option<&Path>,
        env: &dyn Fn(&str) -> Option<OsString>,
    ) -> Result<Config, ConfigError> {
        config::load(&LoadParams {
            launch_dir,
            config_dir: &self.config,
            data_dir: &self.data,
            settings_file: settings,
            cli_rules: Default::default(),
            env,
        })
    }

    pub fn user_file(&self, text: &str) {
        write(&self.config.join("config.toml"), text);
    }

    /// A file next to the user's settings, such as a composition script.
    pub fn config_file(&self, name: &str, text: &str) {
        write(&self.config.join(name), text);
    }

    /// A `.mcp.json` in the launch directory.
    pub fn mcp_json(&self, text: &str) {
        write(&self.work.join(".mcp.json"), text);
    }

    pub fn project_file(&self, text: &str) {
        write(&self.work.join(".fontaine/settings.toml"), text);
    }

    pub fn local_file(&self, text: &str) {
        write(&self.work.join(".fontaine/settings.local.toml"), text);
    }

    pub fn cli_file(&self, text: &str) -> PathBuf {
        let path = self.root.join("cli-settings.toml");
        write(&path, text);
        path
    }

    /// Makes `work` a git work tree whose root is recorded as trusted.
    pub fn trusted_repo(&self) {
        git_init(&self.work);
        fontaine_sdk::core::trust::record(&self.data, &self.work).unwrap();
    }
}

/// A decision record for audit-log tests that need one.
pub fn audit_record(session_id: &str) -> fontaine_sdk::core::audit::DecisionRecord {
    use fontaine_sdk::core::audit::{Decision, DecisionRecord};
    DecisionRecord::new(
        session_id.to_string(),
        "root".to_string(),
        "read".to_string(),
        String::new(),
        fontaine_sdk::core::tier::Tier::ReadOnlyFastPath,
        Decision::Allow,
        "manual".to_string(),
        false,
    )
}

/// Git Bash, which the shell and the hooks run through on Windows; nothing elsewhere.
#[cfg(windows)]
pub fn git_bash() -> Option<fontaine_sdk::tools::git_bash::GitBash> {
    let probe = fontaine_sdk::tools::git_bash::Probe {
        env: &|name| std::env::var_os(name),
        is_file: &|path| path.is_file(),
        read_file: &|path| std::fs::read_to_string(path).ok(),
    };
    fontaine_sdk::tools::git_bash::discover(&probe).ok()
}

#[cfg(not(windows))]
pub fn git_bash() -> Option<fontaine_sdk::tools::git_bash::GitBash> {
    None
}

/// The `bash` found at startup on this machine, or `sh` when there is none.
pub fn posix_shell() -> fontaine_sdk::tools::command_shell::PosixShell {
    let probe = fontaine_sdk::tools::git_bash::Probe {
        env: &|name| std::env::var_os(name),
        is_file: &|path| path.is_file(),
        read_file: &|path| std::fs::read_to_string(path).ok(),
    };
    fontaine_sdk::tools::command_shell::discover(&probe).unwrap_or_default()
}

/// The shell hooks and the status line run in on this machine: Git Bash on Windows, which the
/// tests that run commands need.
pub fn command_shell() -> fontaine_sdk::tools::command_shell::CommandShell {
    fontaine_sdk::tools::command_shell::CommandShell::select(
        cfg!(windows),
        posix_shell(),
        git_bash(),
        None,
    )
    .expect("a Windows test machine has Git for Windows")
}

pub fn no_env(_: &str) -> Option<OsString> {
    None
}

pub use fontaine_testkit::fs::write;

/// Denies every prompt and records what the session told the user.
#[derive(Default)]
pub struct Recording {
    notices: std::sync::Mutex<Vec<String>>,
    warnings: std::sync::Mutex<Vec<String>>,
}

impl Recording {
    pub fn notices(&self) -> Vec<String> {
        self.notices.lock().unwrap().clone()
    }

    pub fn warnings(&self) -> Vec<String> {
        self.warnings.lock().unwrap().clone()
    }

    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut *self.notices.lock().unwrap())
    }
}

impl fontaine_sdk::core::permissions::Approver for Recording {
    fn approve<'a>(
        &'a self,
        _request: fontaine_sdk::core::permissions::ApprovalRequest,
    ) -> futures::future::BoxFuture<'a, fontaine_sdk::core::permissions::Answer> {
        Box::pin(async { fontaine_sdk::core::permissions::Answer::Deny { feedback: None } })
    }

    fn notice(&self, message: &str) {
        self.notices.lock().unwrap().push(message.to_string());
    }

    fn warn(&self, message: &str) {
        self.warnings.lock().unwrap().push(message.to_string());
    }
}

/// Writes an executable `#!/bin/sh` script and returns once it can be exec'd: a fork in another
/// test thread can hold the write descriptor open and make an early exec fail with ETXTBSY.
#[cfg(unix)]
pub fn write_executable(path: &Path, body: &str) {
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;
    // The guard makes the probe side-effect free for scripts that log to a state file.
    write(
        path,
        format!("#!/bin/sh\n[ -z \"$FONTAINE_TEST_PROBE\" ] || exit 0\n{body}\n"),
    );
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    for _ in 0..500 {
        match Command::new(path).env("FONTAINE_TEST_PROBE", "1").status() {
            Ok(status) => {
                assert!(
                    status.success(),
                    "probe of {} failed: {status}",
                    path.display()
                );
                return;
            }
            Err(e) if e.kind() == ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => panic!("probe of {} failed: {e}", path.display()),
        }
    }
    panic!("{} stayed busy for 5s", path.display());
}

/// Test fixtures use the git CLI; the code under test never does.
pub fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(dir)
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env(
            "GIT_CONFIG_SYSTEM",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .expect("git is installed");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Leaves `dir` (a repository with one commit) in a rebase of `feature` onto `main` that stopped
/// on a conflict in `CHANGELOG.md`.
pub fn conflicted_rebase(dir: &Path) {
    git(dir, &["checkout", "-q", "-b", "main"]);
    write(&dir.join("CHANGELOG.md"), "# Changes\nbase\n");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "base"]);
    git(dir, &["checkout", "-q", "-b", "feature"]);
    write(&dir.join("CHANGELOG.md"), "# Changes\nfeature\n");
    git(dir, &["commit", "-q", "-am", "feature"]);
    git(dir, &["checkout", "-q", "main"]);
    write(&dir.join("CHANGELOG.md"), "# Changes\nmain\n");
    git(dir, &["commit", "-q", "-am", "main"]);
    git(dir, &["checkout", "-q", "feature"]);
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.fsmonitor=false"])
        .args(["rebase", "main"])
        .current_dir(dir)
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env(
            "GIT_CONFIG_SYSTEM",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .expect("git is installed");
    assert!(!out.status.success(), "the rebase must stop on a conflict");
}

pub fn git_init(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
}

/// Asserts the file carries a protected DACL with a single ACE naming the current user.
#[cfg(windows)]
pub fn assert_current_user_only(path: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, GetSecurityDescriptorControl,
        SE_DACL_PROTECTED,
    };

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut dacl: *mut ACL = null_mut();
    let mut sd = null_mut();
    // SAFETY: `wide` is NUL-terminated and the out-pointers are live locals.
    let status = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut sd,
        )
    };
    assert_eq!(status, 0, "GetNamedSecurityInfoW failed");

    // SAFETY: `sd` and `dacl` were filled by the successful call above and stay valid until the
    // LocalFree at the end; `info` is a plain-data struct for which all-zero is valid.
    unsafe {
        let mut control = 0u16;
        let mut revision = 0u32;
        assert_ne!(
            GetSecurityDescriptorControl(sd, &mut control, &mut revision),
            0
        );
        assert!(
            control & SE_DACL_PROTECTED != 0,
            "DACL inherits from the parent"
        );

        let mut info: ACL_SIZE_INFORMATION = std::mem::zeroed();
        let ok = GetAclInformation(
            dacl,
            (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        );
        assert_ne!(ok, 0);
        assert_eq!(info.AceCount, 1, "exactly one ACE");

        let mut ace = null_mut();
        assert_ne!(GetAce(dacl, 0, &mut ace), 0);
        let ace = &*(ace as *const ACCESS_ALLOWED_ACE);
        let sid = (&ace.SidStart as *const u32 as *mut core::ffi::c_void).cast();
        let mut sid_str: *mut u16 = null_mut();
        assert_ne!(ConvertSidToStringSidW(sid, &mut sid_str), 0);
        let mut n = 0;
        while *sid_str.add(n) != 0 {
            n += 1;
        }
        let ace_sid = String::from_utf16_lossy(std::slice::from_raw_parts(sid_str, n));
        LocalFree(sid_str.cast());
        LocalFree(sd);

        assert_eq!(
            ace_sid,
            fontaine_sdk::core::owner_only::current_user_sid().unwrap()
        );
    }
}

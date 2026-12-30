//! The shell a POSIX shell command runs in: the `bash` found at startup, or `sh` when none was.
//! On Windows it is Git Bash's `sh` when Git for Windows is found, and PowerShell when it is not.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::tools::git_bash::{GitBash, Probe, base_path, sh_command};
use crate::tools::powershell::{self, PowerShellSettings};

/// Overrides discovery with the path of the POSIX command shell.
pub const SHELL_OVERRIDE_VAR: &str = "FONTAINE_SHELL_PATH";

/// The POSIX command shell: the `bash` found at startup, or `sh` when none was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PosixShell {
    /// What is spawned: an absolute path when discovered, else `sh` resolved on `PATH`.
    pub program: PathBuf,
    /// How tool descriptions and the docs name it: the program's file stem (`bash`, `sh`).
    pub name: String,
}

impl PosixShell {
    /// The fallback: `sh` on `PATH`.
    pub fn sh() -> PosixShell {
        PosixShell {
            program: PathBuf::from("sh"),
            name: "sh".to_owned(),
        }
    }

    pub fn from_path(path: &Path) -> PosixShell {
        let name = shell_name(path).unwrap_or_else(|| path.to_string_lossy().into_owned());
        PosixShell {
            program: path.to_path_buf(),
            name,
        }
    }
}

impl Default for PosixShell {
    fn default() -> Self {
        PosixShell::sh()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ShellError {
    /// `FONTAINE_SHELL_PATH` names something that is not an executable `bash` or `sh` file.
    BadOverride(PathBuf),
}

impl fmt::Display for ShellError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShellError::BadOverride(path) => write!(
                f,
                "{SHELL_OVERRIDE_VAR} is `{}`, which is not an executable bash or sh file",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ShellError {}

/// The lowercased file stem of `path`, the name a shell must carry to be run as the command
/// shell: the classifier reads bash, so a shell with other expansions could run a command it
/// parsed as literal words.
fn shell_name(path: &Path) -> Option<String> {
    Some(path.file_stem()?.to_string_lossy().to_ascii_lowercase())
}

/// The override when set, otherwise the first executable `bash` in `PATH` as an absolute path,
/// otherwise `sh`. The `PATH` is the startup environment's, never `[env]`.
pub fn discover(probe: &Probe<'_>) -> Result<PosixShell, ShellError> {
    if let Some(value) = (probe.env)(SHELL_OVERRIDE_VAR).filter(|v| !v.is_empty()) {
        let path = PathBuf::from(value);
        let named = matches!(shell_name(&path).as_deref(), Some("bash" | "sh"));
        // A file that is not executable would pass discovery and fail every spawn after it.
        let usable =
            path.has_root() && named && (probe.is_file)(&path) && (probe.is_executable)(&path);
        return match usable {
            true => Ok(PosixShell::from_path(&path)),
            false => Err(ShellError::BadOverride(path)),
        };
    }
    let dirs: Vec<PathBuf> = (probe.env)("PATH")
        // A relative or empty entry means the current directory, which a command could plant.
        .map(|path| {
            std::env::split_paths(&path)
                .filter(|dir| dir.has_root())
                .collect()
        })
        .unwrap_or_default();
    Ok(dirs
        .into_iter()
        .map(|dir| dir.join("bash"))
        .find(|candidate| (probe.is_executable)(candidate))
        .map(|path| PosixShell::from_path(&path))
        .unwrap_or_else(PosixShell::sh))
}

/// How a configured command string is run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandShell {
    /// The POSIX command shell: `bash -c` when one was found, `sh -c` otherwise.
    Posix(PosixShell),
    /// Git Bash's `sh -c`, the command carried in `FONTAINE_SH_COMMAND`, its directories on PATH.
    GitBash(GitBash),
    /// PowerShell with the command `-EncodedCommand`ed (Windows without Git Bash).
    PowerShell(PowerShellSettings),
}

/// What to spawn: the program, its arguments and the environment pairs to set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invocation {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
}

impl CommandShell {
    /// The POSIX shell off Windows, Git Bash when found, else PowerShell when found, else `None`.
    pub fn select(
        windows: bool,
        posix: PosixShell,
        git_bash: Option<GitBash>,
        powershell: Option<PowerShellSettings>,
    ) -> Option<CommandShell> {
        if !windows {
            return Some(CommandShell::Posix(posix));
        }
        git_bash
            .map(CommandShell::GitBash)
            .or_else(|| powershell.map(CommandShell::PowerShell))
    }

    /// Whether this is the PowerShell fallback.
    pub fn is_powershell(&self) -> bool {
        matches!(self, CommandShell::PowerShell(_))
    }

    /// The program, arguments and extra environment for `command`. `set_env` is the user's
    /// `[env]`, which decides the `PATH` Git Bash's directories go in front of.
    pub fn invocation(&self, command: &str, set_env: &[(OsString, OsString)]) -> Invocation {
        match self {
            CommandShell::Posix(posix) => Invocation {
                program: posix.program.clone().into_os_string(),
                args: vec![OsString::from("-c"), OsString::from(command)],
                env: Vec::new(),
            },
            CommandShell::GitBash(git) => {
                let sh = sh_command(command, true);
                let mut env: Vec<(OsString, OsString)> = sh
                    .env
                    .map(|(name, value)| (OsString::from(name), OsString::from(value)))
                    .into_iter()
                    .collect();
                env.push((OsString::from("PATH"), git.path_value(base_path(set_env))));
                Invocation {
                    program: OsString::from("sh"),
                    args: vec![OsString::from("-c"), OsString::from(sh.script)],
                    env,
                }
            }
            CommandShell::PowerShell(settings) => Invocation {
                program: settings.path.clone().into_os_string(),
                args: powershell::launch_args(command),
                env: Vec::new(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use crate::tools::git_bash;

    use super::*;

    fn git() -> GitBash {
        GitBash {
            bin: PathBuf::from("/g/bin"),
            usr_bin: PathBuf::from("/g/usr/bin"),
        }
    }

    fn ps() -> PowerShellSettings {
        PowerShellSettings {
            path: PathBuf::from("pwsh.exe"),
        }
    }

    fn bash() -> PosixShell {
        PosixShell::from_path(Path::new("/usr/bin/bash"))
    }

    #[test]
    fn select_prefers_git_bash_then_powershell_on_windows() {
        assert_eq!(
            CommandShell::select(true, bash(), Some(git()), Some(ps())),
            Some(CommandShell::GitBash(git()))
        );
        assert_eq!(
            CommandShell::select(true, bash(), Some(git()), None),
            Some(CommandShell::GitBash(git()))
        );
        assert_eq!(
            CommandShell::select(true, bash(), None, Some(ps())),
            Some(CommandShell::PowerShell(ps()))
        );
        assert_eq!(CommandShell::select(true, bash(), None, None), None);
    }

    #[test]
    fn select_is_the_posix_shell_off_windows() {
        for (git, powershell) in [(None, None), (Some(git()), Some(ps()))] {
            assert_eq!(
                CommandShell::select(false, bash(), git, powershell),
                Some(CommandShell::Posix(bash()))
            );
        }
        assert_eq!(
            CommandShell::select(false, PosixShell::sh(), None, None),
            Some(CommandShell::Posix(PosixShell::sh()))
        );
    }

    #[test]
    fn the_posix_shell_puts_the_command_on_the_command_line() {
        let run = CommandShell::Posix(bash()).invocation(r"echo '\a'", &[]);
        assert_eq!(run.program, "/usr/bin/bash");
        assert_eq!(run.args, ["-c", r"echo '\a'"]);
        assert!(run.env.is_empty());
    }

    #[test]
    fn git_bash_carries_the_command_in_the_environment_with_its_directories_first() {
        let configured = [(OsString::from("PATH"), OsString::from("/configured"))];
        let run = CommandShell::GitBash(git()).invocation("echo hi", &configured);
        assert_eq!(run.program, "sh");
        assert_eq!(run.args, ["-c", git_bash::RUN_COMMAND_SCRIPT]);
        assert_eq!(
            run.env[0],
            (
                OsString::from(git_bash::COMMAND_VAR),
                OsString::from("echo hi")
            )
        );
        let (name, value) = &run.env[1];
        assert_eq!(name, "PATH");
        let entries: Vec<PathBuf> = std::env::split_paths(value).collect();
        assert_eq!(
            entries,
            [
                PathBuf::from("/g/usr/bin"),
                PathBuf::from("/g/bin"),
                PathBuf::from("/configured")
            ]
        );
    }

    #[test]
    fn powershell_gets_the_interpreter_and_the_encoded_command() {
        let run = CommandShell::PowerShell(ps()).invocation("Get-Date", &[]);
        assert_eq!(run.program, "pwsh.exe");
        assert_eq!(run.args, powershell::launch_args("Get-Date"));
        assert_eq!(run.args[run.args.len() - 2], "-EncodedCommand");
        assert!(run.env.is_empty());
        assert!(CommandShell::PowerShell(ps()).is_powershell());
        assert!(!CommandShell::Posix(bash()).is_powershell());
    }

    #[test]
    fn the_posix_shells_name_is_its_lowercased_file_stem() {
        assert_eq!(PosixShell::sh().name, "sh");
        assert_eq!(PosixShell::sh().program, PathBuf::from("sh"));
        assert_eq!(bash().name, "bash");
        assert_eq!(PosixShell::default(), PosixShell::sh());
        assert_eq!(
            PosixShell::from_path(Path::new("C:/Git/bin/BASH.EXE")).name,
            "bash"
        );
        assert_eq!(PosixShell::from_path(Path::new("/bin/sh")).name, "sh");
    }

    fn discover_in(files: &[&str], env: &[(&str, &str)]) -> Result<PosixShell, ShellError> {
        discover_with(files, files, env)
    }

    fn discover_with(
        files: &[&str],
        executable: &[&str],
        env: &[(&str, &str)],
    ) -> Result<PosixShell, ShellError> {
        let files: HashSet<PathBuf> = files.iter().map(PathBuf::from).collect();
        let executable: HashSet<PathBuf> = executable.iter().map(PathBuf::from).collect();
        let env: Vec<(String, OsString)> = env
            .iter()
            .map(|(k, v)| (k.to_string(), OsString::from(v)))
            .collect();
        let lookup = move |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
        let is_file = |path: &Path| files.contains(path);
        let is_executable = |path: &Path| executable.contains(path);
        discover(&Probe {
            env: &lookup,
            is_file: &is_file,
            is_executable: &is_executable,
            read_file: &|_| None,
        })
    }

    #[test]
    fn the_override_wins_and_must_name_a_bash_or_sh_file() {
        let found = discover_in(
            &["/x/bin/bash", "/usr/bin/bash"],
            &[(SHELL_OVERRIDE_VAR, "/x/bin/bash"), ("PATH", "/usr/bin")],
        );
        assert_eq!(found, Ok(PosixShell::from_path(Path::new("/x/bin/bash"))));
        let sh = discover_in(
            &["/x/bin/sh"],
            &[(SHELL_OVERRIDE_VAR, "/x/bin/sh"), ("PATH", "/usr/bin")],
        );
        assert_eq!(sh, Ok(PosixShell::from_path(Path::new("/x/bin/sh"))));
    }

    #[test]
    fn a_bad_override_is_an_error() {
        for (files, value) in [
            (&[][..], "/nonexistent"),
            (&["/x/bin/zsh"][..], "/x/bin/zsh"),
            (&["/x/bin/dash"][..], "/x/bin/dash"),
            (&["bin/bash"][..], "bin/bash"),
            (&["bash"][..], "bash"),
        ] {
            let bad = discover_in(files, &[(SHELL_OVERRIDE_VAR, value), ("PATH", "/x/bin")]);
            assert_eq!(
                bad,
                Err(ShellError::BadOverride(PathBuf::from(value))),
                "{value}"
            );
            assert!(bad.unwrap_err().to_string().contains(SHELL_OVERRIDE_VAR));
        }
        let not_executable = discover_with(
            &["/x/bin/bash"],
            &[],
            &[(SHELL_OVERRIDE_VAR, "/x/bin/bash"), ("PATH", "/x/bin")],
        );
        assert_eq!(
            not_executable,
            Err(ShellError::BadOverride(PathBuf::from("/x/bin/bash")))
        );
    }

    #[test]
    fn bash_is_found_on_the_path_as_an_absolute_path() {
        let path = std::env::join_paths(["/elsewhere", "/usr/bin"]).unwrap();
        let found = discover_in(&["/usr/bin/bash"], &[("PATH", path.to_str().unwrap())]);
        assert_eq!(found, Ok(PosixShell::from_path(Path::new("/usr/bin/bash"))));
    }

    #[test]
    fn relative_and_empty_path_entries_are_skipped() {
        let path = std::env::join_paths(["", ".", "bin", "/usr/bin"]).unwrap();
        let found = discover_in(
            &["bash", "./bash", "bin/bash", "/usr/bin/bash"],
            &[("PATH", path.to_str().unwrap())],
        );
        assert_eq!(found, Ok(PosixShell::from_path(Path::new("/usr/bin/bash"))));
    }

    #[test]
    fn a_non_executable_bash_on_the_path_is_skipped() {
        let path = std::env::join_paths(["/noexec", "/usr/bin"]).unwrap();
        let found = discover_with(
            &["/noexec/bash", "/usr/bin/bash"],
            &["/usr/bin/bash"],
            &[("PATH", path.to_str().unwrap())],
        );
        assert_eq!(found, Ok(PosixShell::from_path(Path::new("/usr/bin/bash"))));
        let only_sh = discover_with(&["/noexec/bash"], &[], &[("PATH", "/noexec")]);
        assert_eq!(only_sh, Ok(PosixShell::sh()));
    }

    #[test]
    fn a_path_without_bash_is_sh() {
        let found = discover_in(&["/usr/bin/zsh"], &[("PATH", "/usr/bin")]);
        assert_eq!(found, Ok(PosixShell::sh()));
        assert_eq!(discover_in(&[], &[]), Ok(PosixShell::sh()));
    }
}

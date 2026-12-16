use std::path::Path;

/// The repository enclosing `dir`, opened isolated (only the repository's own config) and strict
/// (a config with an invalid value is an error). Isolation keeps attacker-controlled global,
/// system and include config out; strictness makes a malformed config "cannot vouch", never
/// "empty".
pub(crate) fn discover_isolated(dir: &Path) -> Result<gix::Repository, gix::Error> {
    let options = gix::open::Options::isolated().strict_config(true);
    gix::discover_opts(dir, gix::discover::upwards::Options::default(), options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init(dir: &Path) {
        gix::init(dir).expect("init a repository");
    }

    fn append_config(dir: &Path, text: &str) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(dir.join(".git/config"))
            .expect("open config");
        file.write_all(text.as_bytes()).expect("write config");
    }

    #[test]
    fn included_config_is_not_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        init(dir.path());
        std::fs::write(
            dir.path().join("extra.cfg"),
            "[core]\n\thooksPath = /elsewhere\n",
        )
        .expect("write include");
        // Forward slashes: git config treats a backslash as an escape, which breaks Windows paths.
        let include = dir
            .path()
            .join("extra.cfg")
            .display()
            .to_string()
            .replace('\\', "/");
        append_config(dir.path(), &format!("[include]\n\tpath = {include}\n"));
        let repo = discover_isolated(dir.path()).expect("discover");
        let snapshot = repo.config_snapshot();
        assert!(
            snapshot
                .trusted_path("core.hooksPath")
                .expect("read")
                .is_none()
        );
    }

    #[test]
    fn an_invalid_config_value_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        init(dir.path());
        append_config(dir.path(), "[core]\n\tbare = notabool\n");
        assert!(discover_isolated(dir.path()).is_err());
    }
}

//! Filesystem helpers.

use std::path::Path;

/// Writes `contents` to `path`, creating missing parent directories. Panics on error.
pub fn write(path: &Path, contents: impl AsRef<[u8]>) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .unwrap_or_else(|e| panic!("cannot create {}: {e}", parent.display()));
    }
    std::fs::write(path, contents)
        .unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
}

#[cfg(test)]
mod tests {
    #[test]
    fn write_creates_missing_parents() {
        let dir = std::env::temp_dir().join(format!("testkit-fs-{}", std::process::id()));
        let file = dir.join("a/b/c.txt");
        super::write(&file, "hello");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

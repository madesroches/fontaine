//! File helpers for the device key. The crate does no file I/O of its own: these act only on a
//! path a caller hands them.

use std::io::{self, Write};
use std::path::Path;

use crate::paired::fresh_key;

/// Written whole to a sibling file and renamed into place, so a reader or a crash never sees a
/// partial file.
///
/// The sibling is owner-only (0600) from the moment it exists on Unix only; on Windows it gets the
/// directory's default access. A caller that needs a Windows ACL passes its own writer to
/// [`device_key_at`] instead.
pub fn write_atomic_owner_only(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().expect("a store path has a parent");
    std::fs::create_dir_all(parent)?;
    let temp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written.and_then(|()| std::fs::rename(&temp, path)) {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    Ok(())
}

/// The device key in `path`. A fresh one is created through `write` only when the file does not
/// exist; a file of the wrong length is `InvalidData`, never a new identity, and any other read
/// error is returned as it is.
pub fn device_key_at(
    path: &Path,
    write: impl FnOnce(&Path, &[u8]) -> io::Result<()>,
) -> io::Result<[u8; 32]> {
    match std::fs::read(path) {
        Ok(bytes) => bytes.try_into().map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "the key file is not 32 bytes")
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let key = fresh_key();
            write(path, &key)?;
            Ok(key)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refuse(_: &Path, _: &[u8]) -> io::Result<()> {
        panic!("the writer must not be called");
    }

    #[test]
    fn a_missing_key_is_created_through_the_writer_and_then_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k");
        let first = device_key_at(&path, write_atomic_owner_only).unwrap();
        assert_eq!(device_key_at(&path, refuse).unwrap(), first);
        assert_ne!(first, [0; 32]);
    }

    #[test]
    fn an_existing_key_never_calls_the_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k");
        std::fs::write(&path, [7u8; 32]).unwrap();
        assert_eq!(device_key_at(&path, refuse).unwrap(), [7; 32]);
    }

    #[test]
    fn a_key_of_the_wrong_length_is_invalid_data_and_the_writer_stays_idle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k");
        std::fs::write(&path, b"short").unwrap();
        let error = device_key_at(&path, refuse).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_read_error_other_than_not_found_is_returned_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        // A directory where the key should be: reading it fails, and it is not `NotFound`.
        let error = device_key_at(dir.path(), refuse).unwrap_err();
        assert_ne!(error.kind(), io::ErrorKind::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn the_written_key_is_owner_only_and_leaves_no_temp_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k.key");
        device_key_at(&path, write_atomic_owner_only).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!dir.path().join("k.tmp").exists());
    }
}

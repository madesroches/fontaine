//! The files remote control keeps under the user-scope data directory: the host's project
//! bindings and the device key `fontaine attach` dials with. Project scope never reads or writes
//! either of them.

use std::io;
use std::path::{Path, PathBuf};

use fontaine_remote::{ClientStore, HostBindings, StoredBinding, fresh_key};
use fontaine_sdk::core::{file_lock, owner_only};

const DEVICE_KEY: &str = "attach_device.key";
const BINDINGS: &str = "remote_bindings.json";

pub struct FileStore {
    dir: PathBuf,
}

fn invalid(what: &str, source: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, StoreError::new(what, source))
}

#[derive(Debug)]
struct StoreError {
    what: String,
    source: Box<dyn std::error::Error + Send + Sync>,
}

impl StoreError {
    fn new(what: &str, source: impl std::error::Error + Send + Sync + 'static) -> StoreError {
        StoreError {
            what: what.to_string(),
            source: Box::new(source),
        }
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.what)
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

/// The data directory, created owner-only when it does not exist yet.
pub(crate) fn ensure_dir(path: &Path) -> io::Result<()> {
    match owner_only::create_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

/// Reads a key file, creating it with a fresh random key when it does not exist. The file is
/// owner-only from the moment it exists.
fn key_at(path: &Path) -> io::Result<[u8; 32]> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }
    let read = |path: &Path| -> io::Result<[u8; 32]> {
        let bytes = std::fs::read(path)?;
        bytes
            .try_into()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the key file is not 32 bytes"))
    };
    // Written whole and renamed into place, so a reader or a crash never sees a partial key.
    if path.exists() {
        return read(path);
    }
    let key = fresh_key();
    owner_only::write_atomic(path, &key)?;
    Ok(key)
}

fn read_text(path: &Path) -> io::Result<Option<String>> {
    match file_lock::read_shared(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl FileStore {
    pub fn new(data_dir: &Path) -> FileStore {
        FileStore {
            dir: data_dir.to_path_buf(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl ClientStore for FileStore {
    fn device_key(&self) -> io::Result<[u8; 32]> {
        key_at(&self.path(DEVICE_KEY))
    }
}

impl FileStore {
    pub fn bindings(&self) -> io::Result<HostBindings> {
        match read_text(&self.path(BINDINGS))? {
            Some(text) => HostBindings::parse(&text).map_err(|e| invalid(BINDINGS, e)),
            None => Ok(HostBindings::default()),
        }
    }

    /// Reads, changes and writes the project bindings as one step other processes cannot
    /// interleave with. A file that cannot be read is an error, never an empty list.
    pub fn update_bindings(&self, change: &mut dyn FnMut(&mut HostBindings)) -> io::Result<()> {
        let path = self.path(BINDINGS);
        ensure_dir(&self.dir)?;
        let _lock = file_lock::lock(&path)?;
        // Read without the shared lock: the exclusive one is already ours.
        let mut list = match std::fs::read_to_string(&path) {
            Ok(text) => HostBindings::parse(&text).map_err(|e| invalid(BINDINGS, e))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => HostBindings::default(),
            Err(e) => return Err(e),
        };
        change(&mut list);
        owner_only::write_atomic(&path, list.to_text().as_bytes())
    }

    /// The binding for exactly this canonical project path.
    pub fn binding_for(&self, project: &str) -> io::Result<Option<StoredBinding>> {
        Ok(self.bindings()?.for_project(project).cloned())
    }
}

#[cfg(test)]
mod tests {
    use fontaine_remote::{BindingId, BindingScope, HostBinding, SecretKey};

    use super::*;

    fn entry(project: &str, seed: u8) -> StoredBinding {
        let binding = HostBinding {
            id: BindingId([seed; 16]),
            controller: SecretKey::from_bytes(&[seed; 32]).public(),
            controller_label: "Pixel".into(),
            signing_key: SecretKey::from_bytes(&[seed.wrapping_add(1); 32]),
            scope: BindingScope::Project,
            created_at: 1,
        };
        StoredBinding::new(project, &binding)
    }

    #[test]
    fn the_device_key_is_created_once_owner_only_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path());
        let first = store.device_key().unwrap();
        assert_eq!(store.device_key().unwrap(), first);
        assert_eq!(
            std::fs::read(dir.path().join(DEVICE_KEY)).unwrap().len(),
            32
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(DEVICE_KEY))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "the key is owner-only");
        }
    }

    #[test]
    fn bindings_round_trip_through_an_owner_only_file_and_replace_by_project() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path());
        assert!(store.bindings().unwrap().bindings.is_empty());
        store
            .update_bindings(&mut |list| list.replace(entry("/a", 1)))
            .unwrap();
        store
            .update_bindings(&mut |list| list.replace(entry("/b", 2)))
            .unwrap();
        store
            .update_bindings(&mut |list| list.replace(entry("/a", 3)))
            .unwrap();
        // A second store over the same directory, as another process would be.
        let list = FileStore::new(dir.path()).bindings().unwrap();
        assert_eq!(list.bindings.len(), 2);
        assert_eq!(
            store.binding_for("/a").unwrap().unwrap().id,
            BindingId([3; 16])
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(BINDINGS))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "the bindings are owner-only");
        }
    }

    #[test]
    fn only_the_exact_project_path_has_a_binding() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path());
        store
            .update_bindings(&mut |list| list.replace(entry("/work/repo", 1)))
            .unwrap();
        assert!(store.binding_for("/work/repo").unwrap().is_some());
        assert!(store.binding_for("/work/repo/src").unwrap().is_none());
        assert!(store.binding_for("/work/repo-wt").unwrap().is_none());
        assert!(store.binding_for("/work").unwrap().is_none());
    }

    #[test]
    fn a_corrupt_or_newer_file_is_an_error_not_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path());
        std::fs::write(dir.path().join(BINDINGS), "{not json").unwrap();
        assert!(store.bindings().is_err());
        assert!(store.update_bindings(&mut |_| {}).is_err());
        std::fs::write(dir.path().join(BINDINGS), r#"{"version":9}"#).unwrap();
        assert!(store.bindings().is_err());
    }
}

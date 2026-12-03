//! `ClientStore` over a directory the activity hands in (the app's private files directory). The
//! device key is the device's identity to every host it paired with, so it is created owner-only
//! and replaced only atomically.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use fontaine_remote::{AttachHosts, ClientStore, fresh_key};
use serde::{Deserialize, Serialize};

use crate::zoom::clamp_text_scale;

const DEVICE_KEY: &str = "attach_device.key";
const HOSTS: &str = "attach_hosts.json";
const UI_SETTINGS: &str = "ui_settings.json";

/// Display preferences; `#[serde(default)]` lets later settings join the file.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct UiSettings {
    text_scale: Option<f32>,
}

pub struct DirStore {
    dir: PathBuf,
    /// One process owns the directory, so a lock in memory is what keeps two updates from
    /// interleaving.
    hosts_lock: Mutex<()>,
}

impl DirStore {
    pub fn new(dir: &Path) -> DirStore {
        DirStore {
            dir: dir.to_path_buf(),
            hosts_lock: Mutex::new(()),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// The transcript text scale, clamped; the default when none was saved. A corrupt file is
    /// `InvalidData`, which the caller treats as the default: a bad display setting must not keep
    /// the app from starting.
    pub fn text_scale(&self) -> io::Result<f32> {
        let settings = match std::fs::read_to_string(self.path(UI_SETTINGS)) {
            Ok(text) => serde_json::from_str::<UiSettings>(&text).map_err(invalid)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => UiSettings::default(),
            Err(e) => return Err(e),
        };
        Ok(clamp_text_scale(
            settings
                .text_scale
                .unwrap_or(crate::zoom::DEFAULT_TEXT_SCALE),
        ))
    }

    /// Saves the text scale rounded to two decimals.
    pub fn set_text_scale(&self, scale: f32) -> io::Result<()> {
        let settings = UiSettings {
            text_scale: Some((clamp_text_scale(scale) * 100.0).round() / 100.0),
        };
        let text = serde_json::to_string(&settings).map_err(invalid)?;
        write_atomic(&self.path(UI_SETTINGS), text.as_bytes())
    }
}

fn invalid(source: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, source)
}

/// Written whole to a sibling file and renamed into place, so a reader or a crash never sees a
/// partial file; the sibling is owner-only from the moment it exists.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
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

impl ClientStore for DirStore {
    fn device_key(&self) -> io::Result<[u8; 32]> {
        let path = self.path(DEVICE_KEY);
        match std::fs::read(&path) {
            Ok(bytes) => bytes.try_into().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "the key file is not 32 bytes")
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let key = fresh_key();
                write_atomic(&path, &key)?;
                Ok(key)
            }
            Err(e) => Err(e),
        }
    }

    fn hosts(&self) -> io::Result<AttachHosts> {
        match std::fs::read_to_string(self.path(HOSTS)) {
            Ok(text) => AttachHosts::parse(&text).map_err(invalid),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(AttachHosts::default()),
            Err(e) => Err(e),
        }
    }

    fn update_hosts(&self, change: &mut dyn FnMut(&mut AttachHosts)) -> io::Result<()> {
        let _guard = self
            .hosts_lock
            .lock()
            .expect("the hosts lock guards a durable record and is poisoned");
        let mut hosts = self.hosts()?;
        change(&mut hosts);
        write_atomic(&self.path(HOSTS), hosts.to_text().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use fontaine_remote::{EndpointAddr, SecretKey, StoredHost};

    use super::*;

    fn host(seed: u8, label: &str) -> StoredHost {
        let node = SecretKey::from_bytes(&[seed; 32]).public();
        StoredHost {
            node: node.to_string(),
            label: label.into(),
            addr: EndpointAddr::new(node),
            session: None,
        }
    }

    #[test]
    fn the_device_key_is_stable_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let first = DirStore::new(dir.path()).device_key().unwrap();
        let again = DirStore::new(dir.path()).device_key().unwrap();
        assert_eq!(first, again);
        assert_ne!(first, [0; 32]);
    }

    #[cfg(unix)]
    #[test]
    fn the_device_key_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        DirStore::new(dir.path()).device_key().unwrap();
        let mode = std::fs::metadata(dir.path().join(DEVICE_KEY))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!dir.path().join("attach_device.tmp").exists());
    }

    #[test]
    fn a_key_file_of_the_wrong_length_is_an_error_not_a_new_identity() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(DEVICE_KEY), b"short").unwrap();
        let error = DirStore::new(dir.path()).device_key().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn the_hosts_file_round_trips_and_updates_replace_by_node() {
        let dir = tempfile::tempdir().unwrap();
        let store = DirStore::new(dir.path());
        assert!(store.hosts().unwrap().hosts.is_empty());
        store
            .update_hosts(&mut |h| h.upsert(host(1, "work")))
            .unwrap();
        store
            .update_hosts(&mut |h| h.upsert(host(2, "home")))
            .unwrap();
        store
            .update_hosts(&mut |h| h.upsert(host(1, "office")))
            .unwrap();
        let back = DirStore::new(dir.path()).hosts().unwrap();
        let labels: Vec<_> = back.hosts.iter().map(|h| h.label.as_str()).collect();
        assert_eq!(labels, ["office", "home"]);
    }

    #[test]
    fn a_missing_settings_file_reads_the_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(DirStore::new(dir.path()).text_scale().unwrap(), 1.0);
    }

    #[test]
    fn the_text_scale_round_trips_rounded_to_two_decimals() {
        let dir = tempfile::tempdir().unwrap();
        DirStore::new(dir.path()).set_text_scale(1.2345).unwrap();
        assert_eq!(DirStore::new(dir.path()).text_scale().unwrap(), 1.23);
        let text = std::fs::read_to_string(dir.path().join(UI_SETTINGS)).unwrap();
        assert_eq!(text, r#"{"text_scale":1.23}"#);
    }

    #[test]
    fn an_out_of_range_stored_scale_reads_clamped() {
        let dir = tempfile::tempdir().unwrap();
        let store = DirStore::new(dir.path());
        std::fs::write(dir.path().join(UI_SETTINGS), r#"{"text_scale": 40}"#).unwrap();
        assert_eq!(store.text_scale().unwrap(), 2.5);
        std::fs::write(dir.path().join(UI_SETTINGS), r#"{"text_scale": 0.01}"#).unwrap();
        assert_eq!(store.text_scale().unwrap(), 0.6);
        std::fs::write(dir.path().join(UI_SETTINGS), "{}").unwrap();
        assert_eq!(store.text_scale().unwrap(), 1.0);
    }

    #[test]
    fn a_corrupt_settings_file_is_invalid_data() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(UI_SETTINGS), "{").unwrap();
        let error = DirStore::new(dir.path()).text_scale().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_corrupt_hosts_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(HOSTS), "{").unwrap();
        let error = DirStore::new(dir.path()).hosts().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}

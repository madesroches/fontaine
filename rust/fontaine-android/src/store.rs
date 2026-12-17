//! `ControllerStore` over a directory the activity hands in (the app's private files directory).
//! The device key is the app's permanent node id, which every session dials, so it is created
//! owner-only and replaced only atomically. The bindings hold public keys only.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use fontaine_remote::{ClientStore, ControllerBindings, ControllerStore, fresh_key};
use serde::{Deserialize, Serialize};

use crate::zoom::clamp_text_scale;

const DEVICE_KEY: &str = "attach_device.key";
const BINDINGS: &str = "controller_bindings.json";
const UI_SETTINGS: &str = "ui_settings.json";

/// Display preferences; `#[serde(default)]` lets later settings join the file.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct UiSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    text_scale: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wrap: Option<bool>,
}

pub struct DirStore {
    dir: PathBuf,
    /// One process owns the directory, so a lock in memory is what keeps two updates from
    /// interleaving.
    bindings_lock: Mutex<()>,
}

impl DirStore {
    pub fn new(dir: &Path) -> DirStore {
        DirStore {
            dir: dir.to_path_buf(),
            bindings_lock: Mutex::new(()),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// The transcript text scale, clamped; the default when none was saved. A corrupt file is
    /// `InvalidData`, which the caller treats as the default: a bad display setting must not keep
    /// the app from starting.
    pub fn text_scale(&self) -> io::Result<f32> {
        Ok(clamp_text_scale(
            self.settings()?
                .text_scale
                .unwrap_or(crate::zoom::DEFAULT_TEXT_SCALE),
        ))
    }

    /// Saves the text scale rounded to two decimals.
    pub fn set_text_scale(&self, scale: f32) -> io::Result<()> {
        let scale = (clamp_text_scale(scale) * 100.0).round() / 100.0;
        self.update_settings(|settings| settings.text_scale = Some(scale))
    }

    /// Whether transcript lines wrap; off when none was saved. A corrupt file is `InvalidData`,
    /// which the caller treats as the default.
    pub fn wrap(&self) -> io::Result<bool> {
        Ok(self.settings()?.wrap.unwrap_or(false))
    }

    pub fn set_wrap(&self, wrap: bool) -> io::Result<()> {
        self.update_settings(|settings| settings.wrap = Some(wrap))
    }

    /// A missing file is the default; a corrupt one is `InvalidData`.
    fn settings(&self) -> io::Result<UiSettings> {
        match std::fs::read_to_string(self.path(UI_SETTINGS)) {
            Ok(text) => serde_json::from_str(&text).map_err(invalid),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(UiSettings::default()),
            Err(e) => Err(e),
        }
    }

    /// Read-modify-write, so each setter keeps the others. Only the UI thread writes the file. A
    /// corrupt file starts from the default, so the next change repairs it.
    fn update_settings(&self, change: impl FnOnce(&mut UiSettings)) -> io::Result<()> {
        let mut settings = match self.settings() {
            Ok(settings) => settings,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => UiSettings::default(),
            Err(e) => return Err(e),
        };
        change(&mut settings);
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
}

impl ControllerStore for DirStore {
    fn bindings(&self) -> io::Result<ControllerBindings> {
        match std::fs::read_to_string(self.path(BINDINGS)) {
            Ok(text) => ControllerBindings::parse(&text).map_err(invalid),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(ControllerBindings::default()),
            Err(e) => Err(e),
        }
    }

    fn update_bindings(&self, change: &mut dyn FnMut(&mut ControllerBindings)) -> io::Result<()> {
        let _guard = self
            .bindings_lock
            .lock()
            .expect("the bindings lock guards a durable record and is poisoned");
        let mut bindings = self.bindings()?;
        change(&mut bindings);
        write_atomic(&self.path(BINDINGS), bindings.to_text().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use fontaine_remote::{BindingId, BindingScope, ControllerBinding, SecretKey};

    use super::*;

    fn binding(seed: u8, project_path: &str) -> ControllerBinding {
        ControllerBinding {
            id: BindingId([seed; 16]),
            public_key: SecretKey::from_bytes(&[seed; 32]).public(),
            host_label: "box".into(),
            project: "proj".into(),
            project_path: project_path.into(),
            scope: BindingScope::Project,
            created_at: 1,
            last_seen: 1,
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
    fn the_bindings_round_trip_through_an_owner_only_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = DirStore::new(dir.path());
        assert!(store.bindings().unwrap().bindings.is_empty());
        store
            .update_bindings(&mut |list| list.upsert(binding(1, "/a")))
            .unwrap();
        store
            .update_bindings(&mut |list| list.upsert(binding(2, "/b")))
            .unwrap();
        // The same project from the same host replaces the earlier binding.
        store
            .update_bindings(&mut |list| list.upsert(binding(3, "/a")))
            .unwrap();
        let back = DirStore::new(dir.path()).bindings().unwrap();
        let ids: Vec<_> = back.bindings.iter().map(|b| b.id).collect();
        assert_eq!(ids, [BindingId([2; 16]), BindingId([3; 16])]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(BINDINGS))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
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
    fn wrap_is_off_when_unset() {
        let dir = tempfile::tempdir().unwrap();
        let store = DirStore::new(dir.path());
        assert!(!store.wrap().unwrap());
        std::fs::write(dir.path().join(UI_SETTINGS), r#"{"text_scale":1.5}"#).unwrap();
        assert!(!store.wrap().unwrap());
    }

    #[test]
    fn wrap_round_trips_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        DirStore::new(dir.path()).set_wrap(true).unwrap();
        assert!(DirStore::new(dir.path()).wrap().unwrap());
        DirStore::new(dir.path()).set_wrap(false).unwrap();
        assert!(!DirStore::new(dir.path()).wrap().unwrap());
    }

    #[test]
    fn each_setting_keeps_the_other() {
        let dir = tempfile::tempdir().unwrap();
        let store = DirStore::new(dir.path());
        store.set_wrap(true).unwrap();
        store.set_text_scale(1.5).unwrap();
        assert!(store.wrap().unwrap());
        assert_eq!(store.text_scale().unwrap(), 1.5);
        let other = tempfile::tempdir().unwrap();
        let store = DirStore::new(other.path());
        store.set_text_scale(1.5).unwrap();
        store.set_wrap(true).unwrap();
        assert_eq!(store.text_scale().unwrap(), 1.5);
    }

    #[test]
    fn a_corrupt_file_is_invalid_data_for_wrap_and_repaired_by_set_wrap() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(UI_SETTINGS), "{").unwrap();
        let store = DirStore::new(dir.path());
        assert_eq!(store.wrap().unwrap_err().kind(), io::ErrorKind::InvalidData);
        store.set_wrap(true).unwrap();
        assert!(store.wrap().unwrap());
    }

    #[test]
    fn a_corrupt_bindings_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(BINDINGS), "{").unwrap();
        let error = DirStore::new(dir.path()).bindings().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}

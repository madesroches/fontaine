//! The data the host and the client persist, and the store traits that carry it. This crate does
//! no file I/O of its own: the caller reads and writes through these traits.

use std::collections::HashMap;
use std::sync::Mutex;

use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};

use crate::protocol::{SessionIdentity, sanitize_label, short_node};

pub const PAIRED_VERSION: u32 = 1;

fn current_version() -> u32 {
    PAIRED_VERSION
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PairedDevice {
    /// The device's iroh node id.
    pub node: String,
    /// What the device called itself when it paired; display only.
    pub label: String,
    /// Unix seconds.
    pub paired_at: u64,
    pub last_seen: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PairedDevices {
    #[serde(default = "current_version")]
    pub version: u32,
    #[serde(default)]
    pub devices: Vec<PairedDevice>,
}

impl Default for PairedDevices {
    fn default() -> PairedDevices {
        PairedDevices {
            version: PAIRED_VERSION,
            devices: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub enum ParseError {
    Json(serde_json::Error),
    /// Written by a newer build than this one.
    Version(u32),
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::Json(_) => f.write_str("the file is not valid JSON of the expected shape"),
            ParseError::Version(v) => write!(
                f,
                "the file is version {v}; this build reads version {PAIRED_VERSION}"
            ),
        }
    }
}

impl std::error::Error for ParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ParseError::Json(e) => Some(e),
            ParseError::Version(_) => None,
        }
    }
}

/// Why a revoke or a host lookup named no single entry.
#[derive(Debug, PartialEq, Eq)]
pub enum SelectorError {
    NoMatch,
    Ambiguous(usize),
}

impl std::fmt::Display for SelectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SelectorError::NoMatch => f.write_str("nothing matches"),
            SelectorError::Ambiguous(n) => {
                write!(f, "{n} entries match; use more of the node id")
            }
        }
    }
}

impl std::error::Error for SelectorError {}

/// The entries `selector` names: a node-id prefix (at least 4 characters) or an exact label.
fn select<'a, T>(
    entries: &'a [T],
    selector: &str,
    node: impl Fn(&T) -> &str,
    label: impl Fn(&T) -> &str,
) -> Vec<&'a T> {
    let selector = selector.trim();
    if selector.is_empty() {
        return Vec::new();
    }
    entries
        .iter()
        .filter(|entry| {
            node(entry) == selector
                || (selector.len() >= 4 && node(entry).starts_with(selector))
                || label(entry) == selector
        })
        .collect()
}

impl PairedDevices {
    pub fn parse(text: &str) -> Result<PairedDevices, ParseError> {
        let devices: PairedDevices = serde_json::from_str(text).map_err(ParseError::Json)?;
        if devices.version > PAIRED_VERSION {
            return Err(ParseError::Version(devices.version));
        }
        Ok(devices)
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).expect("paired devices serialize")
    }

    pub fn contains(&self, node: &str) -> bool {
        self.devices.iter().any(|d| d.node == node)
    }

    /// Adds the device, or refreshes the label of one already paired.
    pub fn upsert(&mut self, device: PairedDevice) {
        match self.devices.iter_mut().find(|d| d.node == device.node) {
            Some(existing) => {
                existing.label = device.label;
                existing.last_seen = device.last_seen;
            }
            None => self.devices.push(device),
        }
    }

    /// How the host refers to a device: its sanitized label; `label · short` when another paired
    /// device has the same sanitized label; the short node id when the device is not paired or its
    /// label sanitizes to nothing.
    pub fn display_name(&self, node: &str) -> String {
        let Some(device) = self.devices.iter().find(|d| d.node == node) else {
            return short_node(node);
        };
        // Re-sanitized: the file is user-editable, so a stored label has not necessarily passed
        // the handshake's cleaning.
        let label = sanitize_label(&device.label);
        if label.is_empty() {
            return short_node(node);
        }
        let shared = self
            .devices
            .iter()
            .any(|d| d.node != node && sanitize_label(&d.label) == label);
        if shared {
            format!("{label} · {}", short_node(node))
        } else {
            label
        }
    }

    pub fn touch(&mut self, node: &str, now: u64) {
        if let Some(device) = self.devices.iter_mut().find(|d| d.node == node) {
            device.last_seen = now;
        }
    }

    pub fn find(&self, selector: &str) -> Result<&PairedDevice, SelectorError> {
        let found = select(&self.devices, selector, |d| &d.node, |d| &d.label);
        match found.as_slice() {
            [] => Err(SelectorError::NoMatch),
            [one] => Ok(one),
            many => Err(SelectorError::Ambiguous(many.len())),
        }
    }

    /// Removes the one device `selector` names and returns it.
    pub fn revoke(&mut self, selector: &str) -> Result<PairedDevice, SelectorError> {
        let node = self.find(selector)?.node.clone();
        let at = self
            .devices
            .iter()
            .position(|d| d.node == node)
            .expect("the device was just found");
        Ok(self.devices.remove(at))
    }
}

/// Host-side persistence: the endpoint key and the paired list.
pub trait DeviceStore: Send + Sync {
    /// The persistent endpoint secret key, created on first use.
    fn host_key(&self) -> std::io::Result<[u8; 32]>;

    fn devices(&self) -> std::io::Result<PairedDevices>;

    /// Reads, changes and writes the list as one step other processes cannot interleave with.
    fn update(&self, change: &mut dyn FnMut(&mut PairedDevices)) -> std::io::Result<()>;
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredHost {
    pub node: String,
    pub label: String,
    /// The addresses it was last reached at.
    pub addr: EndpointAddr,
    /// What the host last said about its session; the device names the host by it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionIdentity>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AttachHosts {
    #[serde(default = "current_version")]
    pub version: u32,
    #[serde(default)]
    pub hosts: Vec<StoredHost>,
}

impl Default for AttachHosts {
    fn default() -> AttachHosts {
        AttachHosts {
            version: PAIRED_VERSION,
            hosts: Vec::new(),
        }
    }
}

impl AttachHosts {
    pub fn parse(text: &str) -> Result<AttachHosts, ParseError> {
        let hosts: AttachHosts = serde_json::from_str(text).map_err(ParseError::Json)?;
        if hosts.version > PAIRED_VERSION {
            return Err(ParseError::Version(hosts.version));
        }
        Ok(hosts)
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).expect("attach hosts serialize")
    }

    pub fn upsert(&mut self, host: StoredHost) {
        match self.hosts.iter_mut().find(|h| h.node == host.node) {
            Some(existing) => *existing = host,
            None => self.hosts.push(host),
        }
    }

    /// Upserts a host reached again, keeping the stored session (and, with `keep_label`, the
    /// stored label) so a resume or a re-pair does not wipe what the device already knows.
    pub fn remember(&mut self, mut host: StoredHost, keep_label: bool) {
        if let Some(existing) = self.hosts.iter().find(|h| h.node == host.node) {
            if keep_label {
                host.label = existing.label.clone();
            }
            if host.session.is_none() {
                host.session = existing.session.clone();
            }
        }
        self.upsert(host);
    }

    /// Stores what `node` said about its session; whether anything changed.
    pub fn set_session(&mut self, node: &str, session: SessionIdentity) -> bool {
        match self.hosts.iter_mut().find(|h| h.node == node) {
            Some(host) if host.session.as_ref() != Some(&session) => {
                host.session = Some(session);
                true
            }
            _ => false,
        }
    }

    pub fn find(&self, selector: &str) -> Result<&StoredHost, SelectorError> {
        let found = select(&self.hosts, selector, |h| &h.node, |h| &h.label);
        match found.as_slice() {
            [] => Err(SelectorError::NoMatch),
            [one] => Ok(one),
            many => Err(SelectorError::Ambiguous(many.len())),
        }
    }
}

const DESCRIPTOR_CHARS: usize = 24;

/// The last non-empty component of a path of either flavour, or the whole path (`/`, `C:\`).
fn folder_of(root: &str) -> &str {
    root.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .filter(|part| !part.ends_with(':'))
        .unwrap_or(root)
}

fn cut(text: String) -> String {
    if text.chars().count() <= DESCRIPTOR_CHARS {
        return text;
    }
    let mut cut: String = text.chars().take(DESCRIPTOR_CHARS - 1).collect();
    cut.push('…');
    cut
}

fn base_name(host: &StoredHost) -> String {
    let from_session = host.session.as_ref().map(|s| {
        let computer = sanitize_label(&s.computer);
        let folder = sanitize_label(folder_of(&s.root));
        match (computer.is_empty(), folder.is_empty()) {
            (false, false) => format!("{computer} · {folder}"),
            (false, true) => computer,
            (true, _) => folder,
        }
    });
    match from_session {
        Some(base) if !base.is_empty() => base,
        _ => {
            let label = sanitize_label(&host.label);
            if label.is_empty() {
                short_node(&host.node)
            } else {
                label
            }
        }
    }
}

fn descriptor(host: &StoredHost) -> Option<String> {
    let session = host.session.as_ref()?;
    [&session.name, &session.task]
        .into_iter()
        .flatten()
        .map(|text| sanitize_label(text))
        .find(|text| !text.is_empty())
        .map(cut)
}

/// A name per stored host, in list order, unique across the list: `computer · folder`, with the
/// session name or task added when two hosts would read the same, and `#n` when even that does
/// not tell them apart.
pub fn friendly_names(hosts: &[StoredHost]) -> Vec<String> {
    let bases: Vec<String> = hosts.iter().map(base_name).collect();
    let mut names: Vec<String> = hosts
        .iter()
        .zip(&bases)
        .map(|(host, base)| {
            let shared = bases.iter().filter(|b| *b == base).count() > 1;
            match shared.then(|| descriptor(host)).flatten() {
                Some(descriptor) => format!("{base} · {descriptor}"),
                None => base.clone(),
            }
        })
        .collect();
    let settled = names.clone();
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for (name, settled_name) in names.iter_mut().zip(&settled) {
        if settled.iter().filter(|s| *s == settled_name).count() > 1 {
            let n = seen.entry(settled_name).or_insert(0);
            *n += 1;
            *name = format!("{settled_name} #{n}");
        }
    }
    names
}

/// Client-side persistence: the device key and the hosts it has paired with.
pub trait ClientStore: Send + Sync {
    fn device_key(&self) -> std::io::Result<[u8; 32]>;

    fn hosts(&self) -> std::io::Result<AttachHosts>;

    fn update_hosts(&self, change: &mut dyn FnMut(&mut AttachHosts)) -> std::io::Result<()>;
}

/// A new random 32-byte key, for the caller that persists it.
pub fn fresh_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    key
}

/// A store that keeps everything in memory, for tests and for embedders with their own storage.
pub struct MemoryDeviceStore {
    key: [u8; 32],
    devices: Mutex<PairedDevices>,
}

impl Default for MemoryDeviceStore {
    fn default() -> MemoryDeviceStore {
        MemoryDeviceStore {
            key: fresh_key(),
            devices: Mutex::default(),
        }
    }
}

impl DeviceStore for MemoryDeviceStore {
    fn host_key(&self) -> std::io::Result<[u8; 32]> {
        Ok(self.key)
    }

    fn devices(&self) -> std::io::Result<PairedDevices> {
        Ok(self
            .devices
            .lock()
            .expect("the paired list lock is poisoned")
            .clone())
    }

    fn update(&self, change: &mut dyn FnMut(&mut PairedDevices)) -> std::io::Result<()> {
        change(
            &mut self
                .devices
                .lock()
                .expect("the paired list lock is poisoned"),
        );
        Ok(())
    }
}

pub struct MemoryClientStore {
    key: [u8; 32],
    hosts: Mutex<AttachHosts>,
}

impl Default for MemoryClientStore {
    fn default() -> MemoryClientStore {
        MemoryClientStore {
            key: fresh_key(),
            hosts: Mutex::default(),
        }
    }
}

impl ClientStore for MemoryClientStore {
    fn device_key(&self) -> std::io::Result<[u8; 32]> {
        Ok(self.key)
    }

    fn hosts(&self) -> std::io::Result<AttachHosts> {
        Ok(self
            .hosts
            .lock()
            .expect("the host list lock is poisoned")
            .clone())
    }

    fn update_hosts(&self, change: &mut dyn FnMut(&mut AttachHosts)) -> std::io::Result<()> {
        change(&mut self.hosts.lock().expect("the host list lock is poisoned"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(node: &str, label: &str) -> PairedDevice {
        PairedDevice {
            node: node.into(),
            label: label.into(),
            paired_at: 1,
            last_seen: 1,
        }
    }

    #[test]
    fn display_name_prefers_the_label_and_qualifies_shared_ones() {
        let mut list = PairedDevices::default();
        list.upsert(device("aaaaaaaaaaaa1", "Pixel 6a"));
        list.upsert(device("bbbbbbbbbbbb2", "Tablet"));
        list.upsert(device("cccccccccccc3", "\u{7}"));
        assert_eq!(list.display_name("aaaaaaaaaaaa1"), "Pixel 6a");
        assert_eq!(list.display_name("zzzzzzzzzzzz9"), "zzzzzzzzzz");
        assert_eq!(list.display_name("cccccccccccc3"), "cccccccccc");
        list.upsert(device("dddddddddddd4", "Tab\u{1b}let"));
        assert_eq!(list.display_name("bbbbbbbbbbbb2"), "Tablet · bbbbbbbbbb");
        assert_eq!(list.display_name("dddddddddddd4"), "Tablet · dddddddddd");
        assert_eq!(list.display_name("aaaaaaaaaaaa1"), "Pixel 6a");
    }

    #[test]
    fn the_paired_list_round_trips_and_refuses_a_newer_version() {
        let mut list = PairedDevices::default();
        list.upsert(device("abcdef0123", "laptop"));
        let back = PairedDevices::parse(&list.to_text()).unwrap();
        assert_eq!(back, list);
        assert!(matches!(
            PairedDevices::parse(r#"{"version":99,"devices":[]}"#),
            Err(ParseError::Version(99))
        ));
        assert!(PairedDevices::parse("{").is_err());
        assert_eq!(
            PairedDevices::parse("{}").unwrap(),
            PairedDevices::default()
        );
    }

    #[test]
    fn a_revoke_names_one_device_by_node_prefix_or_label() {
        let mut list = PairedDevices::default();
        list.upsert(device("abcdef0123", "laptop"));
        list.upsert(device("abcdff9999", "phone"));
        assert_eq!(list.find("abc"), Err(SelectorError::NoMatch), "too short");
        assert_eq!(list.find("abcd"), Err(SelectorError::Ambiguous(2)));
        assert_eq!(list.find("abcde").unwrap().label, "laptop");
        assert_eq!(list.revoke("phone").unwrap().node, "abcdff9999");
        assert_eq!(list.devices.len(), 1);
        assert_eq!(list.revoke("nobody"), Err(SelectorError::NoMatch));
    }

    fn stored(node: &str, label: &str, session: Option<SessionIdentity>) -> StoredHost {
        let key = iroh::SecretKey::from_bytes(&[7; 32]).public();
        StoredHost {
            node: node.into(),
            label: label.into(),
            addr: EndpointAddr::new(key),
            session,
        }
    }

    fn identity(
        computer: &str,
        root: &str,
        name: Option<&str>,
        task: Option<&str>,
    ) -> SessionIdentity {
        SessionIdentity {
            computer: computer.into(),
            root: root.into(),
            name: name.map(Into::into),
            task: task.map(Into::into),
        }
    }

    fn named(node: &str, id: SessionIdentity) -> StoredHost {
        stored(node, "old", Some(id))
    }

    #[test]
    fn a_unique_host_is_named_by_computer_and_folder() {
        let names = friendly_names(&[
            named("n1", identity("box", "/home/me/proj", None, None)),
            named("n2", identity("box", "/home/me/other/", None, None)),
            named("n3", identity("pc", "C:\\Users\\me\\win", None, None)),
            named("n4", identity("srv", "/", None, None)),
            named("n5", identity("srv2", "C:\\", None, None)),
            named("n6", identity("", "/a/b", None, None)),
            named("n7", identity("solo", "", None, None)),
        ]);
        assert_eq!(
            names,
            [
                "box · proj",
                "box · other",
                "pc · win",
                "srv · /",
                "srv2 · C:\\",
                "b",
                "solo"
            ]
        );
    }

    #[test]
    fn a_host_without_facts_shows_its_label_then_its_short_id() {
        let names = friendly_names(&[
            stored("abcdefghijkl", "phone-paired", None),
            stored("mnopqrstuvwx", "\u{7}", None),
            stored("yyyyyyyyyyyy", "x", Some(identity("", "", None, None))),
        ]);
        assert_eq!(names, ["phone-paired", "mnopqrstuv", "x"]);
    }

    #[test]
    fn a_shared_base_gets_the_name_then_the_task() {
        let names = friendly_names(&[
            named(
                "n1",
                identity("box", "/p", Some("docs pass"), Some("ignored")),
            ),
            named(
                "n2",
                identity(
                    "box",
                    "/p",
                    None,
                    Some("fix the flaky test in the loopback suite"),
                ),
            ),
            named("n3", identity("box", "/q", None, None)),
        ]);
        assert_eq!(
            names,
            [
                "box · p · docs pass",
                "box · p · fix the flaky test in t…",
                "box · q"
            ]
        );
    }

    #[test]
    fn a_colliding_host_without_a_descriptor_keeps_its_bare_base() {
        let names = friendly_names(&[
            named("n1", identity("box", "/p", Some("docs"), None)),
            named("n2", identity("box", "/p", None, None)),
        ]);
        assert_eq!(names, ["box · p · docs", "box · p"]);
    }

    #[test]
    fn equal_names_are_numbered_in_list_order() {
        let names = friendly_names(&[
            named("n1", identity("box", "/p", Some("same"), None)),
            named("n2", identity("box", "/p", Some("same"), None)),
            named("n3", identity("box", "/p", None, None)),
            named("n4", identity("box", "/p", None, None)),
            named("n5", identity("box", "/z", None, None)),
        ]);
        assert_eq!(
            names,
            [
                "box · p · same #1",
                "box · p · same #2",
                "box · p #1",
                "box · p #2",
                "box · z"
            ]
        );
    }

    #[test]
    fn host_text_is_sanitized_before_it_is_compared() {
        let names = friendly_names(&[
            named("n1", identity("bo\u{1b}x", "/p", Some("a\u{7}b"), None)),
            named("n2", identity("box", "/p", Some("ab"), None)),
        ]);
        assert_eq!(names, ["box · p · ab #1", "box · p · ab #2"]);
    }

    #[test]
    fn set_session_reports_whether_anything_changed() {
        let mut hosts = AttachHosts::default();
        hosts.upsert(stored("n1", "l", None));
        let id = identity("box", "/p", None, None);
        assert!(hosts.set_session("n1", id.clone()));
        assert!(!hosts.set_session("n1", id.clone()));
        assert!(hosts.set_session("n1", identity("box", "/p", Some("x"), None)));
        assert!(!hosts.set_session("nope", id));
    }

    #[test]
    fn the_stored_session_is_optional_on_disk() {
        let mut hosts = AttachHosts::default();
        hosts.upsert(stored("n1", "l", None));
        let text = hosts.to_text();
        assert!(!text.contains("session"), "{text}");
        assert_eq!(AttachHosts::parse(&text).unwrap(), hosts);
        hosts.set_session("n1", identity("box", "/p", Some("n"), None));
        assert_eq!(AttachHosts::parse(&hosts.to_text()).unwrap(), hosts);
    }

    #[test]
    fn remembering_a_host_keeps_its_session_and_optionally_its_label() {
        let mut hosts = AttachHosts::default();
        hosts.remember(stored("n1", "first", None), false);
        hosts.set_session("n1", identity("box", "/p", None, None));
        hosts.remember(stored("n2", "second", None), false);
        hosts.remember(stored("n1", "short", None), true);
        assert_eq!(hosts.hosts.len(), 2);
        assert_eq!(hosts.hosts[0].label, "first");
        assert!(hosts.hosts[0].session.is_some());
        hosts.remember(stored("n1", "renamed", None), false);
        assert_eq!(hosts.hosts[0].label, "renamed");
        assert!(hosts.hosts[0].session.is_some());
        assert_eq!(hosts.hosts[1].node, "n2");
    }

    #[test]
    fn upserting_a_paired_node_refreshes_instead_of_duplicating() {
        let mut list = PairedDevices::default();
        list.upsert(device("n1", "old"));
        list.upsert(PairedDevice {
            last_seen: 5,
            ..device("n1", "new")
        });
        assert_eq!(list.devices.len(), 1);
        assert_eq!(
            (list.devices[0].label.as_str(), list.devices[0].last_seen),
            ("new", 5)
        );
        list.touch("n1", 9);
        assert_eq!(list.devices[0].last_seen, 9);
    }
}

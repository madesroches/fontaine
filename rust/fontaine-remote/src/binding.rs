//! Bindings: the credential that lets a session dial a controller (the Android app) and be
//! believed. The host holds a signing key per binding; the controller holds only its public half,
//! so a stolen app store cannot impersonate a session.

use data_encoding::{BASE32_NOPAD, HEXLOWER};
use iroh::{PublicKey, SecretKey, Signature};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::paired::ParseError;

pub const BINDINGS_VERSION: u32 = 1;

/// A binding's public name. Random, and not a secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BindingId(pub [u8; 16]);

impl BindingId {
    pub fn random() -> BindingId {
        let key = crate::paired::fresh_key();
        BindingId(key[..16].try_into().expect("a slice of 16 bytes"))
    }

    pub fn to_hex(self) -> String {
        HEXLOWER.encode(&self.0)
    }

    pub fn parse(text: &str) -> Option<BindingId> {
        HEXLOWER
            .decode(text.as_bytes())
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .map(BindingId)
    }

    /// The leading characters, enough to tell bindings apart on screen.
    pub fn short(self) -> String {
        self.to_hex().chars().take(8).collect()
    }
}

impl std::fmt::Display for BindingId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl Serialize for BindingId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for BindingId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<BindingId, D::Error> {
        let text = String::deserialize(deserializer)?;
        BindingId::parse(&text).ok_or_else(|| serde::de::Error::custom("not a 16-byte hex id"))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BindingScope {
    Session,
    Project,
}

/// What the host holds for one controller.
#[derive(Clone)]
pub struct HostBinding {
    pub id: BindingId,
    /// The app's node id, authenticated when it paired.
    pub controller: PublicKey,
    pub controller_label: String,
    pub signing_key: SecretKey,
    pub scope: BindingScope,
    pub created_at: u64,
}

impl std::fmt::Debug for HostBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostBinding")
            .field("id", &self.id)
            .field("controller", &self.controller)
            .field("controller_label", &self.controller_label)
            .field("signing_key", &"<redacted>")
            .field("scope", &self.scope)
            .field("created_at", &self.created_at)
            .finish()
    }
}

impl HostBinding {
    /// A binding with a fresh signing key.
    pub fn mint(
        controller: PublicKey,
        controller_label: String,
        scope: BindingScope,
        created_at: u64,
    ) -> HostBinding {
        HostBinding {
            id: BindingId::random(),
            controller,
            controller_label,
            signing_key: SecretKey::from_bytes(&crate::paired::fresh_key()),
            scope,
            created_at,
        }
    }

    pub fn public_key(&self) -> PublicKey {
        self.signing_key.public()
    }
}

/// What the app holds for one session or project: no secret.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ControllerBinding {
    pub id: BindingId,
    pub public_key: PublicKey,
    pub host_label: String,
    /// The project folder name, for display.
    pub project: String,
    /// The project's canonical path, which a newer project binding replaces by.
    pub project_path: String,
    pub scope: BindingScope,
    pub created_at: u64,
    pub last_seen: u64,
}

/// What a signature covers. Every field has a fixed width, so no two inputs share a transcript.
pub fn transcript(
    nonce: &[u8; 32],
    controller: &PublicKey,
    session: &PublicKey,
    id: &BindingId,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(19 + 32 * 3 + 16);
    out.extend_from_slice(b"fontaine-binding-v1");
    out.extend_from_slice(nonce);
    out.extend_from_slice(controller.as_bytes());
    out.extend_from_slice(session.as_bytes());
    out.extend_from_slice(&id.0);
    out
}

pub fn prove(binding: &HostBinding, nonce: &[u8; 32], session: &PublicKey) -> Signature {
    binding.signing_key.sign(&transcript(
        nonce,
        &binding.controller,
        session,
        &binding.id,
    ))
}

pub fn verify(
    binding: &ControllerBinding,
    nonce: &[u8; 32],
    controller: &PublicKey,
    session: &PublicKey,
    signature: &Signature,
) -> bool {
    binding
        .public_key
        .verify(
            &transcript(nonce, controller, session, &binding.id),
            signature,
        )
        .is_ok()
}

pub fn encode_signature(signature: &Signature) -> String {
    HEXLOWER.encode(&signature.to_bytes())
}

pub fn decode_signature(text: &str) -> Option<Signature> {
    let bytes: [u8; Signature::LENGTH] = HEXLOWER.decode(text.as_bytes()).ok()?.try_into().ok()?;
    Some(Signature::from_bytes(&bytes))
}

pub fn encode_nonce(nonce: &[u8; 32]) -> String {
    HEXLOWER.encode(nonce)
}

pub fn decode_nonce(text: &str) -> Option<[u8; 32]> {
    HEXLOWER.decode(text.as_bytes()).ok()?.try_into().ok()
}

/// A fresh nonce for a challenge.
pub fn fresh_nonce() -> [u8; 32] {
    crate::paired::fresh_key()
}

fn current_version() -> u32 {
    BINDINGS_VERSION
}

impl std::fmt::Debug for StoredBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredBinding")
            .field("project", &self.project)
            .field("id", &self.id)
            .field("controller", &self.controller)
            .field("controller_label", &self.controller_label)
            .field("signing_key", &"<redacted>")
            .field("created_at", &self.created_at)
            .finish()
    }
}

/// One project binding as `remote_bindings.json` stores it.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredBinding {
    /// The project's canonical path.
    pub project: String,
    pub id: BindingId,
    pub controller: PublicKey,
    pub controller_label: String,
    /// The signing key, base32.
    pub signing_key: String,
    pub created_at: u64,
}

impl StoredBinding {
    pub fn new(project: &str, binding: &HostBinding) -> StoredBinding {
        StoredBinding {
            project: project.to_string(),
            id: binding.id,
            controller: binding.controller,
            controller_label: binding.controller_label.clone(),
            signing_key: BASE32_NOPAD.encode(&binding.signing_key.to_bytes()),
            created_at: binding.created_at,
        }
    }

    /// The host binding this entry stands for; `None` when the key is not 32 bytes of base32.
    pub fn to_binding(&self) -> Option<HostBinding> {
        let bytes: [u8; 32] = BASE32_NOPAD
            .decode(self.signing_key.as_bytes())
            .ok()?
            .try_into()
            .ok()?;
        Some(HostBinding {
            id: self.id,
            controller: self.controller,
            controller_label: self.controller_label.clone(),
            signing_key: SecretKey::from_bytes(&bytes),
            scope: BindingScope::Project,
            created_at: self.created_at,
        })
    }
}

/// `remote_bindings.json`: the project bindings of one user. Holds signing keys.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostBindings {
    #[serde(default = "current_version")]
    pub version: u32,
    #[serde(default)]
    pub bindings: Vec<StoredBinding>,
}

impl std::fmt::Debug for HostBindings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HostBindings({} entries)", self.bindings.len())
    }
}

impl Default for HostBindings {
    fn default() -> HostBindings {
        HostBindings {
            version: BINDINGS_VERSION,
            bindings: Vec::new(),
        }
    }
}

impl HostBindings {
    pub fn parse(text: &str) -> Result<HostBindings, ParseError> {
        let list: HostBindings = serde_json::from_str(text).map_err(ParseError::Json)?;
        if list.version > BINDINGS_VERSION {
            return Err(ParseError::Version(list.version));
        }
        Ok(list)
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).expect("bindings serialize")
    }

    pub fn for_project(&self, project: &str) -> Option<&StoredBinding> {
        self.bindings.iter().find(|b| b.project == project)
    }

    /// Stores the binding for its project, replacing the one it had.
    pub fn replace(&mut self, entry: StoredBinding) {
        self.bindings.retain(|b| b.project != entry.project);
        self.bindings.push(entry);
    }

    /// Removes the entries `selector` names and returns them. A project path or an id prefix
    /// (at least 4 characters) names one; a label or node-id prefix names every entry of that
    /// controller node. A selector that reaches two controller nodes is ambiguous.
    pub fn remove(&mut self, selector: &str) -> Result<Vec<StoredBinding>, crate::SelectorError> {
        let selector = selector.trim();
        if selector.is_empty() {
            return Err(crate::SelectorError::NoMatch);
        }
        let by_path: Vec<usize> = self
            .bindings
            .iter()
            .enumerate()
            .filter(|(_, b)| b.project == selector)
            .map(|(i, _)| i)
            .collect();
        let chosen = if !by_path.is_empty() {
            by_path
        } else {
            let by_id: Vec<usize> = self
                .bindings
                .iter()
                .enumerate()
                .filter(|(_, b)| selector.len() >= 4 && b.id.to_hex().starts_with(selector))
                .map(|(i, _)| i)
                .collect();
            if by_id.len() > 1 {
                return Err(crate::SelectorError::Ambiguous(by_id.len()));
            }
            if !by_id.is_empty() {
                by_id
            } else {
                let matching: Vec<usize> = self
                    .bindings
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| {
                        let node = b.controller.to_string();
                        node == selector
                            || (selector.len() >= 4 && node.starts_with(selector))
                            || b.controller_label == selector
                    })
                    .map(|(i, _)| i)
                    .collect();
                let mut nodes: Vec<PublicKey> = matching
                    .iter()
                    .map(|&i| self.bindings[i].controller)
                    .collect();
                nodes.sort_by_key(|k| *k.as_bytes());
                nodes.dedup();
                if nodes.len() > 1 {
                    return Err(crate::SelectorError::Ambiguous(nodes.len()));
                }
                matching
            }
        };
        if chosen.is_empty() {
            return Err(crate::SelectorError::NoMatch);
        }
        let mut removed = Vec::new();
        let mut at = 0;
        self.bindings.retain(|b| {
            let drop_it = chosen.contains(&at);
            at += 1;
            if drop_it {
                removed.push(b.clone());
            }
            !drop_it
        });
        Ok(removed)
    }
}

/// `controller_bindings.json`: what the app knows. Public keys only.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ControllerBindings {
    #[serde(default = "current_version")]
    pub version: u32,
    #[serde(default)]
    pub bindings: Vec<ControllerBinding>,
}

impl Default for ControllerBindings {
    fn default() -> ControllerBindings {
        ControllerBindings {
            version: BINDINGS_VERSION,
            bindings: Vec::new(),
        }
    }
}

/// A session binding unseen this long is dropped.
pub const SESSION_BINDING_TTL_SECS: u64 = 7 * 24 * 60 * 60;

impl ControllerBindings {
    pub fn parse(text: &str) -> Result<ControllerBindings, ParseError> {
        let list: ControllerBindings = serde_json::from_str(text).map_err(ParseError::Json)?;
        if list.version > BINDINGS_VERSION {
            return Err(ParseError::Version(list.version));
        }
        Ok(list)
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).expect("controller bindings serialize")
    }

    pub fn get(&self, id: &BindingId) -> Option<&ControllerBinding> {
        self.bindings.iter().find(|b| b.id == *id)
    }

    /// Upserts by id; a project binding also replaces the one for the same host and project.
    pub fn upsert(&mut self, binding: ControllerBinding) {
        if binding.scope == BindingScope::Project {
            self.bindings.retain(|b| {
                b.id == binding.id
                    || !(b.scope == BindingScope::Project
                        && b.host_label == binding.host_label
                        && b.project_path == binding.project_path)
            });
        }
        match self.bindings.iter_mut().find(|b| b.id == binding.id) {
            Some(existing) => *existing = binding,
            None => self.bindings.push(binding),
        }
    }

    pub fn remove(&mut self, id: &BindingId) -> bool {
        let before = self.bindings.len();
        self.bindings.retain(|b| b.id != *id);
        self.bindings.len() != before
    }

    pub fn touch(&mut self, id: &BindingId, now: u64) {
        if let Some(b) = self.bindings.iter_mut().find(|b| b.id == *id) {
            b.last_seen = now;
        }
    }

    /// Drops session bindings not seen for `SESSION_BINDING_TTL_SECS`; whether any went.
    pub fn prune(&mut self, now: u64) -> bool {
        let before = self.bindings.len();
        self.bindings.retain(|b| {
            b.scope == BindingScope::Project
                || now.saturating_sub(b.last_seen) < SESSION_BINDING_TTL_SECS
        });
        self.bindings.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(seed: u8) -> SecretKey {
        SecretKey::from_bytes(&[seed; 32])
    }

    fn host_binding() -> HostBinding {
        HostBinding {
            id: BindingId([3; 16]),
            controller: key(1).public(),
            controller_label: "Pixel".into(),
            signing_key: key(9),
            scope: BindingScope::Project,
            created_at: 5,
        }
    }

    fn controller_of(binding: &HostBinding) -> ControllerBinding {
        ControllerBinding {
            id: binding.id,
            public_key: binding.public_key(),
            host_label: "box".into(),
            project: "proj".into(),
            project_path: "/p".into(),
            scope: binding.scope,
            created_at: 5,
            last_seen: 5,
        }
    }

    #[test]
    fn a_valid_proof_verifies_and_any_changed_input_fails() {
        let host = host_binding();
        let app = controller_of(&host);
        let session = key(2).public();
        let nonce = [7u8; 32];
        let proof = prove(&host, &nonce, &session);
        assert!(verify(&app, &nonce, &host.controller, &session, &proof));

        assert!(!verify(&app, &[8; 32], &host.controller, &session, &proof));
        assert!(!verify(&app, &nonce, &key(3).public(), &session, &proof));
        assert!(!verify(
            &app,
            &nonce,
            &host.controller,
            &key(4).public(),
            &proof
        ));
        let other_id = ControllerBinding {
            id: BindingId([4; 16]),
            ..app.clone()
        };
        assert!(!verify(
            &other_id,
            &nonce,
            &host.controller,
            &session,
            &proof
        ));
        let repaired = ControllerBinding {
            public_key: key(10).public(),
            ..app
        };
        assert!(!verify(
            &repaired,
            &nonce,
            &host.controller,
            &session,
            &proof
        ));
    }

    #[test]
    fn the_transcript_has_a_domain_prefix_and_fixed_widths() {
        let a = transcript(
            &[1; 32],
            &key(1).public(),
            &key(2).public(),
            &BindingId([3; 16]),
        );
        assert!(a.starts_with(b"fontaine-binding-v1"));
        assert_eq!(a.len(), 19 + 32 + 32 + 32 + 16);
    }

    #[test]
    fn debug_of_a_host_binding_hides_the_key() {
        let binding = host_binding();
        let text = format!("{binding:?}");
        assert!(text.contains("redacted"));
        let secret = BASE32_NOPAD.encode(&binding.signing_key.to_bytes());
        assert!(!text.contains(&secret));
        assert!(!text.contains(&format!("{:?}", binding.signing_key.to_bytes())));
    }

    #[test]
    fn the_host_file_round_trips_and_refuses_a_newer_version_or_bad_json() {
        let binding = host_binding();
        let mut list = HostBindings::default();
        list.replace(StoredBinding::new("/p", &binding));
        let back = HostBindings::parse(&list.to_text()).unwrap();
        assert_eq!(back, list);
        let restored = back.for_project("/p").unwrap().to_binding().unwrap();
        assert_eq!(restored.public_key(), binding.public_key());
        assert!(HostBindings::parse(r#"{"version":99}"#).is_err());
        assert!(HostBindings::parse("{").is_err());
    }

    #[test]
    fn the_app_file_round_trips_and_refuses_a_newer_version_or_bad_json() {
        let mut list = ControllerBindings::default();
        list.upsert(controller_of(&host_binding()));
        assert_eq!(ControllerBindings::parse(&list.to_text()).unwrap(), list);
        assert!(ControllerBindings::parse(r#"{"version":99}"#).is_err());
        assert!(ControllerBindings::parse("{").is_err());
    }

    #[test]
    fn a_project_binding_replaces_the_one_for_the_same_host_and_project() {
        let mut list = ControllerBindings::default();
        let first = controller_of(&host_binding());
        list.upsert(first.clone());
        list.upsert(ControllerBinding {
            id: BindingId([5; 16]),
            ..first.clone()
        });
        assert_eq!(list.bindings.len(), 1);
        assert_eq!(list.bindings[0].id, BindingId([5; 16]));
        list.upsert(ControllerBinding {
            id: BindingId([6; 16]),
            scope: BindingScope::Session,
            ..first
        });
        assert_eq!(list.bindings.len(), 2);
    }

    #[test]
    fn an_old_session_binding_is_pruned_and_a_project_one_stays() {
        let mut list = ControllerBindings::default();
        let project = controller_of(&host_binding());
        list.upsert(project.clone());
        list.upsert(ControllerBinding {
            id: BindingId([6; 16]),
            scope: BindingScope::Session,
            ..project
        });
        assert!(!list.prune(5 + SESSION_BINDING_TTL_SECS - 1));
        assert!(list.prune(5 + SESSION_BINDING_TTL_SECS));
        assert_eq!(list.bindings.len(), 1);
        assert_eq!(list.bindings[0].scope, BindingScope::Project);
    }

    #[test]
    fn removal_by_path_id_or_controller() {
        let a = host_binding();
        let b = HostBinding {
            id: BindingId([4; 16]),
            ..host_binding()
        };
        let c = HostBinding {
            id: BindingId([5; 16]),
            controller: key(2).public(),
            controller_label: "Tablet".into(),
            ..host_binding()
        };
        let mut list = HostBindings::default();
        list.replace(StoredBinding::new("/a", &a));
        list.replace(StoredBinding::new("/b", &b));
        list.replace(StoredBinding::new("/c", &c));
        assert_eq!(list.remove("/a").unwrap().len(), 1);
        let removed = list.remove("Pixel").unwrap();
        assert_eq!(removed.len(), 1, "/b is the only Pixel left");
        assert_eq!(list.remove("nope"), Err(crate::SelectorError::NoMatch));
        let id = c.id.to_hex();
        assert_eq!(list.remove(&id[..6]).unwrap().len(), 1);
        assert!(list.bindings.is_empty());
    }

    #[test]
    fn a_label_shared_by_two_controllers_is_ambiguous() {
        let a = host_binding();
        let b = HostBinding {
            id: BindingId([4; 16]),
            controller: key(2).public(),
            ..host_binding()
        };
        let mut list = HostBindings::default();
        list.replace(StoredBinding::new("/a", &a));
        list.replace(StoredBinding::new("/b", &b));
        assert_eq!(
            list.remove("Pixel"),
            Err(crate::SelectorError::Ambiguous(2))
        );
        assert_eq!(list.bindings.len(), 2);
    }

    #[test]
    fn one_controller_in_two_projects_is_removed_together() {
        let a = host_binding();
        let b = HostBinding {
            id: BindingId([4; 16]),
            ..host_binding()
        };
        let mut list = HostBindings::default();
        list.replace(StoredBinding::new("/a", &a));
        list.replace(StoredBinding::new("/b", &b));
        assert_eq!(list.remove("Pixel").unwrap().len(), 2);
    }
}

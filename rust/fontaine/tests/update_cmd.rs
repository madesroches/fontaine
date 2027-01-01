//! `fontaine update` against a mock release index, with a disposable signing key standing in for
//! the embedded one. The archives are `.tar.xz`, which is what the non-Windows targets ship.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

use fontaine::release_signature::{Channel, TrustedKeys};
use fontaine::update::{self, Outcome, Params, UpdateError};
use minisign::KeyPair;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TARGET: &str = "x86_64-unknown-linux-gnu";
const DOWNLOAD: &str = "/madesroches/fontaine/releases/download";
const ASSET: &str = "fontaine-x86_64-unknown-linux-gnu.tar.xz";

struct Signer(KeyPair);

impl Signer {
    fn new() -> Signer {
        Signer(KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap())
    }
    fn pub_file(&self) -> String {
        self.0.pk.to_box().unwrap().into_string()
    }
    fn sign(&self, data: &[u8], channel: &str, version: &str) -> String {
        let comment = format!(
            "fontaine-signature v1 channel={channel} file={ASSET} version={version} commit=abc"
        );
        minisign::sign(Some(&self.0.pk), &self.0.sk, data, Some(&comment), None)
            .unwrap()
            .into_string()
    }
}

fn archive(binary: &[u8]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(binary.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    builder
        .append_data(
            &mut header,
            "fontaine-x86_64-unknown-linux-gnu/fontaine",
            binary,
        )
        .unwrap();
    let tar = builder.into_inner().unwrap();
    let mut xz = Vec::new();
    lzma_rs::xz_compress(&mut std::io::Cursor::new(tar), &mut xz).unwrap();
    xz
}

struct Install {
    _root: tempfile::TempDir,
    binary: PathBuf,
    receipt: PathBuf,
}

impl Install {
    fn new(version: &str) -> Install {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().canonicalize().unwrap();
        let prefix = root_path.join("install");
        std::fs::create_dir_all(&prefix).unwrap();
        let binary = prefix.join("fontaine");
        std::fs::write(&binary, b"OLD").unwrap();
        let receipt = root_path.join("config").join("fontaine-receipt.json");
        std::fs::create_dir_all(receipt.parent().unwrap()).unwrap();
        std::fs::write(
            &receipt,
            serde_json::json!({
                "binaries": ["fontaine"],
                "install_prefix": prefix,
                "install_layout": "flat",
                "version": version,
                "provider": {"source": "cargo-dist", "version": "0.32.0"},
            })
            .to_string(),
        )
        .unwrap();
        Install {
            _root: root,
            binary,
            receipt,
        }
    }

    fn receipt_version(&self) -> String {
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&self.receipt).unwrap()).unwrap();
        value["version"].as_str().unwrap().to_string()
    }

    /// Everything left in the bin directory besides the binary.
    fn leftovers(&self) -> Vec<String> {
        std::fs::read_dir(self.binary.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| {
                !matches!(
                    n.as_str(),
                    "fontaine" | "fontaine.prev" | "fontaine.prev.json"
                )
            })
            .collect()
    }
}

struct Published<'a> {
    tag: &'a str,
    archive: Vec<u8>,
    signature: Option<String>,
}

async fn serve(server: &MockServer, channel: Channel, releases: &[Published<'_>]) {
    let mut pointer = None;
    for r in releases {
        let mut names = vec![ASSET.to_string()];
        Mock::given(method("GET"))
            .and(path(format!("{DOWNLOAD}/{}/{ASSET}", r.tag)))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(r.archive.clone()))
            .mount(server)
            .await;
        if let Some(sig) = &r.signature {
            names.push(format!("{ASSET}.minisig"));
            Mock::given(method("GET"))
                .and(path(format!("{DOWNLOAD}/{}/{ASSET}.minisig", r.tag)))
                .respond_with(ResponseTemplate::new(200).set_body_string(sig.clone()))
                .mount(server)
                .await;
        }
        pointer.get_or_insert_with(|| serde_json::json!({"tag": r.tag, "assets": names}));
    }
    let pointer_path = match channel {
        Channel::Dev => format!("{DOWNLOAD}/dev/latest-dev.json"),
        Channel::Release => "/madesroches/fontaine/releases/latest/download/latest.json".into(),
    };
    Mock::given(method("GET"))
        .and(path(pointer_path))
        .respond_with(ResponseTemplate::new(200).set_body_json(pointer.unwrap()))
        .mount(server)
        .await;
}

async fn run_update(
    server: &MockServer,
    install: &Install,
    signer: &Signer,
) -> Result<Outcome, UpdateError> {
    let keys = keys_for(install, signer);
    let params = params_for(server, install, &keys);
    update::update(&reqwest::Client::new(), &params).await
}

fn params_for<'a>(server: &MockServer, install: &Install, keys: &'a TrustedKeys) -> Params<'a> {
    let base: &'static str = Box::leak(server.uri().into_boxed_str());
    Params {
        download_base: base,
        receipt_path: install.receipt.clone(),
        current_exe: install.binary.clone(),
        target: TARGET,
        keys,
    }
}

/// The keys `signer` holds for `install`'s channel: the release key for a release install and the
/// dev key otherwise.
fn keys_for(install: &Install, signer: &Signer) -> TrustedKeys {
    let other = Signer::new();
    let release = TrustedKeys::from_pub_files(&signer.pub_file(), &other.pub_file()).unwrap();
    let dev = TrustedKeys::from_pub_files(&other.pub_file(), &signer.pub_file()).unwrap();
    if std::fs::read_to_string(&install.receipt).is_ok_and(|r| r.contains("-dev.")) {
        dev
    } else {
        release
    }
}

#[tokio::test]
async fn dev_update_replaces_the_binary_and_the_receipt_version() {
    let server = MockServer::start().await;
    let signer = Signer::new();
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    let new = archive(b"NEW");
    serve(
        &server,
        Channel::Dev,
        &[Published {
            tag: "dev-5",
            signature: Some(signer.sign(&new, "dev", "0.1.0-dev.5+bbbbbbb")),
            archive: new,
        }],
    )
    .await;
    let outcome = run_update(&server, &install, &signer).await.unwrap();
    assert!(matches!(&outcome, Outcome::Updated { to, .. } if to == "0.1.0-dev.5+bbbbbbb"));
    assert_eq!(outcome.report(), "updated to dev.5 (0.1.0-dev.5+bbbbbbb)");
    assert_eq!(std::fs::read(&install.binary).unwrap(), b"NEW");
    assert_eq!(install.receipt_version(), "0.1.0-dev.5+bbbbbbb");
    let receipt: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&install.receipt).unwrap()).unwrap();
    assert_eq!(receipt["install_layout"], "flat");
    assert!(install.leftovers().is_empty(), "{:?}", install.leftovers());
}

#[tokio::test]
async fn release_update_follows_the_latest_release() {
    let server = MockServer::start().await;
    let signer = Signer::new();
    let install = Install::new("0.1.0");
    let new = archive(b"NEW");
    serve(
        &server,
        Channel::Release,
        &[Published {
            tag: "v0.2.0",
            signature: Some(signer.sign(&new, "release", "0.2.0")),
            archive: new,
        }],
    )
    .await;
    let outcome = run_update(&server, &install, &signer).await.unwrap();
    assert_eq!(outcome.report(), "updated to 0.2.0");
    assert_eq!(install.receipt_version(), "0.2.0");
}

async fn assert_untouched(install: &Install, version: &str) {
    assert_eq!(std::fs::read(&install.binary).unwrap(), b"OLD");
    assert_eq!(install.receipt_version(), version);
    assert!(install.leftovers().is_empty(), "{:?}", install.leftovers());
}

#[tokio::test]
async fn a_signature_by_another_key_installs_nothing() {
    let server = MockServer::start().await;
    let signer = Signer::new();
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    let new = archive(b"EVIL");
    serve(
        &server,
        Channel::Dev,
        &[Published {
            tag: "dev-5",
            signature: Some(Signer::new().sign(&new, "dev", "0.1.0-dev.5+bbbbbbb")),
            archive: new,
        }],
    )
    .await;
    let err = run_update(&server, &install, &signer).await.unwrap_err();
    assert!(matches!(err, UpdateError::Verify(_)), "{err:?}");
    assert_eq!(err.exit_code(), update::EXIT_UPDATE_VERIFY);
    assert_untouched(&install, "0.1.0-dev.3+aaaaaaa").await;
}

#[tokio::test]
async fn a_tampered_archive_installs_nothing() {
    let server = MockServer::start().await;
    let signer = Signer::new();
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    let signed = archive(b"NEW");
    let signature = signer.sign(&signed, "dev", "0.1.0-dev.5+bbbbbbb");
    serve(
        &server,
        Channel::Dev,
        &[Published {
            tag: "dev-5",
            signature: Some(signature),
            archive: archive(b"EVIL"),
        }],
    )
    .await;
    let err = run_update(&server, &install, &signer).await.unwrap_err();
    assert!(matches!(err, UpdateError::Verify(_)), "{err:?}");
    assert_untouched(&install, "0.1.0-dev.3+aaaaaaa").await;
}

#[tokio::test]
async fn an_unsigned_archive_installs_nothing() {
    let server = MockServer::start().await;
    let signer = Signer::new();
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    serve(
        &server,
        Channel::Dev,
        &[Published {
            tag: "dev-5",
            archive: archive(b"EVIL"),
            signature: None,
        }],
    )
    .await;
    let err = run_update(&server, &install, &signer).await.unwrap_err();
    assert!(matches!(err, UpdateError::Verify(_)), "{err:?}");
    assert_untouched(&install, "0.1.0-dev.3+aaaaaaa").await;
}

#[tokio::test]
async fn a_signed_build_replayed_under_a_newer_tag_installs_nothing() {
    let server = MockServer::start().await;
    let signer = Signer::new();
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    let old = archive(b"OLDER");
    serve(
        &server,
        Channel::Dev,
        &[Published {
            tag: "dev-9",
            signature: Some(signer.sign(&old, "dev", "0.1.0-dev.4+bbbbbbb")),
            archive: old,
        }],
    )
    .await;
    let err = run_update(&server, &install, &signer).await.unwrap_err();
    assert!(matches!(err, UpdateError::Verify(_)), "{err:?}");
    assert_untouched(&install, "0.1.0-dev.3+aaaaaaa").await;
}

#[tokio::test]
async fn the_same_or_an_older_build_is_up_to_date_and_downloads_nothing() {
    for newest in ["dev-3", "dev-2"] {
        let server = MockServer::start().await;
        let signer = Signer::new();
        let install = Install::new("0.1.0-dev.3+aaaaaaa");
        serve(
            &server,
            Channel::Dev,
            &[Published {
                tag: newest,
                archive: archive(b"NEW"),
                signature: None,
            }],
        )
        .await;
        let outcome = run_update(&server, &install, &signer).await.unwrap();
        assert!(matches!(outcome, Outcome::UpToDate { .. }), "{newest}");
        let downloads = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path().starts_with(&format!("{DOWNLOAD}/dev-")))
            .count();
        assert_eq!(downloads, 0);
        assert_untouched(&install, "0.1.0-dev.3+aaaaaaa").await;
    }
}

#[tokio::test]
async fn an_index_failure_is_a_network_error() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let signer = Signer::new();
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    let err = run_update(&server, &install, &signer).await.unwrap_err();
    assert_eq!(err.exit_code(), update::EXIT_UPDATE_NETWORK);
    assert_untouched(&install, "0.1.0-dev.3+aaaaaaa").await;
}

#[tokio::test]
async fn an_install_without_a_receipt_is_not_self_updatable_and_writes_nothing() {
    let server = MockServer::start().await;
    let signer = Signer::new();
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    let config_dir = install.receipt.parent().unwrap().to_path_buf();
    std::fs::remove_file(&install.receipt).unwrap();
    let err = run_update(&server, &install, &signer).await.unwrap_err();
    assert!(
        matches!(err, UpdateError::NotSelfUpdatable { .. }),
        "{err:?}"
    );
    assert_eq!(err.exit_code(), update::EXIT_UPDATE_NOT_SELF_UPDATABLE);
    assert_eq!(std::fs::read(&install.binary).unwrap(), b"OLD");
    assert_eq!(std::fs::read_dir(config_dir).unwrap().count(), 0);
    assert!(server.received_requests().await.unwrap().is_empty());
}

async fn archive_requests(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path().starts_with(&format!("{DOWNLOAD}/dev-")))
        .count()
}

#[tokio::test]
async fn check_reports_a_newer_build_without_downloading_the_archive() {
    let server = MockServer::start().await;
    let signer = Signer::new();
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    serve(
        &server,
        Channel::Dev,
        &[Published {
            tag: "dev-5",
            archive: archive(b"NEW"),
            signature: None,
        }],
    )
    .await;
    let keys = keys_for(&install, &signer);
    let params = params_for(&server, &install, &keys);
    let found = update::check(&reqwest::Client::new(), &params, None)
        .await
        .unwrap();
    assert_eq!(
        found,
        update::Check::Available {
            channel: Channel::Dev,
            tag: "dev-5".into(),
            version: "dev.5".into(),
        }
    );
    assert_eq!(archive_requests(&server).await, 0);
    assert_untouched(&install, "0.1.0-dev.3+aaaaaaa").await;
}

#[tokio::test]
async fn check_answers_up_to_date_for_the_same_build_and_for_a_skipped_one() {
    let server = MockServer::start().await;
    let signer = Signer::new();
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    serve(
        &server,
        Channel::Dev,
        &[Published {
            tag: "dev-3",
            archive: archive(b"NEW"),
            signature: None,
        }],
    )
    .await;
    let keys = keys_for(&install, &signer);
    let params = params_for(&server, &install, &keys);
    let same = update::check(&reqwest::Client::new(), &params, None)
        .await
        .unwrap();
    assert_eq!(
        same,
        update::Check::UpToDate {
            channel: Channel::Dev,
            version: "0.1.0-dev.3+aaaaaaa".into(),
        }
    );

    // A newer build the user rolled back from is skipped exactly as `prepare` skips it.
    let server = MockServer::start().await;
    serve(
        &server,
        Channel::Dev,
        &[Published {
            tag: "dev-5",
            archive: archive(b"NEW"),
            signature: None,
        }],
    )
    .await;
    let params = params_for(&server, &install, &keys);
    let skipped = update::check(
        &reqwest::Client::new(),
        &params,
        Some(&fontaine::update::release_index::Build::Dev(5)),
    )
    .await
    .unwrap();
    assert!(
        matches!(skipped, update::Check::UpToDate { .. }),
        "{skipped:?}"
    );
    assert_eq!(archive_requests(&server).await, 0);
}

#[tokio::test]
async fn check_is_not_self_updatable_without_a_receipt_and_a_network_error_when_the_pointer_fails()
{
    let server = MockServer::start().await;
    let signer = Signer::new();
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    std::fs::remove_file(&install.receipt).unwrap();
    let keys = keys_for(&install, &signer);
    let params = params_for(&server, &install, &keys);
    let err = update::check(&reqwest::Client::new(), &params, None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, UpdateError::NotSelfUpdatable { .. }),
        "{err:?}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    let keys = keys_for(&install, &signer);
    let params = params_for(&server, &install, &keys);
    let err = update::check(&reqwest::Client::new(), &params, None)
        .await
        .unwrap_err();
    assert!(matches!(err, UpdateError::Network(_)), "{err:?}");
}

#[tokio::test]
async fn apply_now_replaces_the_binary_on_disk() {
    let server = MockServer::start().await;
    let signer = Signer::new();
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    let new = archive(b"NEW");
    serve(
        &server,
        Channel::Dev,
        &[Published {
            tag: "dev-5",
            signature: Some(signer.sign(&new, "dev", "0.1.0-dev.5+bbbbbbb")),
            archive: new,
        }],
    )
    .await;
    let keys = keys_for(&install, &signer);
    let params = params_for(&server, &install, &keys);
    let data = tempfile::tempdir().unwrap();
    let launched = std::cell::Cell::new(0);
    let launcher = |_: &fontaine::update::helper::HelperArgs| {
        launched.set(launched.get() + 1);
        Ok(())
    };
    let applied = update::apply_now(
        &reqwest::Client::new(),
        &params,
        data.path(),
        false,
        &launcher,
    )
    .await
    .unwrap();
    assert!(
        matches!(&applied, update::Applied::Outcome(Outcome::Updated { to, .. }) if to == "0.1.0-dev.5+bbbbbbb"),
        "{applied:?}"
    );
    assert_eq!(std::fs::read(&install.binary).unwrap(), b"NEW");
    assert_eq!(install.receipt_version(), "0.1.0-dev.5+bbbbbbb");
    assert_eq!(launched.get(), 0);
    // A manual update writes no log, no marker and no state entry.
    assert!(install.leftovers().is_empty(), "{:?}", install.leftovers());
    assert_eq!(std::fs::read_dir(data.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn apply_now_stages_the_archive_and_starts_the_launcher_without_touching_the_binary() {
    let server = MockServer::start().await;
    let signer = Signer::new();
    let install = Install::new("0.1.0-dev.3+aaaaaaa");
    let new = archive(b"NEW");
    serve(
        &server,
        Channel::Dev,
        &[Published {
            tag: "dev-5",
            signature: Some(signer.sign(&new, "dev", "0.1.0-dev.5+bbbbbbb")),
            archive: new,
        }],
    )
    .await;
    let keys = keys_for(&install, &signer);
    let params = params_for(&server, &install, &keys);
    let data = tempfile::tempdir().unwrap();
    let launched = std::cell::RefCell::new(Vec::new());
    let launcher = |args: &fontaine::update::helper::HelperArgs| {
        launched.borrow_mut().push(args.clone());
        Ok(())
    };
    let applied = update::apply_now(
        &reqwest::Client::new(),
        &params,
        data.path(),
        true,
        &launcher,
    )
    .await
    .unwrap();
    assert_eq!(
        applied,
        update::Applied::Staged {
            version: "dev.5".into()
        }
    );
    assert_eq!(std::fs::read(&install.binary).unwrap(), b"OLD");
    assert_eq!(install.receipt_version(), "0.1.0-dev.3+aaaaaaa");
    assert_eq!(launched.borrow().len(), 1);
    assert_eq!(launched.borrow()[0].target, install.binary);
    let stage = data
        .path()
        .join("update-staged")
        .join("0.1.0-dev.5+bbbbbbb");
    assert!(
        stage
            .join("fontaine-x86_64-unknown-linux-gnu.tar.xz")
            .exists()
    );
    assert!(install.leftovers().is_empty(), "{:?}", install.leftovers());

    // A launcher that fails is an install error, with the stage left for the next launch.
    let failing = |_: &fontaine::update::helper::HelperArgs| Err(std::io::Error::other("no copy"));
    let err = update::apply_now(
        &reqwest::Client::new(),
        &params,
        data.path(),
        true,
        &failing,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, UpdateError::Install(_)), "{err:?}");
    assert_eq!(std::fs::read(&install.binary).unwrap(), b"OLD");
}

#[test]
fn the_subcommand_exits_3_for_an_install_it_cannot_replace() {
    let tmp = tempfile::tempdir().unwrap();
    let root: &Path = tmp.path();
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_fontaine"))
        .arg("update")
        .current_dir(root)
        .env("FONTAINE_CONFIG_DIR", &config)
        .env("FONTAINE_DATA_DIR", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("xdg"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cannot update itself"), "{stderr}");
    assert!(stderr.contains("fontaine-installer.sh"), "{stderr}");
    assert!(!root.join("xdg").exists());
}

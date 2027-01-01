//! `fontaine update`: replace the installed binary with the newest build on the channel it was
//! installed from, after checking the archive against that channel's embedded key.

pub mod auto;
pub mod helper;
pub mod install;
pub mod receipt;
pub mod release_index;
pub mod tui;

use std::cmp::Ordering;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use fontaine_sdk::core::config::Config;
use fontaine_sdk::tools::error_chain::chain;

use crate::release_signature::{Channel, TrustedKeys, Verified};
use receipt::{InstallInfo, ReceiptError};
use release_index::{Build, Release};

pub const EXIT_UPDATE_NOT_SELF_UPDATABLE: u8 = 3;
pub const EXIT_UPDATE_NETWORK: u8 = 4;
pub const EXIT_UPDATE_VERIFY: u8 = 5;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_REDIRECTS: usize = 5;
const MAX_ARCHIVE: u64 = 512 << 20;
const MAX_SIGNATURE: usize = 64 << 10;
/// The directory name prefix of every temporary work directory beside the binary.
pub const WORK_PREFIX: &str = ".fontaine-update-";

type Cause = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug)]
pub enum UpdateError {
    NotSelfUpdatable {
        channel: Option<Channel>,
        cause: Cause,
    },
    Network(Cause),
    Verify(Cause),
    Install(Cause),
}

impl UpdateError {
    pub fn exit_code(&self) -> u8 {
        match self {
            UpdateError::NotSelfUpdatable { .. } => EXIT_UPDATE_NOT_SELF_UPDATABLE,
            UpdateError::Network(_) => EXIT_UPDATE_NETWORK,
            UpdateError::Verify(_) => EXIT_UPDATE_VERIFY,
            UpdateError::Install(_) => 1,
        }
    }
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpdateError::NotSelfUpdatable { .. } => {
                f.write_str("this install cannot update itself")
            }
            UpdateError::Network(_) => f.write_str("the update could not be fetched"),
            UpdateError::Verify(_) => {
                f.write_str("the downloaded update failed verification; nothing was changed")
            }
            UpdateError::Install(_) => f.write_str("the update could not be installed"),
        }
    }
}

impl std::error::Error for UpdateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            UpdateError::NotSelfUpdatable { cause, .. }
            | UpdateError::Network(cause)
            | UpdateError::Verify(cause)
            | UpdateError::Install(cause) => Some(&**cause),
        }
    }
}

const CARGO_HINT: &str = "Platforms with no prebuilt build (macOS) update by re-running:\n  cargo install --git https://github.com/madesroches/fontaine fontaine";

/// What to tell someone whose install `fontaine update` cannot replace.
pub fn upgrade_hint(channel: Option<Channel>) -> String {
    let release = "curl --proto '=https' --tlsv1.2 -LsSf https://github.com/madesroches/fontaine/releases/latest/download/fontaine-installer.sh | sh";
    let dev = "curl --proto '=https' --tlsv1.2 -LsSf https://github.com/madesroches/fontaine/releases/download/dev/fontaine-installer.sh | sh";
    let windows_release = "powershell -ExecutionPolicy Bypass -c \"irm https://github.com/madesroches/fontaine/releases/latest/download/fontaine-installer.ps1 | iex\"";
    let windows = "powershell -ExecutionPolicy Bypass -c \"irm https://github.com/madesroches/fontaine/releases/download/dev/fontaine-installer.ps1 | iex\"";
    let one = |channel: &str, shell: &str, windows: &str| {
        format!(
            "Reinstall from the {channel} channel instead (Linux):\n  {shell}\n\
             Windows:\n  {windows}\n{CARGO_HINT}\nSee docs/installing.md."
        )
    };
    match channel {
        Some(Channel::Release) => one("release", release, windows_release),
        Some(Channel::Dev) => one("dev", dev, windows),
        None => format!(
            "Install with a Fontaine installer to enable `fontaine update` (Linux):\n  {release}\n\
             or, for the dev channel (Linux):\n  {dev}\nWindows (dev channel):\n  {windows}\n\
             {CARGO_HINT}\nSee docs/installing.md."
        ),
    }
}

pub struct Params<'a> {
    /// Where the release pointers and release assets are downloaded from.
    pub download_base: &'a str,
    pub receipt_path: PathBuf,
    pub current_exe: PathBuf,
    /// The target triple this binary was built for, which names its release asset.
    pub target: &'a str,
    pub keys: &'a TrustedKeys,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Updated {
        channel: Channel,
        from: String,
        to: String,
        /// Set when the receipt could not be rewritten.
        receipt_warning: Option<String>,
    },
    UpToDate {
        channel: Channel,
        version: String,
    },
}

impl Outcome {
    pub fn report(&self) -> String {
        match self {
            Outcome::Updated {
                channel: Channel::Dev,
                to,
                ..
            } => match release_index::dev_build_number(to) {
                Some(n) => format!("updated to dev.{n} ({to})"),
                None => format!("updated to {to}"),
            },
            Outcome::Updated { to, .. } => format!("updated to {to}"),
            Outcome::UpToDate { channel, version } => {
                format!("already up to date ({version}, {channel} channel)")
            }
        }
    }
}

/// An HTTP client that identifies itself and follows a bounded number of redirects, never to a
/// plain-http location from an https one.
pub fn build_client(
    network: &fontaine_sdk::tools::tls::LoadedNetwork,
) -> reqwest::Result<reqwest::Client> {
    fontaine_sdk::tools::tls::build_client(network, || {
        reqwest::Client::builder()
            .user_agent(fontaine_sdk::tools::FONTAINE_USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                let downgrade = attempt
                    .previous()
                    .last()
                    .is_some_and(|p| p.scheme() == "https")
                    && attempt.url().scheme() != "https";
                if attempt.previous().len() >= MAX_REDIRECTS || downgrade {
                    attempt.stop()
                } else {
                    attempt.follow()
                }
            }))
    })
}

fn archive_name(target: &str) -> String {
    let ext = if cfg!(windows) { "zip" } else { "tar.xz" };
    format!("fontaine-{target}.{ext}")
}

fn index_error(e: release_index::IndexError) -> UpdateError {
    UpdateError::Network(Box::new(e))
}

fn not_self_updatable(e: ReceiptError) -> UpdateError {
    let channel = match &e {
        ReceiptError::OtherBinary { channel, .. } => Some(*channel),
        _ => None,
    };
    UpdateError::NotSelfUpdatable {
        channel,
        cause: Box::new(e),
    }
}

#[derive(Debug)]
struct DownloadError {
    url: String,
    source: Option<reqwest::Error>,
    status: Option<reqwest::StatusCode>,
    io: Option<std::io::Error>,
    too_large: bool,
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(status) = self.status {
            write!(f, "{} answered {status}", self.url)
        } else if self.too_large {
            write!(f, "{} is larger than expected", self.url)
        } else if self.io.is_some() {
            write!(f, "{} could not be saved", self.url)
        } else {
            write!(f, "{} could not be downloaded", self.url)
        }
    }
}

impl std::error::Error for DownloadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_ref()
            .map(|e| e as _)
            .or(self.io.as_ref().map(|e| e as _))
    }
}

impl DownloadError {
    /// A full disk is a local fault and an oversized body is not the archive that was signed;
    /// only transport failures are worth retrying.
    fn into_update_error(self) -> UpdateError {
        if self.io.is_some() {
            UpdateError::Install(Box::new(self))
        } else if self.too_large {
            UpdateError::Verify(Box::new(self))
        } else {
            UpdateError::Network(Box::new(self))
        }
    }
}

async fn download(
    client: &reqwest::Client,
    url: &str,
    limit: u64,
    mut sink: impl FnMut(&[u8]) -> std::io::Result<()>,
) -> Result<(), DownloadError> {
    let fail = |source, status, io, too_large| DownloadError {
        url: url.to_string(),
        source,
        status,
        io,
        too_large,
    };
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| fail(Some(e), None, None, false))?;
    if !response.status().is_success() {
        return Err(fail(None, Some(response.status()), None, false));
    }
    let mut total = 0u64;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| fail(Some(e), None, None, false))?
    {
        total += chunk.len() as u64;
        if total > limit {
            return Err(fail(None, None, None, true));
        }
        sink(&chunk).map_err(|e| fail(None, None, Some(e), false))?;
    }
    Ok(())
}

/// The caller's half of `verify_file`: the signed binding must name this channel and exactly the
/// build the release index offered, so a validly signed older or foreign archive is refused.
fn check_binding(
    channel: Channel,
    release: &Release,
    asset: &str,
    verified: &Verified,
) -> Result<(), String> {
    if verified.channel != channel || verified.file != asset {
        return Err("the signature is for a different channel or file".to_string());
    }
    let agrees = match release.build {
        Build::Release(_) => release_index::tag_build(channel, &format!("v{}", verified.version))
            .is_some_and(|b| b == release.build),
        Build::Dev(n) => release_index::dev_build_number(&verified.version) == Some(n),
    };
    if !agrees {
        return Err(format!(
            "the signed version {} does not match the release {}",
            verified.version, release.tag
        ));
    }
    Ok(())
}

/// A downloaded, verified and bound archive, with the work directory it lives in. Holds no lock.
#[derive(Debug)]
pub struct Prepared {
    pub info: InstallInfo,
    pub archive: PathBuf,
    pub verified: Verified,
    work: tempfile::TempDir,
}

impl Prepared {
    /// For an archive that was verified elsewhere, such as a staged one: the work directory is
    /// created beside the binary so the swap stays on one filesystem.
    pub fn new(
        info: InstallInfo,
        archive: PathBuf,
        verified: Verified,
    ) -> Result<Prepared, UpdateError> {
        let work = work_dir(&info)?;
        Ok(Prepared {
            info,
            archive,
            verified,
            work,
        })
    }

    /// Where `prepare` keeps the release's signature next to the archive.
    pub fn signature_path(&self) -> PathBuf {
        signature_file(&self.archive)
    }
}

fn signature_file(archive: &Path) -> PathBuf {
    install::sibling(archive, ".minisig")
}

fn work_dir(info: &InstallInfo) -> Result<tempfile::TempDir, UpdateError> {
    let dir = info
        .binary_path
        .parent()
        .expect("a binary path always has a parent");
    tempfile::Builder::new()
        .prefix(WORK_PREFIX)
        .tempdir_in(dir)
        .map_err(|e| UpdateError::Install(Box::new(e)))
}

#[derive(Debug)]
pub enum Prepare {
    UpToDate { channel: Channel, version: String },
    Ready(Box<Prepared>),
}

/// What a check-only answer found.
#[derive(Debug, PartialEq, Eq)]
pub enum Check {
    UpToDate {
        channel: Channel,
        version: String,
    },
    /// `tag` is the release tag (`dev-5`, `v0.4.1`); `version` is the label to show (`dev.5`).
    Available {
        channel: Channel,
        tag: String,
        version: String,
    },
}

/// The label a build is shown by: `dev.5` for a dev build, `v0.4.1` for a release one.
pub fn short_version(channel: Channel, text: &str) -> String {
    match channel {
        Channel::Dev => release_index::dev_build_number(text)
            .or_else(|| match release_index::tag_build(Channel::Dev, text) {
                Some(Build::Dev(n)) => Some(n),
                _ => None,
            })
            .map_or_else(|| text.to_string(), |n| format!("dev.{n}")),
        Channel::Release => {
            let rest = text.strip_prefix('v').unwrap_or(text);
            release_index::SemVer::parse(rest)
                .map_or_else(|| text.to_string(), |v| format!("v{}.{}.{}", v.0, v.1, v.2))
        }
    }
}

/// The install the receipt and running executable name, and the build the receipt version stands
/// for.
fn installed(params: &Params<'_>) -> Result<(InstallInfo, Channel, Build), UpdateError> {
    let info =
        receipt::locate(&params.receipt_path, &params.current_exe).map_err(not_self_updatable)?;
    let channel = info.channel;
    let build = release_index::installed_build(channel, &info.version).ok_or_else(|| {
        UpdateError::NotSelfUpdatable {
            channel: Some(channel),
            cause: Box::new(ReceiptError::Malformed("version is not a Fontaine version")),
        }
    })?;
    Ok((info, channel, build))
}

/// The pointer's answer for this install, without downloading anything. `skip` is the
/// `update-skip` record the background pass reads, so a build the user rolled back from answers
/// `UpToDate` as `prepare` does.
pub async fn check(
    client: &reqwest::Client,
    params: &Params<'_>,
    skip: Option<&Build>,
) -> Result<Check, UpdateError> {
    let (info, channel, installed) = installed(params)?;
    let release = release_index::latest(client, params.download_base, channel)
        .await
        .map_err(index_error)?;
    let up_to_date = release_index::compare(installed, release.build) != Some(Ordering::Greater)
        || skip == Some(&release.build);
    if up_to_date {
        return Ok(Check::UpToDate {
            channel,
            version: info.version,
        });
    }
    Ok(Check::Available {
        version: short_version(channel, &release.tag),
        tag: release.tag,
        channel,
    })
}

/// What a manual update did.
#[derive(Debug, PartialEq, Eq)]
pub enum Applied {
    Outcome(Outcome),
    /// Staged for the helper, which swaps it in once no Fontaine runs from the install.
    Staged {
        version: String,
    },
}

/// `prepare` and then apply: replace the binary, or (`stage`) stage the archive and start the
/// helper — what Windows needs while a session runs. Ignores `update-skip` and writes no stamp,
/// no log line and no marker, exactly as `fontaine update` does.
pub async fn apply_now(
    client: &reqwest::Client,
    params: &Params<'_>,
    data_dir: &Path,
    stage: bool,
    launcher: &dyn Fn(&helper::HelperArgs) -> std::io::Result<()>,
) -> Result<Applied, UpdateError> {
    match prepare(client, params, &mut PrepareOpts::default()).await? {
        Prepare::UpToDate { channel, version } => {
            Ok(Applied::Outcome(Outcome::UpToDate { channel, version }))
        }
        Prepare::Ready(prepared) => {
            if !stage {
                return install(*prepared).map(Applied::Outcome);
            }
            let version = short_version(prepared.verified.channel, &prepared.verified.version);
            helper::stage(data_dir, &prepared).map_err(|e| UpdateError::Install(Box::new(e)))?;
            let args = helper::HelperArgs {
                target: prepared.info.binary_path.clone(),
                receipt: prepared.info.receipt_path.clone(),
                data: data_dir.to_path_buf(),
            };
            launcher(&args).map_err(|e| UpdateError::Install(Box::new(e)))?;
            Ok(Applied::Staged { version })
        }
    }
}

/// What `prepare` takes from and tells its caller beyond the result.
#[derive(Debug, Default)]
pub struct PrepareOpts {
    /// A build `prepare` treats as already installed: one the user rolled back from.
    pub skip: Option<Build>,
    /// The tag of the newest release, set as soon as the index has answered.
    pub candidate: Option<String>,
}

/// Locates the install, asks the index for the newest build of its channel and, when that is
/// newer, downloads and verifies it. No receipt lock is held, so a manual update never waits for
/// a background download.
pub async fn prepare(
    client: &reqwest::Client,
    params: &Params<'_>,
    opts: &mut PrepareOpts,
) -> Result<Prepare, UpdateError> {
    let (info, channel, installed) = installed(params)?;

    let release = release_index::latest(client, params.download_base, channel)
        .await
        .map_err(index_error)?;
    opts.candidate = Some(release.tag.clone());
    let up_to_date = release_index::compare(installed, release.build) != Some(Ordering::Greater)
        || opts.skip == Some(release.build);
    if up_to_date {
        return Ok(Prepare::UpToDate {
            channel,
            version: info.version,
        });
    }

    let name = archive_name(params.target);
    let archive_asset = release.asset(&name).ok_or_else(|| {
        UpdateError::Install(
            format!("release {} has no {name} for this platform", release.tag).into(),
        )
    })?;
    let work = work_dir(&info)?;
    let archive_path = work.path().join(&name);
    let mut file =
        std::fs::File::create(&archive_path).map_err(|e| UpdateError::Install(Box::new(e)))?;
    download(client, &archive_asset.url, MAX_ARCHIVE, |chunk| {
        file.write_all(chunk)
    })
    .await
    .map_err(DownloadError::into_update_error)?;
    drop(file);

    let signature = match release.asset(&format!("{name}.minisig")) {
        Some(asset) => {
            let mut bytes = Vec::new();
            download(client, &asset.url, MAX_SIGNATURE as u64, |chunk| {
                bytes.extend_from_slice(chunk);
                Ok(())
            })
            .await
            .map_err(DownloadError::into_update_error)?;
            Some(String::from_utf8_lossy(&bytes).into_owned())
        }
        None => None,
    };
    let verified = crate::release_signature::verify_file(
        params.keys,
        channel,
        &archive_path,
        &name,
        signature.as_deref(),
    )
    .map_err(|e| UpdateError::Verify(Box::new(e)))?;
    check_binding(channel, &release, &name, &verified)
        .map_err(|why| UpdateError::Verify(why.into()))?;
    if let Some(signature) = &signature {
        std::fs::write(signature_file(&archive_path), signature)
            .map_err(|e| UpdateError::Install(Box::new(e)))?;
    }
    Ok(Prepare::Ready(Box::new(Prepared {
        info,
        archive: archive_path,
        verified,
        work,
    })))
}

/// Replaces the binary with a prepared archive. The receipt lock is held from the re-read of the
/// receipt to its rewrite, so a concurrent update is either seen here or waits for this one.
pub fn install(prepared: Prepared) -> Result<Outcome, UpdateError> {
    let Prepared {
        info: first,
        archive,
        verified,
        work,
    } = prepared;
    let _lock = fontaine_sdk::core::file_lock::lock(&first.receipt_path)
        .map_err(|e| UpdateError::Install(Box::new(e)))?;
    let info: InstallInfo =
        receipt::locate(&first.receipt_path, &first.binary_path).map_err(not_self_updatable)?;
    let channel = info.channel;
    if channel != verified.channel {
        return Err(UpdateError::Install(
            "the install changed channel after the update was verified".into(),
        ));
    }
    let build = |version: &str| {
        release_index::installed_build(channel, version).ok_or_else(|| {
            UpdateError::Verify(format!("{version} is not a {channel} version").into())
        })
    };
    let (installed, candidate) = (build(&info.version)?, build(&verified.version)?);
    if release_index::compare(installed, candidate) != Some(Ordering::Greater) {
        return Ok(Outcome::UpToDate {
            channel,
            version: info.version,
        });
    }

    // A swap whose receipt rewrite failed left the new binary in place; swapping again would
    // replace the real previous binary with this one.
    let already_swapped = install::holds_archive_binary(&archive, &info.binary_path, work.path())
        .map_err(|e| UpdateError::Install(Box::new(e)))?;
    if already_swapped {
        let receipt_warning = receipt::write_version(&info.receipt_path, &verified.version)
            .err()
            .map(|e| chain(&e));
        return Ok(Outcome::Updated {
            channel,
            from: info.version,
            to: verified.version,
            receipt_warning,
        });
    }

    // Only Windows renames the old binary aside; elsewhere a matching name is the user's own file.
    if cfg!(windows)
        && let Err(e) = install::remove_stale(&info.binary_path)
    {
        eprintln!(
            "fontaine: warning: the previous update's leftover file could not be deleted: {}",
            chain(&e)
        );
    }
    install::replace_binary(
        &archive,
        &info.binary_path,
        work.path(),
        &install::Prior {
            version: &info.version,
            channel,
        },
    )
    .map_err(|e| UpdateError::Install(Box::new(e)))?;

    let receipt_warning = receipt::write_version(&info.receipt_path, &verified.version)
        .err()
        .map(|e| chain(&e));
    Ok(Outcome::Updated {
        channel,
        from: info.version,
        to: verified.version,
        receipt_warning,
    })
}

pub async fn update(client: &reqwest::Client, params: &Params<'_>) -> Result<Outcome, UpdateError> {
    match prepare(client, params, &mut PrepareOpts::default()).await? {
        Prepare::UpToDate { channel, version } => Ok(Outcome::UpToDate { channel, version }),
        Prepare::Ready(prepared) => install(*prepared),
    }
}

/// What `rollback` found.
#[derive(Debug, PartialEq, Eq)]
pub enum Rollback {
    Restored {
        channel: Channel,
        from: String,
        to: String,
        /// Set when the receipt could not be rewritten.
        receipt_warning: Option<String>,
    },
    NothingToRestore(&'static str),
}

/// Restores the previous binary a swap kept, rewrites the receipt version from its record and
/// writes the build rolled back from to `update-skip`, so the background pass does not install
/// it again.
pub fn rollback(
    receipt_path: &Path,
    current_exe: &Path,
    data_dir: &Path,
) -> Result<Rollback, UpdateError> {
    let first = receipt::locate(receipt_path, current_exe).map_err(not_self_updatable)?;
    let _lock = fontaine_sdk::core::file_lock::lock(receipt_path)
        .map_err(|e| UpdateError::Install(Box::new(e)))?;
    let info = receipt::locate(receipt_path, &first.binary_path).map_err(not_self_updatable)?;
    let prev = install::prev_path(&info.binary_path);
    let record = install::read_prev_record(&info.binary_path)
        .map_err(|e| UpdateError::Install(Box::new(e)))?;
    let Some(record) = record.filter(|_| prev.is_file()) else {
        return Ok(Rollback::NothingToRestore(
            "there is no previous version to restore",
        ));
    };
    if receipt::channel_of(&record.version) != record.channel {
        return Err(UpdateError::Install(
            "the previous-version record names a version of another channel".into(),
        ));
    }
    // A stale record from the other channel (dev auto-update, then the release installer) must
    // not switch channels.
    if record.channel != info.channel {
        return Ok(Rollback::NothingToRestore(
            "the previous version belongs to another channel",
        ));
    }
    // A swap whose receipt rewrite failed leaves the receipt and the record both naming the
    // old build while the binary is the new one.
    if record.version == info.version {
        return Ok(Rollback::NothingToRestore(
            "the receipt already names the previous version; run `fontaine update` to repair it",
        ));
    }
    auto::write_skip(data_dir, info.channel, &info.version)
        .map_err(|e| UpdateError::Install(Box::new(e)))?;
    std::fs::rename(&prev, &info.binary_path).map_err(|e| UpdateError::Install(Box::new(e)))?;
    // The record described the file that was just moved into place; keeping it would let a
    // later rollback pair it with nothing.
    let _ = std::fs::remove_file(install::prev_record_path(&info.binary_path));
    let receipt_warning = receipt::write_version(&info.receipt_path, &record.version)
        .err()
        .map(|e| chain(&e));
    Ok(Rollback::Restored {
        channel: record.channel,
        from: info.version,
        to: record.version,
        receipt_warning,
    })
}

fn print_error(e: &UpdateError) {
    eprintln!("fontaine: {}", chain(e));
    if let UpdateError::NotSelfUpdatable { channel, .. } = e {
        eprintln!("{}", upgrade_hint(*channel));
    }
}

/// The refusal `fontaine update --rollback` prints on Windows, where a swap renames the previous
/// executable aside and deletes it. The terminal UI's job refuses the same way.
pub const ROLLBACK_REFUSAL: &str = "`update --rollback` is not supported on Windows: an update \
renames the previous executable aside and deletes it, so there is nothing to restore";

/// The error for a run whose receipt location or running executable is unknown.
pub(crate) fn unknown_install() -> UpdateError {
    UpdateError::NotSelfUpdatable {
        channel: None,
        cause: "the install receipt location or the running executable is unknown".into(),
    }
}

/// The HTTP client and the install parameters one update runs with. `receipt_path` and
/// `current_exe` belong to the caller: the CLI resolves them per run, and the terminal UI's job
/// uses what the shell captured at startup, because a swap renames the running binary and
/// `current_exe()` then names a deleted file `receipt::locate` refuses.
pub struct Session {
    pub client: reqwest::Client,
    pub params: Params<'static>,
}

/// Why an update could not start before any request.
#[derive(Debug)]
pub enum SessionError {
    /// The network settings the configuration names could not be loaded.
    Network(fontaine_sdk::tools::tls::NetworkError),
    /// The HTTP client could not be built.
    Client(reqwest::Error),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Network(_) => f.write_str("the network settings could not be loaded"),
            SessionError::Client(_) => f.write_str("cannot build the HTTP client"),
        }
    }
}

impl std::error::Error for SessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SessionError::Network(e) => Some(e),
            SessionError::Client(e) => Some(e),
        }
    }
}

/// Builds the client and the install parameters an update of `receipt_path` / `current_exe`
/// runs with.
pub fn session(
    config: &Config,
    receipt_path: PathBuf,
    current_exe: PathBuf,
) -> Result<Session, SessionError> {
    let network = config.loaded_network(None).map_err(SessionError::Network)?;
    let client = build_client(&network).map_err(SessionError::Client)?;
    Ok(Session {
        client,
        params: Params {
            download_base: release_index::DEFAULT_DOWNLOAD_BASE,
            receipt_path,
            current_exe,
            target: env!("FONTAINE_BUILD_TARGET"),
            keys: TrustedKeys::embedded(),
        },
    })
}

pub fn run(
    args: &crate::cli::UpdateArgs,
    config: &Config,
    dirs: &fontaine_sdk::core::dirs::Dirs,
    host: &crate::Host,
) -> ExitCode {
    if args.rollback {
        return run_rollback(dirs, host);
    }
    let (Some(receipt_path), Ok(current_exe)) =
        (receipt::receipt_path(&*host.env), std::env::current_exe())
    else {
        let e = unknown_install();
        print_error(&e);
        return ExitCode::from(e.exit_code());
    };
    let session = match session(config, receipt_path, current_exe) {
        Ok(session) => session,
        Err(e) => {
            eprintln!("fontaine: {}", chain(&e));
            return ExitCode::from(crate::EXIT_CONFIG);
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("fontaine: cannot start the async runtime: {}", chain(&e));
            return ExitCode::from(1);
        }
    };
    exit_for(runtime.block_on(update(&session.client, &session.params)))
}

fn run_rollback(dirs: &fontaine_sdk::core::dirs::Dirs, host: &crate::Host) -> ExitCode {
    if cfg!(windows) {
        eprintln!("fontaine: {ROLLBACK_REFUSAL}");
        return ExitCode::from(1);
    }
    let (Some(receipt_path), Ok(current_exe)) =
        (receipt::receipt_path(&*host.env), std::env::current_exe())
    else {
        let e = unknown_install();
        print_error(&e);
        return ExitCode::from(e.exit_code());
    };
    match rollback(&receipt_path, &current_exe, &dirs.data) {
        Ok(Rollback::Restored {
            channel,
            from,
            to,
            receipt_warning,
        }) => {
            if let Some(why) = receipt_warning {
                eprintln!(
                    "fontaine: warning: the binary was restored but the install receipt was not \
                     updated: {why}"
                );
            }
            println!("fontaine: rolled back from {from} to {to} ({channel} channel)");
            ExitCode::SUCCESS
        }
        Ok(Rollback::NothingToRestore(why)) => {
            println!("fontaine: {why}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            print_error(&e);
            ExitCode::from(e.exit_code())
        }
    }
}

fn exit_for(result: Result<Outcome, UpdateError>) -> ExitCode {
    match result {
        Ok(outcome) => {
            if let Outcome::Updated {
                receipt_warning: Some(why),
                ..
            } = &outcome
            {
                eprintln!(
                    "fontaine: warning: the binary was replaced but the install receipt was not \
                     updated: {why}"
                );
            }
            println!("fontaine: {}", outcome.report());
            ExitCode::SUCCESS
        }
        Err(e) => {
            print_error(&e);
            ExitCode::from(e.exit_code())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use release_index::SemVer;

    #[test]
    fn a_missing_release_pointer_is_retryable() {
        let pointer = index_error(release_index::IndexError::Pointer {
            url: "https://example.test".into(),
            cause: None,
        });
        assert_eq!(pointer.exit_code(), EXIT_UPDATE_NETWORK);
    }

    fn release(build: Build, tag: &str) -> Release {
        Release {
            tag: tag.to_string(),
            build,
            assets: Vec::new(),
        }
    }

    fn verified(channel: Channel, file: &str, version: &str) -> Verified {
        Verified {
            channel,
            file: file.to_string(),
            version: version.to_string(),
            commit: "c".to_string(),
        }
    }

    #[test]
    fn binding_must_match_channel_file_and_version() {
        let dev = release(Build::Dev(7), "dev-7");
        let ok = verified(Channel::Dev, "a.tar.xz", "0.1.0-dev.7+abcdef1");
        assert!(check_binding(Channel::Dev, &dev, "a.tar.xz", &ok).is_ok());
        let wrong_n = verified(Channel::Dev, "a.tar.xz", "0.1.0-dev.6+abcdef1");
        assert!(check_binding(Channel::Dev, &dev, "a.tar.xz", &wrong_n).is_err());
        let wrong_channel = verified(Channel::Release, "a.tar.xz", "0.1.0-dev.7+abcdef1");
        assert!(check_binding(Channel::Dev, &dev, "a.tar.xz", &wrong_channel).is_err());
        let wrong_file = verified(Channel::Dev, "b.tar.xz", "0.1.0-dev.7+abcdef1");
        assert!(check_binding(Channel::Dev, &dev, "a.tar.xz", &wrong_file).is_err());

        let rel = release(Build::Release(SemVer(1, 2, 3)), "v1.2.3");
        let ok = verified(Channel::Release, "a", "1.2.3");
        assert!(check_binding(Channel::Release, &rel, "a", &ok).is_ok());
        let old = verified(Channel::Release, "a", "1.2.2");
        assert!(check_binding(Channel::Release, &rel, "a", &old).is_err());
    }

    #[tokio::test]
    async fn a_sink_write_error_is_an_install_error_not_a_network_one() {
        use wiremock::matchers::any;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![0u8; 16]))
            .mount(&server)
            .await;
        let client = reqwest::Client::new();
        let err = download(&client, &server.uri(), 1024, |_| {
            Err(std::io::Error::other("no space left on device"))
        })
        .await
        .unwrap_err()
        .into_update_error();
        assert!(matches!(err, UpdateError::Install(_)));
        assert_eq!(err.exit_code(), 1);

        let err = download(&client, &server.uri(), 8, |_| Ok(()))
            .await
            .unwrap_err()
            .into_update_error();
        assert!(matches!(err, UpdateError::Verify(_)));
    }

    #[test]
    fn hint_names_the_channel_installer() {
        assert!(upgrade_hint(Some(Channel::Dev)).contains("download/dev/fontaine-installer.sh"));
        let release = upgrade_hint(Some(Channel::Release));
        assert!(release.contains("latest/download/fontaine-installer.sh"));
        assert!(!release.contains("download/dev/fontaine-installer.sh | sh"));
        assert!(release.contains("latest/download/fontaine-installer.ps1"));
        assert!(!release.contains("download/dev/fontaine-installer.ps1"));
        for hint in [
            upgrade_hint(Some(Channel::Release)),
            upgrade_hint(Some(Channel::Dev)),
            upgrade_hint(None),
        ] {
            assert!(hint.contains("cargo install --git"));
            assert!(hint.contains("(Linux)"));
            assert!(!hint.contains("Linux and macOS"));
        }
    }

    #[test]
    fn reports_are_one_line() {
        let updated = Outcome::Updated {
            channel: Channel::Dev,
            from: "0.1.0-dev.1+aaaaaaa".into(),
            to: "0.1.0-dev.2+bbbbbbb".into(),
            receipt_warning: None,
        };
        assert_eq!(updated.report(), "updated to dev.2 (0.1.0-dev.2+bbbbbbb)");
    }

    #[test]
    fn short_versions_are_the_label_the_interface_shows() {
        assert_eq!(short_version(Channel::Dev, "0.1.0-dev.5+bbbbbbb"), "dev.5");
        assert_eq!(short_version(Channel::Dev, "dev-5"), "dev.5");
        assert_eq!(short_version(Channel::Release, "0.2.0"), "v0.2.0");
        assert_eq!(short_version(Channel::Release, "v0.2.0"), "v0.2.0");
        assert_eq!(short_version(Channel::Dev, "whatever"), "whatever");
        assert_eq!(
            short_version(Channel::Release, "not a version"),
            "not a version"
        );
    }
}

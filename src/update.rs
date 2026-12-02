//! Self-update: version awareness, release checks, and in-place binary swap.
//!
//! ssm ships as a standalone binary (not a git checkout), so there is nothing to
//! `git pull` — the binary itself is the unit of update. We ask the GitHub
//! Releases API whether a newer tag exists and, if so, download the tarball
//! built for this exact target triple and rename it over the running executable.
//!
//! The network work never happens on the render thread. [`spawn_check`] and
//! [`spawn_apply`] run on plain std threads and hand their results back over an
//! [`mpsc`] channel, mirroring the pattern [`crate::probe`] already uses.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::config::UpdateChannel;
use anyhow::{bail, Context, Result};

/// `owner/repo` the releases are published under.
const REPO: &str = "CtrlUserKnown/ssm";
/// Public major.minor version baked in by `build.rs` from the release tag or Cargo metadata.
pub const CURRENT: &str = env!("SSM_VERSION");
/// Target triple baked in at build time; matches the release asset name.
const TARGET: &str = env!("SSM_TARGET");
/// GitHub requires a User-Agent on every API request.
const UA: &str = "ssm-updater";
const UPDATE_PUBLIC_KEY: &str = env!("SSM_UPDATE_PUBKEY");

/// A newer release than what's running, with authenticated asset URLs.
#[derive(Debug, Clone)]
pub struct UpdateInfo {
    /// The newer public version, without a leading `v` (e.g. `"1.1"`).
    pub latest: String,
    /// The version we're running now.
    pub current: String,
    /// Direct download URL for this target's `.tar.gz`.
    pub asset_url: String,
    /// Download URL for the `.sha256` sidecar, verified before we trust the blob.
    pub sha_url: String,
    /// Download URL for the Minisign signature.
    pub signature_url: String,
}

/// How this binary was installed — decides whether self-update is even allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallSource {
    /// A plain downloaded binary we may replace ourselves.
    SelfManaged,
    /// Managed by a package manager (Homebrew, etc.); defer to it.
    PackageManager(&'static str),
}

impl InstallSource {
    /// A user-facing sentence for the disabled case, or `None` when self-update
    /// is allowed.
    pub fn defer_message(&self) -> Option<String> {
        match self {
            InstallSource::SelfManaged => None,
            InstallSource::PackageManager(m) => Some(format!("update via `{m}`")),
        }
    }
}

/// Detect how ssm was installed by inspecting the running exe's path. Homebrew
/// lives under `/opt/homebrew` (Apple Silicon), `/usr/local/Cellar` (Intel), or
/// `/home/linuxbrew`. Anything else we treat as self-managed. Mirrors lazygit's
/// `GetBuildSource() != "buildBinary"` gate.
pub fn install_source() -> InstallSource {
    let exe = std::env::current_exe().unwrap_or_default();
    let p = exe.to_string_lossy();
    if p.contains("/Cellar/")
        || p.contains("/homebrew/")
        || p.contains("/linuxbrew/")
        || p.starts_with("/opt/homebrew")
    {
        return InstallSource::PackageManager("brew upgrade ssm");
    }
    InstallSource::SelfManaged
}

// ── check ───────────────────────────────────────────────────────────────────

/// Query published releases and choose the newest compatible update for channel.
pub fn check(channel: UpdateChannel) -> Result<Option<UpdateInfo>> {
    let url = format!("https://api.github.com/repos/{REPO}/releases?per_page=100");
    let releases: Vec<serde_json::Value> = ureq::get(&url)
        .set("User-Agent", UA)
        .set("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(10))
        .call()
        .context("querying GitHub releases")?
        .into_json()
        .context("parsing releases JSON")?;

    Ok(select_update(&releases, CURRENT, TARGET, channel))
}

/// Spawn [`check`] on a background thread; drain the result off the channel from
/// the render loop. The check is skipped (thread still sends `Ok(None)`) when the
/// throttle stamp says we looked recently.
pub fn spawn_check(
    frequency_minutes: u64,
    channel: UpdateChannel,
) -> Receiver<Result<Option<UpdateInfo>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("ssm-update-check".into())
        .spawn(move || {
            if !should_check(frequency_minutes, channel) {
                let _ = tx.send(Ok(None));
                return;
            }
            let result = check(channel);
            if result.is_ok() {
                record_check(channel);
            }
            let _ = tx.send(result);
        })
        .expect("spawn update-check thread");
    rx
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct ReleaseVersion {
    major: u64,
    minor: u64,
    /// Stable public versions do not expose patch numbers. This accepts the
    /// historical three-part release tags and normalizes their patch to zero.
    beta: Option<u64>,
}

impl ReleaseVersion {
    fn parse(version: &str) -> Option<Self> {
        let (core, beta) = match version.split_once("-beta.") {
            Some((core, n)) => (core, Some(parse_version_number(n)?)),
            None => (version, None),
        };
        let parts: Vec<_> = core.split('.').collect();
        if !(parts.len() == 2 || parts.len() == 3) {
            return None;
        }
        if parts.len() == 3 {
            parse_version_number(parts[2])?;
        }
        Some(Self {
            major: parse_version_number(parts[0])?,
            minor: parse_version_number(parts[1])?,
            // Patch is accepted only to recognize pre-migration releases.
            beta,
        })
    }

    fn public(&self) -> String {
        match self.beta {
            Some(beta) => format!("{}.{}-beta.{beta}", self.major, self.minor),
            None => format!("{}.{}", self.major, self.minor),
        }
    }
}

fn parse_version_number(value: &str) -> Option<u64> {
    if value.is_empty() || (value.len() > 1 && value.starts_with('0')) {
        return None;
    }
    value.parse().ok()
}

impl Ord for ReleaseVersion {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor)
            .cmp(&(other.major, other.minor))
            .then_with(|| match (self.beta, other.beta) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => a.cmp(&b),
            })
    }
}

impl PartialOrd for ReleaseVersion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn is_newer(latest: &str, current: &str) -> bool {
    match (ReleaseVersion::parse(latest), ReleaseVersion::parse(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

fn parse_release_version(tag: &str) -> Option<ReleaseVersion> {
    ReleaseVersion::parse(tag.strip_prefix('v')?)
}

fn select_update(
    releases: &[serde_json::Value],
    current: &str,
    target: &str,
    channel: UpdateChannel,
) -> Option<UpdateInfo> {
    releases
        .iter()
        .filter_map(|release| {
            if release["draft"].as_bool().unwrap_or(true) {
                return None;
            }
            let prerelease = release["prerelease"].as_bool().unwrap_or(false);
            if prerelease && channel == UpdateChannel::Stable {
                return None;
            }
            let tag = release["tag_name"].as_str()?;
            let version = parse_release_version(tag)?;
            if !is_newer(&version.public(), current) {
                return None;
            }
            let assets = release["assets"].as_array()?;
            let archive = format!("ssm-{target}.tar.gz");
            let archive_url = asset_url(assets, &archive)?;
            let sha_url = asset_url(assets, &format!("{archive}.sha256"))?;
            let signature_url = asset_url(assets, &format!("{archive}.minisig"))?;
            let latest = version.public();
            Some((
                version,
                UpdateInfo {
                    latest,
                    current: current.to_string(),
                    asset_url: archive_url,
                    sha_url,
                    signature_url,
                },
            ))
        })
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, info)| info)
}

fn asset_url(assets: &[serde_json::Value], name: &str) -> Option<String> {
    assets.iter().find_map(|asset| {
        (asset["name"].as_str()? == name)
            .then(|| asset["browser_download_url"].as_str().map(str::to_owned))
            .flatten()
    })
}

// ── apply ────────────────────────────────────────────────────────────────────

/// Download the release tarball, verify its checksum, extract the `ssm` binary,
/// and atomically replace the running executable. On Unix a running binary can
/// be `rename`d over (the open inode stays valid), so this is safe live.
pub fn apply(info: &UpdateInfo) -> Result<()> {
    // 1. Download the tarball into memory.
    let mut buf = Vec::new();
    ureq::get(&info.asset_url)
        .set("User-Agent", UA)
        .timeout(Duration::from_secs(60))
        .call()
        .context("downloading release")?
        .into_reader()
        .read_to_end(&mut buf)
        .context("reading release bytes")?;

    // 2. Verify the .sha256 sidecar before trusting a single byte of it.
    verify_sha256(&buf, &info.sha_url).context("verifying download checksum")?;
    verify_minisign(&buf, &info.signature_url).context("authenticating release signature")?;

    // 3. Extract ssm-<target>/ssm from the tarball.
    let new_bin = extract_ssm_binary(&buf).context("extracting ssm binary from tarball")?;

    // 4. Write next to the current exe, chmod, de-quarantine, then rename over it.
    let exe = std::env::current_exe().context("locating current executable")?;
    let dir = exe.parent().context("executable has no parent dir")?;
    let tmp = dir.join(".ssm.update.tmp");
    std::fs::write(&tmp, &new_bin).with_context(|| format!("writing {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .context("setting exec permissions")?;
    }
    strip_quarantine(&tmp);
    std::fs::rename(&tmp, &exe).with_context(|| {
        // Clean up the temp file if the swap fails (e.g. cross-device, read-only).
        let _ = std::fs::remove_file(&tmp);
        format!("replacing {}", exe.display())
    })?;
    Ok(())
}

/// Spawn [`apply`] on a background thread so the download doesn't block the UI.
/// The single-shot channel yields the outcome once the swap finishes.
pub fn spawn_apply(info: UpdateInfo) -> Receiver<Result<()>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("ssm-update-apply".into())
        .spawn(move || {
            let _ = tx.send(apply(&info));
        })
        .expect("spawn update-apply thread");
    rx
}

/// Fetch the `.sha256` sidecar and confirm it matches the downloaded bytes.
fn verify_sha256(bytes: &[u8], sha_url: &str) -> Result<()> {
    use sha2::{Digest, Sha256};

    let sidecar = ureq::get(sha_url)
        .set("User-Agent", UA)
        .timeout(Duration::from_secs(15))
        .call()
        .context("downloading checksum")?
        .into_string()
        .context("reading checksum")?;

    // Sidecar format is `<hex>  <filename>`; take the first whitespace token.
    let expected = sidecar
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_lowercase();
    if expected.len() != 64 {
        bail!("malformed checksum sidecar");
    }

    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let actual = hex_lower(&hasher.finalize());

    if actual != expected {
        bail!("checksum mismatch (expected {expected}, got {actual})");
    }
    Ok(())
}

fn verify_minisign(bytes: &[u8], signature_url: &str) -> Result<()> {
    if UPDATE_PUBLIC_KEY.trim().is_empty() {
        bail!("this build has no pinned release verification key");
    }
    let signature = ureq::get(signature_url)
        .set("User-Agent", UA)
        .timeout(Duration::from_secs(15))
        .call()
        .context("downloading release signature")?
        .into_string()
        .context("reading release signature")?;
    verify_minisign_data(bytes, &signature, UPDATE_PUBLIC_KEY.trim())
}

fn verify_minisign_data(bytes: &[u8], signature: &str, public_key: &str) -> Result<()> {
    use minisign_verify::{PublicKey, Signature};
    let key = PublicKey::from_base64(public_key).context("decoding pinned release key")?;
    let signature = Signature::decode(signature).context("decoding Minisign signature")?;
    key.verify(bytes, &signature, false)
        .context("release signature did not verify")
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Pull `ssm-<target>/ssm` (or any entry whose file name is `ssm`) out of the
/// gzip'd tarball and return its bytes.
fn extract_ssm_binary(tar_gz: &[u8]) -> Result<Vec<u8>> {
    let decoder = flate2::read::GzDecoder::new(tar_gz);
    let mut archive = tar::Archive::new(decoder);
    for entry in archive.entries().context("reading tar entries")? {
        let mut entry = entry.context("reading tar entry")?;
        let path = entry.path().context("entry path")?.into_owned();
        if path.file_name().and_then(|n| n.to_str()) == Some("ssm") {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).context("reading ssm bytes")?;
            return Ok(bytes);
        }
    }
    bail!("tarball did not contain an `ssm` binary");
}

/// Clear the macOS quarantine attribute so Gatekeeper doesn't block the swapped
/// binary. No-op everywhere else.
fn strip_quarantine(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("xattr")
            .args(["-d", "com.apple.quarantine"])
            .arg(path)
            .status();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
    }
}

// ── throttle stamp ───────────────────────────────────────────────────────────

/// `~/.config/ssm/.update_stamp` (or `$DOTS_SSM_DIR/.update_stamp`) — the unix
/// timestamp of the last check, so we don't hit the API on every launch.
fn stamp_path(channel: UpdateChannel) -> PathBuf {
    let filename = match channel {
        UpdateChannel::Stable => ".update_stamp",
        UpdateChannel::Beta => ".update_stamp_beta",
    };
    if let Ok(dir) = std::env::var("DOTS_SSM_DIR") {
        return PathBuf::from(dir).join(filename);
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(".config/ssm")
        .join(filename)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// True when at least `frequency_minutes` have elapsed since the last recorded
/// check (or when there's no stamp yet).
fn should_check(frequency_minutes: u64, channel: UpdateChannel) -> bool {
    let last = std::fs::read_to_string(stamp_path(channel))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok());
    match last {
        Some(t) => now_secs().saturating_sub(t) >= frequency_minutes.saturating_mul(60),
        None => true,
    }
}

/// Record "checked just now" so the next launch respects the throttle.
fn record_check(channel: UpdateChannel) {
    let path = stamp_path(channel);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, now_secs().to_string());
}

// ── tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;

    #[test]
    fn newer_versions_compare_numerically() {
        assert!(is_newer("1.1", "1.0"));
        assert!(is_newer("1.10", "1.9")); // not lexicographic
        assert!(is_newer("2.0", "1.99"));
        assert!(!is_newer("1.0", "1.0"));
        assert!(!is_newer("0.9", "1.0"));
    }

    #[test]
    fn beta_versions_sort_before_stable_and_by_beta_number() {
        assert!(is_newer("1.1-beta.2", "1.1-beta.1"));
        assert!(is_newer("1.1-beta.10", "1.1-beta.2"));
        assert!(is_newer("1.1", "1.1-beta.10"));
        assert!(!is_newer("1.1-beta.1", "1.1"));
    }

    #[test]
    fn legacy_three_part_tags_normalize_to_public_versions() {
        assert_eq!(
            parse_release_version("v1.0.0").unwrap().public(),
            "1.0"
        );
        assert_eq!(
            parse_release_version("v1.1.0-beta.2").unwrap().public(),
            "1.1-beta.2"
        );
        assert!(is_newer("1.1", "1.0.0"));
        assert!(!is_newer("1.0", "1.0.0"));
    }

    fn release(tag: &str, prerelease: bool, draft: bool, target: &str) -> serde_json::Value {
        let archive = format!("ssm-{target}.tar.gz");
        serde_json::json!({
            "tag_name": tag,
            "prerelease": prerelease,
            "draft": draft,
            "assets": [
                { "name": archive, "browser_download_url": format!("https://example.test/{tag}/{archive}") },
                { "name": format!("{archive}.sha256"), "browser_download_url": format!("https://example.test/{tag}/{archive}.sha256") },
                { "name": format!("{archive}.minisig"), "browser_download_url": format!("https://example.test/{tag}/{archive}.minisig") }
            ]
        })
    }

    #[test]
    fn stable_channel_ignores_prereleases_and_picks_highest_stable() {
        let releases = vec![
            release("v1.3-beta.2", true, false, "x86_64-unknown-linux-gnu"),
            release("v1.2", false, false, "x86_64-unknown-linux-gnu"),
            release("v1.1", false, false, "x86_64-unknown-linux-gnu"),
            release("v1.0.0", false, false, "x86_64-unknown-linux-gnu"),
        ];
        let found = select_update(
            &releases,
            "1.0",
            "x86_64-unknown-linux-gnu",
            UpdateChannel::Stable,
        )
        .unwrap();
        assert_eq!(found.latest, "1.2");
    }

    #[test]
    fn beta_channel_includes_stable_and_prerelease_versions() {
        let releases = vec![
            release("v1.3-beta.2", true, false, "x86_64-unknown-linux-gnu"),
            release("v1.2", false, false, "x86_64-unknown-linux-gnu"),
        ];
        let found = select_update(
            &releases,
            "1.0",
            "x86_64-unknown-linux-gnu",
            UpdateChannel::Beta,
        )
        .unwrap();
        assert_eq!(found.latest, "1.3-beta.2");
    }

    #[test]
    fn release_selection_skips_drafts_invalid_tags_and_incomplete_assets() {
        let mut incomplete = release("v1.4", false, false, "other-target");
        incomplete["assets"] = serde_json::json!([]);
        let releases = vec![
            release("v9.0.0", false, true, "x86_64-unknown-linux-gnu"),
            release("not-a-version", false, false, "x86_64-unknown-linux-gnu"),
            incomplete,
            release("v1.2", false, false, "x86_64-unknown-linux-gnu"),
        ];
        let found = select_update(
            &releases,
            "1.0",
            "x86_64-unknown-linux-gnu",
            UpdateChannel::Stable,
        )
        .unwrap();
        assert_eq!(found.latest, "1.2");
        assert!(parse_release_version("1.2").is_none());
        assert!(parse_release_version("v01.2").is_none());
    }

    #[test]
    fn minisign_accepts_valid_and_rejects_tampered_data() {
        let key = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
        let signature = "untrusted comment: signature from minisign secret key\n\
RUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=\n\
trusted comment: timestamp:1556193335\tfile:test\n\
y/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==";
        assert!(verify_minisign_data(b"test", signature, key).is_ok());
        assert!(verify_minisign_data(b"tampered", signature, key).is_err());
    }

    #[test]
    fn sha256_verification_roundtrips() {
        // Hash a known blob and confirm hex_lower matches the sidecar token path.
        use sha2::{Digest, Sha256};
        let blob = b"hello ssm";
        let mut h = Sha256::new();
        h.update(blob);
        let digest = hex_lower(&h.finalize());
        assert_eq!(digest.len(), 64);
        // Same bytes → same digest; a flipped byte → different.
        let mut h2 = Sha256::new();
        h2.update(b"hello ssn");
        assert_ne!(digest, hex_lower(&h2.finalize()));
    }

    #[test]
    fn extract_finds_the_ssm_binary() {
        // Build a tiny in-memory tarball: ssm-<target>/ssm + a stray README.
        let mut tar_buf = Vec::new();
        {
            let enc = GzEncoder::new(&mut tar_buf, Compression::default());
            let mut builder = tar::Builder::new(enc);

            let payload = b"#!fake-ssm-binary";
            let mut header = tar::Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "ssm-x86_64/ssm", &payload[..])
                .unwrap();

            let readme = b"docs";
            let mut h2 = tar::Header::new_gnu();
            h2.set_size(readme.len() as u64);
            h2.set_cksum();
            builder
                .append_data(&mut h2, "ssm-x86_64/README.md", &readme[..])
                .unwrap();

            builder.into_inner().unwrap().finish().unwrap();
        }

        let extracted = extract_ssm_binary(&tar_buf).unwrap();
        assert_eq!(extracted, b"#!fake-ssm-binary");
    }

    #[test]
    fn extract_errors_without_ssm_entry() {
        let mut tar_buf = Vec::new();
        {
            let enc = GzEncoder::new(&mut tar_buf, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let data = b"nothing here";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, "other/file.txt", &data[..])
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        assert!(extract_ssm_binary(&tar_buf).is_err());
    }

    #[test]
    fn defer_message_only_for_package_manager() {
        assert!(InstallSource::SelfManaged.defer_message().is_none());
        assert!(InstallSource::PackageManager("brew upgrade ssm")
            .defer_message()
            .is_some());
    }
}

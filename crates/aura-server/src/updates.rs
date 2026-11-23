//! Over-The-Air (OTA) auto-update engine (`/api/v1/updates/*`).
//!
//! Security invariants:
//! - Only `https://` URLs (with HTTPS-only redirects) or `http://127.0.0.1` / `http://localhost`
//!   (local test servers, no redirects) are permitted for manifest checks and artifact downloads.
//! - Downloaded update archives are verified against the manifest's exact SHA-256 hex digest using
//!   pure-Rust `sha2::Sha256` + constant-time comparison, failing closed on any mismatch.
//! - Tar entries are inspected before extraction to reject path traversal (`..`), absolute paths,
//!   backslashes, embedded newlines, symlinks, hardlinks, device nodes, FIFOs, and any path outside
//!   `AURA.app`.

use crate::api::blocking;
use crate::util::{bad, conflict, ct_eq, err, now_rfc3339, read_plain_file};
use crate::AppState;
use aura_core::{fsx, sanitize};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::process::Command;

type St = State<Arc<AppState>>;

pub const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/aura-lab-wm/project-aura-ai/releases/latest/download/latest.json";
const DEFAULT_APP_VERSION: &str = "0.9.0";
const MAX_STATE_BYTES: u64 = 512 * 1024;
const MAX_MANIFEST_BYTES: usize = 2 * 1024 * 1024;
const MAX_DOWNLOAD_BYTES: &str = "536870912"; // 512 MiB
const MAX_URL_LEN: usize = 2048;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateStatusDoc {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub channel: String,
    pub auto_check: bool,
    pub manifest_url: String,
    pub checked_at: Option<String>,
    pub notes: Option<String>,
    pub download_url: Option<String>,
    pub sha256: Option<String>,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedUpdateState {
    #[serde(default = "default_channel")]
    channel: String,
    #[serde(default = "default_true")]
    auto_check: bool,
    #[serde(default)]
    latest_version: Option<String>,
    #[serde(default)]
    checked_at: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default = "default_idle")]
    status: String,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    staged_version: Option<String>,
}

impl Default for PersistedUpdateState {
    fn default() -> Self {
        Self {
            channel: default_channel(),
            auto_check: true,
            latest_version: None,
            checked_at: None,
            notes: None,
            download_url: None,
            sha256: None,
            status: default_idle(),
            error: None,
            staged_version: None,
        }
    }
}

fn default_channel() -> String {
    "stable".to_string()
}

fn default_true() -> bool {
    true
}

fn default_idle() -> String {
    "idle".to_string()
}

#[derive(Debug, Deserialize)]
pub struct UpdatePrefsBody {
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    auto_check: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct OtaManifest {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    platforms: BTreeMap<String, OtaPlatform>,
}

#[derive(Debug, Deserialize)]
struct OtaPlatform {
    url: String,
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreIdent {
    Num(u64),
    Alpha(String),
}

impl Ord for PreIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (PreIdent::Num(a), PreIdent::Num(b)) => a.cmp(b),
            (PreIdent::Num(_), PreIdent::Alpha(_)) => Ordering::Less,
            (PreIdent::Alpha(_), PreIdent::Num(_)) => Ordering::Greater,
            (PreIdent::Alpha(a), PreIdent::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    prerelease: Option<Vec<PreIdent>>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        let s = s
            .strip_prefix('v')
            .or_else(|| s.strip_prefix('V'))
            .unwrap_or(s);
        if s.is_empty() {
            return Err("empty version string".to_string());
        }
        // Build metadata (+...) does not affect version precedence.
        let without_build = s.split('+').next().unwrap_or(s);
        let (core, pre_str) = match without_build.split_once('-') {
            Some((c, p)) => {
                if p.is_empty() {
                    return Err(format!("empty prerelease in version {raw:?}"));
                }
                (c, Some(p))
            }
            None => (without_build, None),
        };
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() < 2 || parts.len() > 3 {
            return Err(format!("invalid semver core {raw:?}"));
        }
        let parse_num = |p: &str| -> Result<u64, String> {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("invalid numeric version component {p:?}"));
            }
            p.parse::<u64>()
                .map_err(|_| format!("version component out of range: {p:?}"))
        };
        let major = parse_num(parts[0])?;
        let minor = parse_num(parts[1])?;
        let patch = if parts.len() == 3 {
            parse_num(parts[2])?
        } else {
            0
        };

        let prerelease = match pre_str {
            Some(p) => {
                let mut idents = Vec::new();
                for part in p.split('.') {
                    if part.is_empty()
                        || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    {
                        return Err(format!("invalid prerelease identifier {part:?}"));
                    }
                    if part.bytes().all(|b| b.is_ascii_digit()) {
                        let n = part
                            .parse::<u64>()
                            .map_err(|_| format!("prerelease number overflow: {part:?}"))?;
                        idents.push(PreIdent::Num(n));
                    } else {
                        idents.push(PreIdent::Alpha(part.to_string()));
                    }
                }
                Some(idents)
            }
            None => None,
        };

        Ok(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        self.prerelease.is_some()
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)) {
            Ordering::Equal => {}
            ord => return ord,
        }
        match (&self.prerelease, &other.prerelease) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => {
                for (ai, bi) in a.iter().zip(b.iter()) {
                    match ai.cmp(bi) {
                        Ordering::Equal => {}
                        ord => return ord,
                    }
                }
                a.len().cmp(&b.len())
            }
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Returns `Ok(true)` if `candidate` is strictly newer than `current` on `channel`.
pub fn is_newer_version(current: &str, candidate: &str, channel: &str) -> Result<bool, String> {
    let cur = SemVer::parse(current)?;
    let cand = SemVer::parse(candidate)?;
    if channel == "stable" && cand.is_prerelease() && !cur.is_prerelease() {
        return Ok(false);
    }
    Ok(cand > cur)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UrlKind {
    Https,
    LoopbackHttp,
}

fn validate_update_url(raw: &str) -> Result<UrlKind, String> {
    if raw.is_empty() || raw.len() > MAX_URL_LEN {
        return Err("update URL is empty or too long".to_string());
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("update URL contains invalid whitespace or control characters".to_string());
    }
    let Some((scheme_raw, rest)) = raw.split_once("://") else {
        return Err(
            "update URL must include an explicit https:// or loopback http:// scheme".to_string(),
        );
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    let authority = rest.split(&['/', '?', '#'][..]).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("update URL authority is missing or contains userinfo".to_string());
    }

    match scheme.as_str() {
        "https" => {
            let host = parse_host_port(authority)?;
            if host.is_empty() {
                return Err("update URL host is empty".to_string());
            }
            Ok(UrlKind::Https)
        }
        "http" => {
            let host = parse_host_port(authority)?;
            if host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost") {
                Ok(UrlKind::LoopbackHttp)
            } else {
                Err("plain http:// is only allowed for localhost or 127.0.0.1".to_string())
            }
        }
        _ => Err("only https:// or loopback http:// URLs are allowed".to_string()),
    }
}

fn parse_host_port(authority: &str) -> Result<&str, String> {
    if authority.starts_with('[') {
        let Some(end) = authority.find(']') else {
            return Err("malformed IPv6 host".to_string());
        };
        let host = &authority[..=end];
        let after = &authority[end + 1..];
        if !after.is_empty() {
            let port_str = after
                .strip_prefix(':')
                .ok_or_else(|| "invalid authority port".to_string())?;
            validate_port(port_str)?;
        }
        return Ok(host);
    }
    match authority.split_once(':') {
        Some((host, port_str)) => {
            if host.is_empty() {
                return Err("empty host".to_string());
            }
            validate_port(port_str)?;
            Ok(host)
        }
        None => Ok(authority),
    }
}

fn validate_port(port_str: &str) -> Result<u16, String> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid URL port".to_string());
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| "URL port out of range".to_string())?;
    if port == 0 {
        return Err("URL port 0 is not valid".to_string());
    }
    Ok(port)
}

fn normalize_sha256(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("manifest sha256 must be a 64-character hex digest".to_string());
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn bundle_info_plist_version() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    if exe.parent()?.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let plist_path = exe.parent()?.parent()?.join("Info.plist");
    let bytes = read_plain_file(&plist_path, 128 * 1024).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let key_idx = text.find("<key>CFBundleShortVersionString</key>")?;
    let after = &text[key_idx..];
    let start_tag = after.find("<string>")? + "<string>".len();
    let end_tag = after[start_tag..].find("</string>")?;
    let raw = after[start_tag..start_tag + end_tag].trim();
    let stripped = raw
        .strip_prefix('v')
        .or_else(|| raw.strip_prefix('V'))
        .unwrap_or(raw);
    SemVer::parse(stripped).ok()?;
    Some(stripped.to_string())
}

pub fn current_version() -> String {
    if let Ok(v) = std::env::var("AURA_APP_VERSION") {
        let t = v.trim();
        let stripped = t
            .strip_prefix('v')
            .or_else(|| t.strip_prefix('V'))
            .unwrap_or(t);
        if !stripped.is_empty() {
            return stripped.to_string();
        }
    }
    if let Some(v) = option_env!("AURA_APP_VERSION") {
        let t = v.trim();
        let stripped = t
            .strip_prefix('v')
            .or_else(|| t.strip_prefix('V'))
            .unwrap_or(t);
        if !stripped.is_empty() {
            return stripped.to_string();
        }
    }
    if let Some(v) = bundle_info_plist_version() {
        return v;
    }
    let pkg = env!("CARGO_PKG_VERSION");
    if !pkg.is_empty() && pkg != "0.1.0" {
        pkg.to_string()
    } else {
        DEFAULT_APP_VERSION.to_string()
    }
}

fn active_manifest_url() -> String {
    std::env::var("AURA_UPDATE_MANIFEST_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_MANIFEST_URL.to_string())
}

fn platform_keys() -> &'static [&'static str] {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => &["darwin-aarch64", "darwin-arm64", "macos-aarch64"],
        ("macos", "x86_64") => &["darwin-x86_64", "macos-x86_64"],
        ("linux", "x86_64") => &["linux-x86_64"],
        ("linux", "aarch64") => &["linux-aarch64"],
        ("windows", "x86_64") => &["windows-x86_64"],
        ("windows", "aarch64") => &["windows-aarch64"],
        _ => &["darwin-aarch64"],
    }
}

fn select_platform(platforms: &BTreeMap<String, OtaPlatform>) -> Option<&OtaPlatform> {
    platform_keys().iter().find_map(|k| platforms.get(*k))
}

fn updates_path(aura_home: &Path) -> PathBuf {
    aura_home.join("updates.json")
}

fn staged_app_path(aura_home: &Path) -> PathBuf {
    aura_home.join("updates").join("staged").join("AURA.app")
}

fn load_state(aura_home: &Path) -> PersistedUpdateState {
    match read_plain_file(&updates_path(aura_home), MAX_STATE_BYTES) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => PersistedUpdateState::default(),
    }
}

fn save_state(aura_home: &Path, state: &PersistedUpdateState) -> Result<(), String> {
    fsx::create_private_dir_all(aura_home).map_err(|e| format!("cannot create state dir: {e}"))?;
    let lock_file = fsx::private_open_options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(aura_home.join("updates.lock"))
        .map_err(|e| format!("cannot open updates lock: {e}"))?;
    lock_file
        .lock()
        .map_err(|e| format!("cannot lock updates state: {e}"))?;

    let mut temp = tempfile::NamedTempFile::new_in(aura_home)
        .map_err(|e| format!("cannot create updates temp file: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot set updates permissions: {e}"))?;
    }
    let bytes = serde_json::to_vec_pretty(state).map_err(|e| format!("serialize failed: {e}"))?;
    temp.write_all(&bytes)
        .and_then(|_| temp.write_all(b"\n"))
        .map_err(|e| format!("cannot write updates state: {e}"))?;
    temp.as_file()
        .sync_all()
        .map_err(|e| format!("cannot sync updates state: {e}"))?;
    let dest = updates_path(aura_home);
    temp.persist(&dest)
        .map_err(|e| format!("cannot persist updates state: {}", e.error))?;
    fsx::set_private_file(&dest).map_err(|e| format!("cannot tighten permissions: {e}"))?;
    Ok(())
}

fn to_doc(aura_home: &Path, persisted: &PersistedUpdateState) -> UpdateStatusDoc {
    let cur = current_version();
    let channel = if persisted.channel == "beta" {
        "beta".to_string()
    } else {
        "stable".to_string()
    };
    let update_available = persisted
        .latest_version
        .as_deref()
        .and_then(|latest| is_newer_version(&cur, latest, &channel).ok())
        .unwrap_or(false);

    let staged_exists = staged_app_path(aura_home).is_dir();
    let status = match persisted.status.as_str() {
        "ready_to_restart" if staged_exists && update_available => "ready_to_restart",
        "ready_to_restart" if persisted.latest_version.is_some() && !update_available => {
            "up_to_date"
        }
        "ready_to_restart" => {
            if update_available {
                "available"
            } else {
                "idle"
            }
        }
        "error" => "error",
        "downloading" => "downloading",
        "checking" => "checking",
        "available" | "up_to_date" => {
            if update_available {
                "available"
            } else if persisted.latest_version.is_some() {
                "up_to_date"
            } else {
                "idle"
            }
        }
        _ => {
            if update_available {
                "available"
            } else if persisted.latest_version.is_some() {
                "up_to_date"
            } else {
                "idle"
            }
        }
    };

    UpdateStatusDoc {
        current_version: cur,
        latest_version: persisted.latest_version.clone(),
        update_available,
        channel,
        auto_check: persisted.auto_check,
        manifest_url: active_manifest_url(),
        checked_at: persisted.checked_at.clone(),
        notes: persisted.notes.clone(),
        download_url: persisted.download_url.clone(),
        sha256: persisted.sha256.clone(),
        status: status.to_string(),
        error: persisted.error.clone(),
    }
}

async fn curl_fetch_bytes(url: &str, kind: UrlKind) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new("curl");
    cmd.args(["-fsS", "--connect-timeout", "10", "--max-time", "30"]);
    cmd.args(["--max-filesize", &MAX_MANIFEST_BYTES.to_string()]);
    match kind {
        UrlKind::Https => {
            cmd.args([
                "-L",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--max-redirs",
                "5",
            ]);
        }
        UrlKind::LoopbackHttp => {
            cmd.args(["--proto", "=http", "--max-redirs", "0"]);
        }
    }
    cmd.args(["-H", "Accept: application/json", "-A", "AURA-Updater/1.0"]);
    cmd.arg("--").arg(url);

    let out = cmd
        .output()
        .await
        .map_err(|e| format!("failed to run curl: {e}"))?;
    if !out.status.success() {
        let stderr = sanitize::clean_trunc(&String::from_utf8_lossy(&out.stderr), 200);
        return Err(if stderr.is_empty() {
            format!("manifest fetch failed (exit {:?})", out.status.code())
        } else {
            format!("manifest fetch failed: {stderr}")
        });
    }
    if out.stdout.len() > MAX_MANIFEST_BYTES {
        return Err("manifest response exceeds size limit".to_string());
    }
    Ok(out.stdout)
}

async fn curl_download_file(url: &str, kind: UrlKind, dest: &Path) -> Result<(), String> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsS",
        "--connect-timeout",
        "15",
        "--max-time",
        "600",
        "--max-filesize",
        MAX_DOWNLOAD_BYTES,
    ]);
    match kind {
        UrlKind::Https => {
            cmd.args([
                "-L",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--max-redirs",
                "5",
            ]);
        }
        UrlKind::LoopbackHttp => {
            cmd.args(["--proto", "=http", "--max-redirs", "0"]);
        }
    }
    cmd.args(["-A", "AURA-Updater/1.0", "-o"]);
    cmd.arg(dest);
    cmd.arg("--").arg(url);

    let out = cmd
        .output()
        .await
        .map_err(|e| format!("failed to run curl: {e}"))?;
    if !out.status.success() {
        let stderr = sanitize::clean_trunc(&String::from_utf8_lossy(&out.stderr), 200);
        return Err(if stderr.is_empty() {
            format!("download failed (exit {:?})", out.status.code())
        } else {
            format!("download failed: {stderr}")
        });
    }
    Ok(())
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("cannot open downloaded file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("cannot read downloaded file: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Validate `tar -tzf` and `tar -tvzf` listings before extracting: rejects traversal (`..`),
/// absolute paths, backslashes, NUL bytes, non-regular/non-dir types (symlinks, hardlinks, devices,
/// FIFOs), line-count mismatches (embedded newlines), and paths outside `AURA.app`.
pub fn validate_tar_listings(tzf: &str, tvzf: &str) -> Result<(), String> {
    let paths: Vec<&str> = tzf.lines().filter(|l| !l.is_empty()).collect();
    let details: Vec<&str> = tvzf.lines().filter(|l| !l.is_empty()).collect();
    if paths.is_empty() {
        return Err("archive is empty".to_string());
    }
    if paths.len() != details.len() {
        return Err("archive listing has malformed entry names".to_string());
    }
    for line in &details {
        let kind = line.chars().next().unwrap_or(' ');
        if kind != '-' && kind != 'd' {
            return Err(format!("archive contains disallowed entry type ({kind})"));
        }
    }
    let mut saw_app = false;
    for raw in paths {
        if raw.contains('\0') || raw.contains('\r') || raw.contains('\\') {
            return Err("archive entry contains illegal characters".to_string());
        }
        if raw.starts_with('/') {
            return Err("archive contains absolute path".to_string());
        }
        let cleaned = raw.strip_prefix("./").unwrap_or(raw);
        if cleaned.is_empty() || cleaned == "." {
            continue;
        }
        let mut parts = cleaned.split('/').filter(|p| !p.is_empty());
        let Some(first) = parts.next() else {
            continue;
        };
        if first != "AURA.app" {
            return Err(format!("archive entry {raw:?} is outside AURA.app"));
        }
        saw_app = true;
        for part in std::iter::once(first).chain(parts) {
            if part == ".." || part == "." {
                return Err(format!("archive entry {raw:?} contains path traversal"));
            }
        }
    }
    if !saw_app {
        return Err("archive does not contain AURA.app".to_string());
    }
    Ok(())
}

fn verify_extracted_tree_no_symlinks(root: &Path) -> Result<(), String> {
    let meta =
        std::fs::symlink_metadata(root).map_err(|e| format!("cannot stat extracted tree: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err("extracted archive contains a symlink".to_string());
    }
    if meta.is_dir() {
        for entry in std::fs::read_dir(root).map_err(|e| format!("cannot read dir: {e}"))? {
            let entry = entry.map_err(|e| format!("cannot read dir entry: {e}"))?;
            verify_extracted_tree_no_symlinks(&entry.path())?;
        }
    } else if !meta.is_file() {
        return Err("extracted archive contains a non-regular file".to_string());
    }
    Ok(())
}

fn verify_and_stage_tarball(
    aura_home: &Path,
    archive_path: &Path,
    expected_sha: &str,
) -> Result<(), String> {
    let actual_sha = sha256_file(archive_path)?;
    if !ct_eq(&actual_sha, expected_sha) {
        return Err(format!(
            "SHA-256 checksum mismatch (expected {}, got {})",
            &expected_sha[..12],
            &actual_sha[..12]
        ));
    }

    let list_tzf = std::process::Command::new("tar")
        .arg("-tzf")
        .arg(archive_path)
        .output()
        .map_err(|e| format!("failed to inspect tar archive: {e}"))?;
    if !list_tzf.status.success() {
        return Err("invalid tar.gz archive".to_string());
    }
    let list_tvzf = std::process::Command::new("tar")
        .arg("-tvzf")
        .arg(archive_path)
        .output()
        .map_err(|e| format!("failed to inspect tar metadata: {e}"))?;
    if !list_tvzf.status.success() {
        return Err("invalid tar.gz archive metadata".to_string());
    }

    let tzf_str =
        std::str::from_utf8(&list_tzf.stdout).map_err(|_| "archive paths are not valid UTF-8")?;
    let tvzf_str = std::str::from_utf8(&list_tvzf.stdout)
        .map_err(|_| "archive metadata is not valid UTF-8")?;
    validate_tar_listings(tzf_str, tvzf_str)?;

    let tmp_base = aura_home.join("updates").join("tmp");
    fsx::create_private_dir_all(&tmp_base)
        .map_err(|e| format!("cannot create updates tmp dir: {e}"))?;
    let extract_holder = tempfile::Builder::new()
        .prefix("extract-")
        .tempdir_in(&tmp_base)
        .map_err(|e| format!("cannot create extract staging dir: {e}"))?;

    let extract_out = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(archive_path)
        .arg("-C")
        .arg(extract_holder.path())
        .output()
        .map_err(|e| format!("failed to extract update archive: {e}"))?;
    if !extract_out.status.success() {
        let stderr = sanitize::clean_trunc(&String::from_utf8_lossy(&extract_out.stderr), 160);
        return Err(format!("archive extraction failed: {stderr}"));
    }

    let extracted_app = extract_holder.path().join("AURA.app");
    let app_meta = std::fs::symlink_metadata(&extracted_app)
        .map_err(|_| "extracted archive did not produce AURA.app".to_string())?;
    if app_meta.file_type().is_symlink() || !app_meta.is_dir() {
        return Err("extracted AURA.app is not a directory".to_string());
    }
    verify_extracted_tree_no_symlinks(&extracted_app)?;

    let staged_root = aura_home.join("updates").join("staged");
    fsx::create_private_dir_all(&staged_root)
        .map_err(|e| format!("cannot create staged directory: {e}"))?;
    let staged_app = staged_root.join("AURA.app");
    if staged_app.exists() {
        std::fs::remove_dir_all(&staged_app)
            .map_err(|e| format!("cannot clear previous staged update: {e}"))?;
    }
    std::fs::rename(&extracted_app, &staged_app)
        .map_err(|e| format!("cannot stage AURA.app: {e}"))?;
    Ok(())
}

/// `GET /api/v1/updates/status`
pub async fn status(State(st): St) -> Result<Json<UpdateStatusDoc>, Response> {
    let doc = blocking(move || {
        let persisted = load_state(&st.home);
        to_doc(&st.home, &persisted)
    })
    .await?;
    Ok(Json(doc))
}

/// `POST /api/v1/updates/prefs`
pub async fn prefs(
    State(st): St,
    Json(body): Json<UpdatePrefsBody>,
) -> Result<Json<UpdateStatusDoc>, Response> {
    if let Some(ref ch) = body.channel {
        if ch != "stable" && ch != "beta" {
            return Err(bad("channel must be \"stable\" or \"beta\""));
        }
    }
    let doc = blocking(move || {
        let mut persisted = load_state(&st.home);
        if let Some(ch) = body.channel {
            persisted.channel = ch;
        }
        if let Some(auto) = body.auto_check {
            persisted.auto_check = auto;
        }
        save_state(&st.home, &persisted).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok::<_, Response>(to_doc(&st.home, &persisted))
    })
    .await??;
    Ok(Json(doc))
}

/// `POST /api/v1/updates/check`
pub async fn check(State(st): St, body: Bytes) -> Result<Json<UpdateStatusDoc>, Response> {
    if !body.is_empty() {
        let _: serde_json::Value =
            serde_json::from_slice(&body).map_err(|_| bad("invalid JSON body"))?;
    }
    let Ok(_guard) = st.update_op.try_lock() else {
        return Err(conflict("an update check or download is already running"));
    };

    let manifest_url = active_manifest_url();
    let url_kind = validate_update_url(&manifest_url).map_err(bad)?;

    let mut persisted = {
        let home = st.home.clone();
        blocking(move || load_state(&home)).await?
    };

    let fetch_res = curl_fetch_bytes(&manifest_url, url_kind).await;
    let cur = current_version();
    let now = now_rfc3339();

    match fetch_res {
        Ok(bytes) => match serde_json::from_slice::<OtaManifest>(&bytes) {
            Ok(manifest) => {
                let ver_raw = manifest.version.trim();
                let ver_clean = ver_raw
                    .strip_prefix('v')
                    .or_else(|| ver_raw.strip_prefix('V'))
                    .unwrap_or(ver_raw)
                    .to_string();
                match is_newer_version(&cur, &ver_clean, &persisted.channel) {
                    Ok(avail) => {
                        let plat = select_platform(&manifest.platforms);
                        let sha = plat
                            .and_then(|p| p.sha256.as_deref())
                            .map(|s| s.trim().to_ascii_lowercase())
                            .filter(|s| !s.is_empty());
                        let notes = manifest
                            .notes
                            .map(|n| sanitize::clean_trunc(n.trim(), 8192))
                            .filter(|n| !n.is_empty());
                        let has_plat = plat.is_some();
                        persisted.latest_version = Some(ver_clean);
                        persisted.checked_at = Some(now);
                        persisted.notes = notes;
                        persisted.download_url = plat.map(|p| p.url.trim().to_string());
                        persisted.sha256 = sha;
                        persisted.error = None;
                        let staged_same = persisted.status == "ready_to_restart"
                            && persisted.staged_version.as_deref()
                                == persisted.latest_version.as_deref()
                            && staged_app_path(&st.home).is_dir();
                        persisted.status = if staged_same && avail && has_plat {
                            "ready_to_restart".to_string()
                        } else if avail && has_plat {
                            "available".to_string()
                        } else {
                            "up_to_date".to_string()
                        };
                    }
                    Err(e) => {
                        persisted.checked_at = Some(now);
                        persisted.status = "error".to_string();
                        persisted.error = Some(sanitize::clean_trunc(&e, 240));
                    }
                }
            }
            Err(e) => {
                persisted.checked_at = Some(now);
                persisted.status = "error".to_string();
                persisted.error = Some(sanitize::clean_trunc(
                    &format!("invalid update manifest JSON: {e}"),
                    240,
                ));
            }
        },
        Err(e) => {
            persisted.checked_at = Some(now);
            persisted.status = "error".to_string();
            persisted.error = Some(sanitize::clean_trunc(&e, 240));
        }
    }

    let home = st.home.clone();
    let doc = blocking(move || {
        // Re-read channel & auto_check so concurrent /updates/prefs writes are never clobbered.
        let latest_prefs = load_state(&home);
        persisted.channel = latest_prefs.channel;
        persisted.auto_check = latest_prefs.auto_check;
        save_state(&home, &persisted).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok::<_, Response>(to_doc(&home, &persisted))
    })
    .await??;
    Ok(Json(doc))
}

/// `POST /api/v1/updates/apply`
pub async fn apply(State(st): St, body: Bytes) -> Result<Json<UpdateStatusDoc>, Response> {
    if !body.is_empty() {
        let _: serde_json::Value =
            serde_json::from_slice(&body).map_err(|_| bad("invalid JSON body"))?;
    }
    let Ok(_guard) = st.update_op.try_lock() else {
        return Err(conflict("an update check or download is already running"));
    };

    let home = st.home.clone();
    let mut persisted = blocking(move || load_state(&home)).await?;
    let current_doc = to_doc(&st.home, &persisted);

    if let Some(ref url) = persisted.download_url {
        // Security gate: ALWAYS validate download URL scheme/host first.
        let url_kind = validate_update_url(url).map_err(bad)?;
        if !current_doc.update_available {
            return Err(conflict("no newer update is available"));
        }
        let expected_sha = persisted
            .sha256
            .as_deref()
            .ok_or_else(|| bad("manifest is missing required sha256 checksum"))?;
        let expected_sha = normalize_sha256(expected_sha).map_err(bad)?;

        let url = url.clone();
        persisted.status = "downloading".to_string();
        persisted.error = None;
        let home_dl = st.home.clone();
        let p_dl = persisted.clone();
        blocking(move || save_state(&home_dl, &p_dl))
            .await?
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

        let tmp_dir = st.home.join("updates").join("tmp");
        let tmp_dir_clone = tmp_dir.clone();
        let temp_file = blocking(move || {
            fsx::create_private_dir_all(&tmp_dir_clone)
                .map_err(|e| format!("cannot create updates tmp dir: {e}"))?;
            tempfile::NamedTempFile::new_in(&tmp_dir_clone)
                .map_err(|e| format!("cannot create download temp file: {e}"))
        })
        .await?
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let temp_path = temp_file.path().to_path_buf();

        if let Err(dl_err) = curl_download_file(&url, url_kind, &temp_path).await {
            persisted.status = "error".to_string();
            persisted.error = Some(sanitize::clean_trunc(&dl_err, 240));
            let home_err = st.home.clone();
            let p_err = persisted.clone();
            let _ = blocking(move || save_state(&home_err, &p_err)).await;
            return Err(err(StatusCode::BAD_GATEWAY, dl_err));
        }

        let home_stage = st.home.clone();
        let stage_res = blocking(move || {
            let res = verify_and_stage_tarball(&home_stage, temp_file.path(), &expected_sha);
            drop(temp_file);
            res
        })
        .await?;

        match stage_res {
            Ok(()) => {
                persisted.status = "ready_to_restart".to_string();
                persisted.staged_version = persisted.latest_version.clone();
                persisted.error = None;
                let home_ok = st.home.clone();
                let doc = blocking(move || {
                    save_state(&home_ok, &persisted)
                        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
                    Ok::<_, Response>(to_doc(&home_ok, &persisted))
                })
                .await??;
                Ok(Json(doc))
            }
            Err(stage_err) => {
                persisted.status = "error".to_string();
                persisted.error = Some(sanitize::clean_trunc(&stage_err, 240));
                let home_err = st.home.clone();
                let p_err = persisted.clone();
                let _ = blocking(move || save_state(&home_err, &p_err)).await;
                Err(bad(stage_err))
            }
        }
    } else {
        Err(conflict("no update is available; check for updates first"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_compares_numeric_and_prerelease_versions_correctly() {
        assert!(is_newer_version("0.9.0", "0.9.1", "stable").unwrap());
        assert!(is_newer_version("0.9.0", "v0.10.0", "stable").unwrap());
        assert!(is_newer_version("0.9.9", "1.0.0", "stable").unwrap());
        assert!(!is_newer_version("0.9.0", "0.9.0", "stable").unwrap());
        assert!(!is_newer_version("0.9.1", "0.9.0", "stable").unwrap());

        // Stable channel ignores prereleases when current is stable
        assert!(!is_newer_version("0.9.0", "0.9.1-beta.1", "stable").unwrap());
        // Beta channel accepts newer prereleases
        assert!(is_newer_version("0.9.0", "0.9.1-beta.1", "beta").unwrap());
        assert!(is_newer_version("0.9.1-beta.2", "0.9.1-beta.10", "beta").unwrap());
        assert!(is_newer_version("0.9.1-beta.1", "0.9.1", "beta").unwrap());
        assert!(!is_newer_version("0.9.1", "0.9.1-beta.1", "beta").unwrap());
        // Build metadata does not change precedence
        assert!(!is_newer_version("0.9.1", "0.9.1+build.42", "stable").unwrap());

        assert!(SemVer::parse("not-a-version").is_err());
        assert!(SemVer::parse("").is_err());
    }

    #[test]
    fn url_validation_allows_https_and_loopback_http_only() {
        assert_eq!(
            validate_update_url("https://github.com/aura-lab-wm/project-aura-ai/releases/latest/download/latest.json"),
            Ok(UrlKind::Https)
        );
        assert_eq!(
            validate_update_url("http://127.0.0.1:8080/AURA.app.tar.gz"),
            Ok(UrlKind::LoopbackHttp)
        );
        assert_eq!(
            validate_update_url("http://localhost:3000/latest.json"),
            Ok(UrlKind::LoopbackHttp)
        );

        for bad_url in [
            "",
            "file:///etc/passwd",
            "ftp://example.com/a.tar.gz",
            "javascript:alert(1)",
            "http://example.com/a.tar.gz",
            "http://169.254.169.254/latest/meta-data",
            "http://127.0.0.1.evil.com/a.tar.gz",
            "http://localhost.evil.com/a.tar.gz",
            "http://127.0.0.1@evil.com/a.tar.gz",
            "https://user:pass@evil.com/a.tar.gz",
            "https://evil.com/a.tar.gz\n",
            "https://evil.com/a b.tar.gz",
            "http://127.0.0.1:0/a.tar.gz",
        ] {
            assert!(
                validate_update_url(bad_url).is_err(),
                "expected rejection for {bad_url:?}"
            );
        }
    }

    #[test]
    fn tar_listing_validation_rejects_traversal_absolute_and_symlinks() {
        let good_tzf = "AURA.app/\nAURA.app/Contents/\nAURA.app/Contents/MacOS/aura-ai\n";
        let good_tvzf = "drwxr-xr-x 0 a s 0 Nov 23 10:00 AURA.app/\ndrwxr-xr-x 0 a s 0 Nov 23 10:00 AURA.app/Contents/\n-rwxr-xr-x 0 a s 12 Nov 23 10:00 AURA.app/Contents/MacOS/aura-ai\n";
        assert!(validate_tar_listings(good_tzf, good_tvzf).is_ok());

        let dot_prefix_tzf = "./\n./AURA.app/\n./AURA.app/Contents/Info.plist\n";
        let dot_prefix_tvzf = "drwxr-xr-x 0 a s 0 Nov 23 10:00 ./\ndrwxr-xr-x 0 a s 0 Nov 23 10:00 ./AURA.app/\n-rw-r--r-- 0 a s 10 Nov 23 10:00 ./AURA.app/Contents/Info.plist\n";
        assert!(validate_tar_listings(dot_prefix_tzf, dot_prefix_tvzf).is_ok());

        assert!(validate_tar_listings("", "").is_err());
        assert!(validate_tar_listings(
            "AURA.app/../../etc/passwd\n",
            "-rw-r--r-- 0 a s 1 Nov 23 10:00 AURA.app/../../etc/passwd\n"
        )
        .is_err());
        assert!(
            validate_tar_listings("../evil\n", "-rw-r--r-- 0 a s 1 Nov 23 10:00 ../evil\n")
                .is_err()
        );
        assert!(validate_tar_listings(
            "/etc/passwd\n",
            "-rw-r--r-- 0 a s 1 Nov 23 10:00 /etc/passwd\n"
        )
        .is_err());
        assert!(validate_tar_listings(
            "outside/file\n",
            "-rw-r--r-- 0 a s 1 Nov 23 10:00 outside/file\n"
        )
        .is_err());
        assert!(validate_tar_listings(
            "AURA.app/link\n",
            "lrwxr-xr-x 0 a s 0 Nov 23 10:00 AURA.app/link -> /etc/passwd\n"
        )
        .is_err());
        assert!(validate_tar_listings(
            "AURA.app/hard\n",
            "hrw-r--r-- 0 a s 0 Nov 23 10:00 AURA.app/hard link to /etc/passwd\n"
        )
        .is_err());
    }

    #[test]
    fn sha256_verification_and_staging_fail_closed_on_mismatch_and_stage_valid_bundle() {
        let home = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let mac_dir = src.path().join("AURA.app/Contents/MacOS");
        std::fs::create_dir_all(&mac_dir).unwrap();
        std::fs::write(mac_dir.join("aura-ai"), b"binary-bytes").unwrap();

        let archive = home.path().join("bundle.tar.gz");
        let status = std::process::Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(src.path())
            .arg("AURA.app")
            .status()
            .unwrap();
        assert!(status.success());

        let actual_sha = sha256_file(&archive).unwrap();
        assert_eq!(actual_sha.len(), 64);

        // Wrong digest must fail closed and leave nothing staged.
        let wrong_sha = "0".repeat(64);
        assert!(verify_and_stage_tarball(home.path(), &archive, &wrong_sha).is_err());
        assert!(!staged_app_path(home.path()).exists());

        // Exact digest succeeds and stages AURA.app.
        verify_and_stage_tarball(home.path(), &archive, &actual_sha).unwrap();
        assert!(staged_app_path(home.path()).is_dir());
        assert_eq!(
            std::fs::read(staged_app_path(home.path()).join("Contents/MacOS/aura-ai")).unwrap(),
            b"binary-bytes"
        );
    }

    fn make_test_tarball(
        dir: &Path,
        archive_name: &str,
        entries: &[(&str, &[u8])],
    ) -> (PathBuf, String) {
        let src = tempfile::tempdir().unwrap();
        for (rel, bytes) in entries {
            let p = src.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        let archive = dir.join(archive_name);
        let mut args: Vec<String> = vec![
            "-czf".into(),
            archive.to_string_lossy().into_owned(),
            "-C".into(),
            src.path().to_string_lossy().into_owned(),
        ];
        for name in std::fs::read_dir(src.path()).unwrap() {
            let name = name.unwrap().file_name().to_string_lossy().into_owned();
            args.push(name);
        }
        let st = std::process::Command::new("tar")
            .args(&args)
            .status()
            .unwrap();
        assert!(st.success());
        let sha = sha256_file(&archive).unwrap();
        (archive, sha)
    }

    #[tokio::test]
    async fn http_updates_roundtrip_check_apply_and_security_rejections() {
        use axum::{routing::get, Router};

        let artifacts = tempfile::tempdir().unwrap();
        let (good_tar, good_sha) = make_test_tarball(
            artifacts.path(),
            "good.app.tar.gz",
            &[("AURA.app/Contents/MacOS/aura-ai", b"new-aura-binary")],
        );
        let good_bytes = std::fs::read(&good_tar).unwrap();

        let (bad_tar, bad_tar_sha) = make_test_tarball(
            artifacts.path(),
            "bad-outside.tar.gz",
            &[("outside/pwned.txt", b"evil")],
        );
        let bad_bytes = std::fs::read(&bad_tar).unwrap();

        let mock_state = Arc::new(tokio::sync::Mutex::new(serde_json::json!({})));
        let mock_state_ref = mock_state.clone();
        let good_bytes_ref = good_bytes.clone();
        let bad_bytes_ref = bad_bytes.clone();

        let mock_app = Router::new()
            .route(
                "/latest.json",
                get(move || {
                    let s = mock_state_ref.clone();
                    async move {
                        let v = s.lock().await.clone();
                        axum::Json(v)
                    }
                }),
            )
            .route(
                "/good.tar.gz",
                get(move || {
                    let b = good_bytes_ref.clone();
                    async move { b }
                }),
            )
            .route(
                "/outside.tar.gz",
                get(move || {
                    let b = bad_bytes_ref.clone();
                    async move { b }
                }),
            );

        let mock_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let mock_addr = mock_listener.local_addr().unwrap();
        let mock_handle = tokio::spawn(async move {
            let _ = axum::serve(mock_listener, mock_app).await;
        });

        let plat_key = platform_keys()[0];
        let manifest_url = format!("http://127.0.0.1:{}/latest.json", mock_addr.port());
        let good_url = format!("http://127.0.0.1:{}/good.tar.gz", mock_addr.port());
        let outside_url = format!("http://127.0.0.1:{}/outside.tar.gz", mock_addr.port());

        let prev_manifest_env = std::env::var_os("AURA_UPDATE_MANIFEST_URL");
        let prev_ver_env = std::env::var_os("AURA_APP_VERSION");
        std::env::set_var("AURA_UPDATE_MANIFEST_URL", &manifest_url);
        std::env::set_var("AURA_APP_VERSION", "0.9.0");

        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let mut cfg = crate::ServerConfig::new(repo.path().to_path_buf());
        cfg.port = 0;
        cfg.home = home.path().to_path_buf();
        cfg.claude_home = home.path().join("user");
        cfg.external_tools = false;
        cfg.warm = false;

        let (addr, token, handle) = crate::start(cfg).await.unwrap();
        let origin = format!("http://127.0.0.1:{}", addr.port());
        let cookie = format!("{}={}", crate::cookie_name(addr.port()), token);
        let client = reqwest::Client::new();

        // 1. Initial status is idle
        let st: UpdateStatusDoc = client
            .get(format!("{origin}/api/v1/updates/status"))
            .header("Cookie", &cookie)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(st.status, "idle");
        assert_eq!(st.current_version, "0.9.0");

        // 2. Prefs validation & persistence
        let bad_prefs = client
            .post(format!("{origin}/api/v1/updates/prefs"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Aura", "1")
            .json(&serde_json::json!({"channel": "nightly"}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_prefs.status(), 400);

        let prefs_doc: UpdateStatusDoc = client
            .post(format!("{origin}/api/v1/updates/prefs"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Aura", "1")
            .json(&serde_json::json!({"channel": "beta", "auto_check": false}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(prefs_doc.channel, "beta");
        assert!(!prefs_doc.auto_check);

        // 3. Disallowed scheme/host in manifest download_url is rejected with 400 on apply
        *mock_state.lock().await = serde_json::json!({
            "version": "0.9.1",
            "notes": "Evil HTTP URL",
            "platforms": {
                plat_key: {
                    "url": "http://evil.example/AURA.app.tar.gz",
                    "sha256": good_sha
                }
            }
        });
        let chk: UpdateStatusDoc = client
            .post(format!("{origin}/api/v1/updates/check"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Aura", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(chk.update_available);
        assert_eq!(chk.status, "available");

        let bad_scheme_apply = client
            .post(format!("{origin}/api/v1/updates/apply"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Aura", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_scheme_apply.status(), 400);

        // 4. SHA-256 mismatch fails closed
        *mock_state.lock().await = serde_json::json!({
            "version": "0.9.1",
            "platforms": {
                plat_key: {
                    "url": good_url,
                    "sha256": "0".repeat(64)
                }
            }
        });
        let _ = client
            .post(format!("{origin}/api/v1/updates/check"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Aura", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        let bad_sha_apply = client
            .post(format!("{origin}/api/v1/updates/apply"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Aura", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_sha_apply.status(), 400);
        assert!(!staged_app_path(home.path()).exists());

        // 5. Path outside AURA.app fails closed
        *mock_state.lock().await = serde_json::json!({
            "version": "0.9.1",
            "platforms": {
                plat_key: {
                    "url": outside_url,
                    "sha256": bad_tar_sha
                }
            }
        });
        let _ = client
            .post(format!("{origin}/api/v1/updates/check"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Aura", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        let bad_tar_apply = client
            .post(format!("{origin}/api/v1/updates/apply"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Aura", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_tar_apply.status(), 400);
        assert!(!staged_app_path(home.path()).exists());

        // 6. Valid artifact succeeds and transitions to ready_to_restart
        *mock_state.lock().await = serde_json::json!({
            "version": "0.9.1",
            "notes": "Bug fixes",
            "platforms": {
                plat_key: {
                    "url": good_url,
                    "sha256": good_sha
                }
            }
        });
        let chk2: UpdateStatusDoc = client
            .post(format!("{origin}/api/v1/updates/check"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Aura", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(chk2.update_available);
        assert_eq!(chk2.notes.as_deref(), Some("Bug fixes"));

        let ok_apply: UpdateStatusDoc = client
            .post(format!("{origin}/api/v1/updates/apply"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Aura", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ok_apply.status, "ready_to_restart");
        assert_eq!(
            std::fs::read(staged_app_path(home.path()).join("Contents/MacOS/aura-ai")).unwrap(),
            b"new-aura-binary"
        );

        match prev_manifest_env {
            Some(v) => std::env::set_var("AURA_UPDATE_MANIFEST_URL", v),
            None => std::env::remove_var("AURA_UPDATE_MANIFEST_URL"),
        }
        match prev_ver_env {
            Some(v) => std::env::set_var("AURA_APP_VERSION", v),
            None => std::env::remove_var("AURA_APP_VERSION"),
        }
        mock_handle.abort();
        handle.stop().await;
    }
}

//! Over-The-Air (OTA) auto-update engine (`/api/v1/updates/*`).
//!
//! Security invariants:
//! - Only `https://` URLs (with HTTPS-only redirects) or `http://127.0.0.1` / `http://localhost`
//!   (local test servers, no redirects) are permitted for manifest checks and artifact downloads.
//! - Downloaded update artifacts (macOS `.app.tar.gz`, Windows `.msi` / `.zip`, the Linux
//!   `.AppImage`) are verified against the manifest's exact SHA-256 hex digest using pure-Rust
//!   `sha2::Sha256` + constant-time comparison, failing closed on any mismatch.
//! - Tar entries are inspected before extraction to reject path traversal (`..`), absolute paths,
//!   backslashes, embedded newlines, symlinks, hardlinks, device nodes, FIFOs, and any path outside
//!   `Muster.app`. Windows `.msi` installers are verified against the OLE2 compound binary header,
//!   and `.zip` archives are inspected against central-directory traversal and symlinks. A Linux
//!   AppImage must carry the ELF and AppImage magic.
//!
//! What installs a verified update: on Linux, when Muster runs from an AppImage (`$APPIMAGE`), the
//! new AppImage replaces that file in one rename (checked again first), so the next start runs it
//! and the status is `ready_to_restart`. Nothing applies a staged macOS bundle or Windows
//! installer (the desktop shell has no installer step), so there the status is `downloaded` and
//! `install_hint` says what to do by hand. A Linux Muster not started from an AppImage (the `.deb`)
//! cannot replace itself: `can_apply` is false and the hint points at the release page.

use crate::api::blocking;
use crate::util::{bad, conflict, ct_eq, err, now_rfc3339, read_plain_file};
use crate::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use muster_core::{fsx, sanitize};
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
    "https://github.com/aura-lab-wm/muster/releases/latest/download/latest.json";
/// The release page, for installing an update by hand.
pub const RELEASES_URL: &str = "https://github.com/aura-lab-wm/muster/releases/latest";
/// The name a verified Linux AppImage is staged under.
const STAGED_APPIMAGE: &str = "Muster.AppImage";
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
    /// `idle`, `checking`, `available`, `up_to_date`, `downloading`, `downloaded` (verified and
    /// staged, not installed: see `install_hint`), `ready_to_restart` (installed in place: a
    /// restart runs it) or `error`.
    pub status: String,
    pub error: Option<String>,
    /// Where the verified download is, while one is staged.
    #[serde(default)]
    pub staged_path: Option<String>,
    /// A restart runs the downloaded update: true only once it replaced what Muster runs from (the
    /// Linux AppImage). Nothing installs a staged macOS bundle or Windows installer.
    #[serde(default)]
    pub restart_applies: bool,
    /// Whether "download and install" can run here at all (false: a Linux Muster that was not
    /// started from an AppImage cannot replace itself).
    #[serde(default = "default_true")]
    pub can_apply: bool,
    /// What happens with the update here, or what to do by hand, in words.
    #[serde(default)]
    pub install_hint: Option<String>,
    /// The release page.
    #[serde(default)]
    pub release_url: String,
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
    #[serde(default)]
    staged_artifact: Option<String>,
    /// The AppImage the staged update replaced (Linux): a restart runs it.
    #[serde(default)]
    installed_to: Option<String>,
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
            staged_artifact: None,
            installed_to: None,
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
    if let Ok(v) = muster_core::env::var("MUSTER_APP_VERSION") {
        let t = v.trim();
        let stripped = t
            .strip_prefix('v')
            .or_else(|| t.strip_prefix('V'))
            .unwrap_or(t);
        if !stripped.is_empty() {
            return stripped.to_string();
        }
    }
    if let Some(v) = option_env!("MUSTER_APP_VERSION") {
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
    muster_core::env::var("MUSTER_UPDATE_MANIFEST_URL")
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

fn updates_path(muster_home: &Path) -> PathBuf {
    muster_home.join("updates.json")
}

fn staged_root_dir(muster_home: &Path) -> PathBuf {
    muster_home.join("updates").join("staged")
}

/// Canonical staged update artifact path for the current OS:
/// - macOS: `<muster_home>/updates/staged/Muster.app`
/// - Windows: `<muster_home>/updates/staged/Muster-setup.msi`
/// - Linux/other: `<muster_home>/updates/staged/Muster.AppImage`
pub fn staged_artifact_path(muster_home: &Path) -> PathBuf {
    let staged = staged_root_dir(muster_home);
    if cfg!(target_os = "macos") {
        staged.join("Muster.app")
    } else if cfg!(target_os = "windows") {
        staged.join("Muster-setup.msi")
    } else {
        staged.join(STAGED_APPIMAGE)
    }
}

fn is_plain_staged_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
        && !name.chars().any(|c| c.is_control())
}

fn is_real_non_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| !m.file_type().is_symlink() && (m.is_dir() || m.is_file()))
        .unwrap_or(false)
}

fn staged_artifact_exists(muster_home: &Path, staged_artifact: Option<&str>) -> bool {
    let root = staged_root_dir(muster_home);
    if let Some(name) = staged_artifact.filter(|n| is_plain_staged_name(n)) {
        return is_real_non_symlink(&root.join(name));
    }
    let default_path = staged_artifact_path(muster_home);
    if cfg!(target_os = "macos") {
        std::fs::symlink_metadata(&default_path)
            .map(|m| !m.file_type().is_symlink() && m.is_dir())
            .unwrap_or(false)
    } else if cfg!(target_os = "windows") {
        is_real_non_symlink(&default_path)
            || is_real_non_symlink(&root.join("Muster-update.zip"))
            || std::fs::symlink_metadata(root.join("Muster.app"))
                .map(|m| !m.file_type().is_symlink() && m.is_dir())
                .unwrap_or(false)
    } else {
        is_real_non_symlink(&default_path)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArtifactKind {
    TarGz,
    Msi,
    Zip,
    AppImage,
}

fn detect_artifact_kind(url: &str) -> ArtifactKind {
    let path_only = url.split(&['?', '#'][..]).next().unwrap_or(url);
    let lower = path_only.to_ascii_lowercase();
    if lower.ends_with(".msi") {
        ArtifactKind::Msi
    } else if lower.ends_with(".zip") {
        ArtifactKind::Zip
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        ArtifactKind::TarGz
    } else if lower.ends_with(".appimage") {
        ArtifactKind::AppImage
    } else if cfg!(target_os = "windows") {
        ArtifactKind::Msi
    } else {
        ArtifactKind::TarGz
    }
}

#[cfg(any(windows, test))]
fn resolve_windows_system32_bin(system_root: Option<&std::ffi::OsStr>, exe: &str) -> PathBuf {
    if let Some(root) = system_root.filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(root).join("System32").join(exe);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(exe)
}

fn curl_bin() -> PathBuf {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("WINDIR"));
        resolve_windows_system32_bin(root.as_deref(), "curl.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("curl")
    }
}

fn tar_bin() -> PathBuf {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("WINDIR"));
        resolve_windows_system32_bin(root.as_deref(), "tar.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("tar")
    }
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn apply_no_window_tokio(cmd: &mut Command) {
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

fn apply_no_window_std(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

fn load_state(muster_home: &Path) -> PersistedUpdateState {
    match read_plain_file(&updates_path(muster_home), MAX_STATE_BYTES) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => PersistedUpdateState::default(),
    }
}

fn save_state_inner(
    muster_home: &Path,
    state: &mut PersistedUpdateState,
    preserve_prefs: bool,
) -> Result<(), String> {
    fsx::create_private_dir_all(muster_home)
        .map_err(|e| format!("cannot create state dir: {e}"))?;
    let lock_file = fsx::private_open_options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(muster_home.join("updates.lock"))
        .map_err(|e| format!("cannot open updates lock: {e}"))?;
    lock_file
        .lock()
        .map_err(|e| format!("cannot lock updates state: {e}"))?;

    if preserve_prefs {
        let latest_prefs = load_state(muster_home);
        state.channel = latest_prefs.channel;
        state.auto_check = latest_prefs.auto_check;
    }

    let mut temp = tempfile::NamedTempFile::new_in(muster_home)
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
    let dest = updates_path(muster_home);
    temp.persist(&dest)
        .map_err(|e| format!("cannot persist updates state: {}", e.error))?;
    fsx::set_private_file(&dest).map_err(|e| format!("cannot tighten permissions: {e}"))?;
    Ok(())
}

fn save_state(muster_home: &Path, state: &PersistedUpdateState) -> Result<(), String> {
    let mut copy = state.clone();
    save_state_inner(muster_home, &mut copy, false)
}

/// Persist `state` while re-reading live `channel` and `auto_check` under the lock so concurrent
/// `/updates/prefs` updates during a check or download are never clobbered.
fn save_state_preserving_prefs(
    muster_home: &Path,
    state: &mut PersistedUpdateState,
) -> Result<(), String> {
    save_state_inner(muster_home, state, true)
}

fn to_doc(muster_home: &Path, persisted: &PersistedUpdateState) -> UpdateStatusDoc {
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

    let staged_exists = staged_artifact_exists(muster_home, persisted.staged_artifact.as_deref());
    // Installed in place (the Linux AppImage): a restart runs it. Only staged: downloaded, which a
    // restart does not change (an older state file called that `ready_to_restart` too).
    let installed = persisted.installed_to.is_some();
    let status = match persisted.status.as_str() {
        "ready_to_restart" | "downloaded" if update_available && installed => "ready_to_restart",
        "ready_to_restart" | "downloaded" if update_available && staged_exists => "downloaded",
        "ready_to_restart" | "downloaded"
            if persisted.latest_version.is_some() && !update_available =>
        {
            "up_to_date"
        }
        "ready_to_restart" | "downloaded" => {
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

    let staged_path = (status == "downloaded").then(|| {
        persisted
            .staged_artifact
            .as_deref()
            .filter(|n| is_plain_staged_name(n))
            .map_or_else(
                || staged_artifact_path(muster_home),
                |n| staged_root_dir(muster_home).join(n),
            )
            .to_string_lossy()
            .into_owned()
    });
    // A Linux update replaces the AppImage Muster runs from; without one it cannot be installed here.
    let appimage = persisted
        .download_url
        .as_deref()
        .is_some_and(|u| detect_artifact_kind(u) == ArtifactKind::AppImage);
    let target = appimage.then(appimage_here);
    let release = release_url();
    let ver = persisted
        .latest_version
        .as_deref()
        .map_or_else(|| "the update".to_string(), |v| format!("v{v}"));
    let install_hint = match (status, &target) {
        ("ready_to_restart", _) => persisted
            .installed_to
            .as_deref()
            .map(|t| format!("Installed in place of {t}: restart Muster to run {ver}.")),
        ("downloaded", _) => staged_path
            .as_deref()
            .map(|p| manual_install_hint(p, &ver, &release)),
        (_, Some(Err(why))) if update_available => {
            Some(format!("{why}. Install {ver} from {release}."))
        }
        ("available", Some(Ok(t))) => Some(format!(
            "Muster downloads and checks {ver}, then puts it in place of {}: a restart runs it.",
            t.display()
        )),
        ("available", None) => Some(format!(
            "Muster downloads and checks {ver}; nothing installs it on restart yet, so you put it in \
             place yourself (the steps show once it is downloaded), or install it from {release}."
        )),
        _ => None,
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
        staged_path,
        restart_applies: status == "ready_to_restart",
        can_apply: !matches!(target, Some(Err(_))),
        install_hint,
        release_url: release,
    }
}

/// What to do with a verified download nothing installs (macOS, Windows), in words.
fn manual_install_hint(staged: &str, ver: &str, release: &str) -> String {
    let how = if cfg!(target_os = "macos") {
        format!("quit Muster, then replace Muster.app with {staged}")
    } else if cfg!(target_os = "windows") {
        format!("quit Muster, then run {staged}")
    } else {
        format!("it is at {staged}")
    };
    format!("Downloaded and checked, not installed: {how}. Or install {ver} from {release}.")
}

/// The release page: the GitHub releases of the manifest's repository, else the project's.
fn release_url() -> String {
    release_url_of(&active_manifest_url())
}

fn release_url_of(manifest: &str) -> String {
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    manifest
        .strip_prefix("https://github.com/")
        .and_then(|rest| {
            let mut parts = rest.split('/');
            let (owner, repo, releases) = (parts.next()?, parts.next()?, parts.next()?);
            (releases == "releases" && plain(owner) && plain(repo))
                .then(|| format!("https://github.com/{owner}/{repo}/releases/latest"))
        })
        .unwrap_or_else(|| RELEASES_URL.to_string())
}

async fn curl_fetch_bytes(url: &str, kind: UrlKind) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(curl_bin());
    apply_no_window_tokio(&mut cmd);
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
    cmd.args(["-H", "Accept: application/json", "-A", "Muster-Updater/1.0"]);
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
    let mut cmd = Command::new(curl_bin());
    apply_no_window_tokio(&mut cmd);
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
    cmd.args(["-A", "Muster-Updater/1.0", "-o"]);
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
/// FIFOs), line-count mismatches (embedded newlines), and paths outside `Muster.app`.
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
        if first != "Muster.app" {
            return Err(format!("archive entry {raw:?} is outside Muster.app"));
        }
        saw_app = true;
        for part in std::iter::once(first).chain(parts) {
            if part == ".." || part == "." {
                return Err(format!("archive entry {raw:?} contains path traversal"));
            }
        }
    }
    if !saw_app {
        return Err("archive does not contain Muster.app".to_string());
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

fn verify_sha256_or_err(path: &Path, expected_sha: &str) -> Result<(), String> {
    let actual_sha = sha256_file(path)?;
    if !ct_eq(&actual_sha, expected_sha) {
        return Err(format!(
            "SHA-256 checksum mismatch (expected {}, got {})",
            &expected_sha[..expected_sha.len().min(12)],
            &actual_sha[..actual_sha.len().min(12)]
        ));
    }
    Ok(())
}

fn remove_path_if_exists(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => std::fs::remove_dir_all(path)
            .map_err(|e| format!("cannot clear previous staged update: {e}")),
        Ok(_) => std::fs::remove_file(path)
            .map_err(|e| format!("cannot clear previous staged update: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot stat previous staged update: {e}")),
    }
}

fn stage_verified_file(
    muster_home: &Path,
    src: &Path,
    staged_name: &str,
) -> Result<String, String> {
    let staged_root = staged_root_dir(muster_home);
    fsx::create_private_dir_all(&staged_root)
        .map_err(|e| format!("cannot create staged directory: {e}"))?;
    let dest = staged_root.join(staged_name);
    remove_path_if_exists(&dest)?;
    if std::fs::rename(src, &dest).is_err() {
        std::fs::copy(src, &dest).map_err(|e| format!("cannot stage {staged_name}: {e}"))?;
    }
    fsx::set_private_file(&dest).map_err(|e| format!("cannot tighten staged permissions: {e}"))?;
    Ok(staged_name.to_string())
}

/// Validate that `path` starts with the OLE2 Compound Binary File signature shared by all `.msi`
/// installers (`D0 CF 11 E0 A1 B1 1A E1`).
fn validate_msi_header(path: &Path) -> Result<(), String> {
    const OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    let mut f =
        std::fs::File::open(path).map_err(|e| format!("cannot open downloaded MSI: {e}"))?;
    let mut hdr = [0u8; 8];
    f.read_exact(&mut hdr)
        .map_err(|_| "downloaded MSI is truncated or empty".to_string())?;
    if hdr != OLE2_MAGIC {
        return Err("downloaded file is not a valid Windows MSI installer".to_string());
    }
    Ok(())
}

/// Inspect a `.zip` archive's End-of-Central-Directory and Central Directory headers in pure Rust:
/// rejects empty archives, ZIP64 sentinels, spoofed EOCD comments, trailing uninspected central
/// directory bytes, invalid UTF-8 entry names, path traversal (`..`), absolute paths, backslashes,
/// drive prefixes (`:`), NUL/CR/LF bytes, and Unix/Darwin symlinks.
pub fn validate_zip_file(path: &Path) -> Result<(), String> {
    use std::io::{Seek, SeekFrom};

    let mut f =
        std::fs::File::open(path).map_err(|e| format!("cannot open downloaded ZIP: {e}"))?;
    let len = f
        .metadata()
        .map_err(|e| format!("cannot stat downloaded ZIP: {e}"))?
        .len();
    if len < 22 {
        return Err("downloaded ZIP archive is truncated".to_string());
    }

    let tail_len = len.min(65_557) as usize;
    f.seek(SeekFrom::End(-(tail_len as i64)))
        .map_err(|e| format!("cannot seek downloaded ZIP: {e}"))?;
    let mut tail = vec![0u8; tail_len];
    f.read_exact(&mut tail)
        .map_err(|e| format!("cannot read ZIP directory: {e}"))?;

    let eocd_pos = (0..=tail.len() - 22)
        .rev()
        .find(|&i| {
            if tail[i..i + 4] != [0x50, 0x4B, 0x05, 0x06] {
                return false;
            }
            let comment_len = u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as usize;
            i + 22 + comment_len == tail.len()
        })
        .ok_or_else(|| "downloaded file is not a valid ZIP archive".to_string())?;

    let entries_on_disk = u16::from_le_bytes([tail[eocd_pos + 8], tail[eocd_pos + 9]]);
    let entries_total_u16 = u16::from_le_bytes([tail[eocd_pos + 10], tail[eocd_pos + 11]]);
    let cd_size_u32 = u32::from_le_bytes([
        tail[eocd_pos + 12],
        tail[eocd_pos + 13],
        tail[eocd_pos + 14],
        tail[eocd_pos + 15],
    ]);
    let cd_offset_u32 = u32::from_le_bytes([
        tail[eocd_pos + 16],
        tail[eocd_pos + 17],
        tail[eocd_pos + 18],
        tail[eocd_pos + 19],
    ]);

    if entries_on_disk == 0xFFFF
        || entries_total_u16 == 0xFFFF
        || cd_size_u32 == 0xFFFF_FFFF
        || cd_offset_u32 == 0xFFFF_FFFF
    {
        return Err("ZIP64 archives are not supported".to_string());
    }

    let entries_total = entries_total_u16 as usize;
    let cd_size = cd_size_u32 as usize;
    let cd_offset = cd_offset_u32 as u64;
    let eocd_file_offset = len - (tail.len() - eocd_pos) as u64;

    if entries_total == 0 {
        return Err("ZIP archive is empty".to_string());
    }
    if cd_size > 16 * 1024 * 1024 || cd_offset.saturating_add(cd_size as u64) > eocd_file_offset {
        return Err("ZIP central directory bounds are invalid".to_string());
    }

    f.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| format!("cannot seek ZIP central directory: {e}"))?;
    let mut cd = vec![0u8; cd_size];
    f.read_exact(&mut cd)
        .map_err(|e| format!("cannot read ZIP central directory: {e}"))?;

    let mut pos = 0usize;
    for _ in 0..entries_total {
        if pos + 46 > cd.len() || cd[pos..pos + 4] != [0x50, 0x4B, 0x01, 0x02] {
            return Err("ZIP central directory entry is corrupt".to_string());
        }
        let version_made_by = u16::from_le_bytes([cd[pos + 4], cd[pos + 5]]);
        let name_len = u16::from_le_bytes([cd[pos + 28], cd[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd[pos + 30], cd[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd[pos + 32], cd[pos + 33]]) as usize;
        let ext_attrs =
            u32::from_le_bytes([cd[pos + 38], cd[pos + 39], cd[pos + 40], cd[pos + 41]]);

        let name_start = pos + 46;
        let name_end = name_start + name_len;
        let next_pos = name_end + extra_len + comment_len;
        if next_pos > cd.len() {
            return Err("ZIP entry metadata exceeds central directory".to_string());
        }

        // Reject Unix (host OS == 3) and macOS/Darwin (host OS == 19) symlinks encoded in
        // external file attributes.
        let host_os = version_made_by >> 8;
        if matches!(host_os, 3 | 19) && ((ext_attrs >> 16) & 0o170000) == 0o120000 {
            return Err("ZIP archive contains a disallowed symlink".to_string());
        }

        let name = std::str::from_utf8(&cd[name_start..name_end])
            .map_err(|_| "ZIP entry path is not valid UTF-8".to_string())?;
        if name.is_empty() || name.contains(['\0', '\r', '\n', '\\', ':']) || name.starts_with('/')
        {
            return Err(format!(
                "ZIP entry {name:?} contains illegal path characters"
            ));
        }
        for part in name.split('/') {
            if part == ".." {
                return Err(format!("ZIP entry {name:?} contains path traversal"));
            }
        }
        pos = next_pos;
    }

    if pos != cd.len() {
        return Err("ZIP central directory has unexpected trailing bytes".to_string());
    }

    Ok(())
}

fn verify_and_stage_msi(
    muster_home: &Path,
    archive_path: &Path,
    expected_sha: &str,
) -> Result<String, String> {
    verify_sha256_or_err(archive_path, expected_sha)?;
    validate_msi_header(archive_path)?;
    stage_verified_file(muster_home, archive_path, "Muster-setup.msi")
}

fn verify_and_stage_zip(
    muster_home: &Path,
    archive_path: &Path,
    expected_sha: &str,
) -> Result<String, String> {
    verify_sha256_or_err(archive_path, expected_sha)?;
    validate_zip_file(archive_path)?;
    stage_verified_file(muster_home, archive_path, "Muster-update.zip")
}

/// An AppImage is an ELF executable with the AppImage magic at byte 8 (`AI`, then its type).
fn validate_appimage_header(path: &Path) -> Result<(), String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("cannot open the AppImage: {e}"))?;
    let mut head = [0u8; 11];
    f.read_exact(&mut head)
        .map_err(|_| "the AppImage is truncated or empty".to_string())?;
    if head[..4] != *b"\x7fELF" {
        return Err("the file is not a Linux executable (no ELF header)".to_string());
    }
    if head[8..10] != *b"AI" || !matches!(head[10], 1 | 2) {
        return Err("the file is not an AppImage (no AppImage magic)".to_string());
    }
    Ok(())
}

fn verify_and_stage_appimage(
    muster_home: &Path,
    path: &Path,
    expected_sha: &str,
) -> Result<String, String> {
    verify_sha256_or_err(path, expected_sha)?;
    validate_appimage_header(path)?;
    let name = stage_verified_file(muster_home, path, STAGED_APPIMAGE)?;
    // a program: executable, and for its owner only
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            staged_root_dir(muster_home).join(&name),
            std::fs::Permissions::from_mode(0o700),
        )
        .map_err(|e| format!("cannot make the staged AppImage executable: {e}"))?;
    }
    Ok(name)
}

/// The AppImage this Muster runs from, from `$APPIMAGE` (the AppImage runtime sets it), when Muster
/// may replace it: the full path of a regular file (not a link) named `*.AppImage` that holds an
/// AppImage. Otherwise, why not.
fn appimage_target(value: Option<&std::ffi::OsStr>) -> Result<PathBuf, String> {
    let Some(v) = value.filter(|v| !v.is_empty()) else {
        return Err(
            "this copy of Muster was not started from an AppImage (the .deb package installs it \
                    for the whole system), so it cannot replace itself"
                .to_string(),
        );
    };
    let p = PathBuf::from(v);
    let named = p
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.to_ascii_lowercase().ends_with(".appimage"));
    if !p.is_absolute() || !named {
        return Err("$APPIMAGE does not name an .AppImage file by its full path".to_string());
    }
    match std::fs::symlink_metadata(&p) {
        Ok(m) if m.file_type().is_file() => {}
        Ok(_) => {
            return Err("the AppImage Muster was started from is not a regular file".to_string())
        }
        Err(_) => return Err("the AppImage Muster was started from is gone".to_string()),
    }
    validate_appimage_header(&p)
        .map_err(|_| "the file Muster was started from is not an AppImage".to_string())?;
    Ok(p)
}

/// [`appimage_target`] of this process (only Linux runs AppImages).
fn appimage_here() -> Result<PathBuf, String> {
    if !cfg!(target_os = "linux") {
        return Err("an AppImage update is for Linux".to_string());
    }
    appimage_target(std::env::var_os("APPIMAGE").as_deref())
}

/// Put the checked AppImage `staged` in place of `target`, the AppImage Muster runs from, with one
/// rename: a copy is written next to `target` (so on the same file system), flushed, checked
/// against `expected_sha` again, given `target`'s permissions plus execute for its owner, then
/// renamed over it. The running Muster keeps the old file open until it exits; the next start runs
/// the new one. On any error `target` is as it was.
fn replace_appimage(staged: &Path, target: &Path, expected_sha: &str) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(target)
        .map_err(|e| format!("cannot read {}: {e}", target.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!("{} is not a regular file", target.display()));
    }
    let dir = target
        .parent()
        .ok_or_else(|| format!("{} has no folder", target.display()))?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".muster-update-")
        .tempfile_in(dir)
        .map_err(|e| format!("cannot write next to {}: {e}", target.display()))?;
    let mut src =
        std::fs::File::open(staged).map_err(|e| format!("cannot read the staged AppImage: {e}"))?;
    std::io::copy(&mut src, tmp.as_file_mut())
        .map_err(|e| format!("cannot copy the AppImage next to {}: {e}", target.display()))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| format!("cannot flush the new AppImage: {e}"))?;
    verify_sha256_or_err(tmp.path(), expected_sha)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = (meta.permissions().mode() & 0o777) | 0o100;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(mode))
            .map_err(|e| format!("cannot set the new AppImage's permissions: {e}"))?;
    }
    tmp.persist(target).map_err(|e| {
        format!(
            "cannot put the new AppImage in place of {}: {}",
            target.display(),
            e.error
        )
    })?;
    Ok(())
}

fn verify_and_stage_tarball(
    muster_home: &Path,
    archive_path: &Path,
    expected_sha: &str,
) -> Result<(), String> {
    verify_sha256_or_err(archive_path, expected_sha)?;

    let mut list_tzf_cmd = std::process::Command::new(tar_bin());
    apply_no_window_std(&mut list_tzf_cmd);
    let list_tzf = list_tzf_cmd
        .arg("-tzf")
        .arg(archive_path)
        .output()
        .map_err(|e| format!("failed to inspect tar archive: {e}"))?;
    if !list_tzf.status.success() {
        return Err("invalid tar.gz archive".to_string());
    }

    let mut list_tvzf_cmd = std::process::Command::new(tar_bin());
    apply_no_window_std(&mut list_tvzf_cmd);
    let list_tvzf = list_tvzf_cmd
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

    let tmp_base = muster_home.join("updates").join("tmp");
    fsx::create_private_dir_all(&tmp_base)
        .map_err(|e| format!("cannot create updates tmp dir: {e}"))?;
    let extract_holder = tempfile::Builder::new()
        .prefix("extract-")
        .tempdir_in(&tmp_base)
        .map_err(|e| format!("cannot create extract staging dir: {e}"))?;

    let mut extract_cmd = std::process::Command::new(tar_bin());
    apply_no_window_std(&mut extract_cmd);
    let extract_out = extract_cmd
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

    let extracted_app = extract_holder.path().join("Muster.app");
    let app_meta = std::fs::symlink_metadata(&extracted_app)
        .map_err(|_| "extracted archive did not produce Muster.app".to_string())?;
    if app_meta.file_type().is_symlink() || !app_meta.is_dir() {
        return Err("extracted Muster.app is not a directory".to_string());
    }
    verify_extracted_tree_no_symlinks(&extracted_app)?;

    let staged_root = staged_root_dir(muster_home);
    fsx::create_private_dir_all(&staged_root)
        .map_err(|e| format!("cannot create staged directory: {e}"))?;
    let staged_app = staged_root.join("Muster.app");
    remove_path_if_exists(&staged_app)?;
    std::fs::rename(&extracted_app, &staged_app)
        .map_err(|e| format!("cannot stage Muster.app: {e}"))?;
    Ok(())
}

fn verify_and_stage_artifact(
    muster_home: &Path,
    archive_path: &Path,
    download_url: &str,
    expected_sha: &str,
) -> Result<String, String> {
    match detect_artifact_kind(download_url) {
        ArtifactKind::Msi => verify_and_stage_msi(muster_home, archive_path, expected_sha),
        ArtifactKind::Zip => verify_and_stage_zip(muster_home, archive_path, expected_sha),
        ArtifactKind::AppImage => {
            verify_and_stage_appimage(muster_home, archive_path, expected_sha)
        }
        ArtifactKind::TarGz => {
            verify_and_stage_tarball(muster_home, archive_path, expected_sha)?;
            Ok("Muster.app".to_string())
        }
    }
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
                        let staged_same =
                            matches!(persisted.status.as_str(), "ready_to_restart" | "downloaded")
                                && persisted.staged_version.as_deref()
                                    == persisted.latest_version.as_deref()
                                && (persisted.installed_to.is_some()
                                    || staged_artifact_exists(
                                        &st.home,
                                        persisted.staged_artifact.as_deref(),
                                    ));
                        if !staged_same {
                            persisted.installed_to = None;
                        }
                        persisted.status = if staged_same && avail && has_plat {
                            persisted.status.clone()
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
        save_state_preserving_prefs(&home, &mut persisted)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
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
        // A Linux update replaces the AppImage Muster runs from: without one, nothing is downloaded.
        let replace = match detect_artifact_kind(url) {
            ArtifactKind::AppImage => Some(appimage_here().map_err(|why| {
                conflict(format!("{why}. Install the update from {}", release_url()))
            })?),
            _ => None,
        };
        let replace_sha = expected_sha.clone();

        let url = url.clone();
        persisted.status = "downloading".to_string();
        persisted.error = None;
        let home_dl = st.home.clone();
        let mut p_dl = persisted.clone();
        blocking(move || save_state_preserving_prefs(&home_dl, &mut p_dl))
            .await?
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

        let tmp_dir = st.home.join("updates").join("tmp");
        let tmp_dir_clone = tmp_dir.clone();
        // Convert to `TempPath` immediately so the OS file handle is closed before `curl.exe`
        // writes to it (Windows rejects overwriting or renaming an open `NamedTempFile`).
        let temp_path_guard = blocking(move || {
            fsx::create_private_dir_all(&tmp_dir_clone)
                .map_err(|e| format!("cannot create updates tmp dir: {e}"))?;
            tempfile::NamedTempFile::new_in(&tmp_dir_clone)
                .map(|f| f.into_temp_path())
                .map_err(|e| format!("cannot create download temp file: {e}"))
        })
        .await?
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let temp_path = temp_path_guard.to_path_buf();

        if let Err(dl_err) = curl_download_file(&url, url_kind, &temp_path).await {
            drop(temp_path_guard);
            persisted.status = "error".to_string();
            persisted.error = Some(sanitize::clean_trunc(&dl_err, 240));
            let home_err = st.home.clone();
            let mut p_err = persisted.clone();
            let _ = blocking(move || save_state_preserving_prefs(&home_err, &mut p_err)).await;
            return Err(err(StatusCode::BAD_GATEWAY, dl_err));
        }

        let home_stage = st.home.clone();
        let url_stage = url.clone();
        let stage_res = blocking(move || {
            let res = verify_and_stage_artifact(
                &home_stage,
                temp_path_guard.as_ref(),
                &url_stage,
                &expected_sha,
            );
            drop(temp_path_guard);
            res
        })
        .await?;

        match stage_res {
            Ok(staged_name) => {
                persisted.staged_version = persisted.latest_version.clone();
                persisted.staged_artifact = Some(staged_name.clone());
                // Linux: the checked AppImage goes in place of the one Muster runs from, so the next
                // start runs it. Nothing installs a staged macOS bundle or Windows installer.
                persisted.installed_to = None;
                if let Some(target) = replace {
                    let staged = staged_root_dir(&st.home).join(&staged_name);
                    let swapped = blocking(move || {
                        replace_appimage(&staged, &target, &replace_sha)?;
                        // installed: the staged copy is not needed any more
                        let _ = std::fs::remove_file(&staged);
                        Ok::<_, String>(target)
                    })
                    .await?;
                    match swapped {
                        Ok(t) => {
                            persisted.installed_to = Some(t.to_string_lossy().into_owned());
                            persisted.staged_artifact = None;
                        }
                        Err(e) => {
                            persisted.status = "error".to_string();
                            persisted.error = Some(sanitize::clean_trunc(&e, 240));
                            let home_err = st.home.clone();
                            let mut p_err = persisted.clone();
                            let _ = blocking(move || {
                                save_state_preserving_prefs(&home_err, &mut p_err)
                            })
                            .await;
                            return Err(conflict(e));
                        }
                    }
                }
                persisted.status = if persisted.installed_to.is_some() {
                    "ready_to_restart"
                } else {
                    "downloaded"
                }
                .to_string();
                persisted.error = None;
                let home_ok = st.home.clone();
                let doc = blocking(move || {
                    save_state_preserving_prefs(&home_ok, &mut persisted)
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
                let mut p_err = persisted.clone();
                let _ = blocking(move || save_state_preserving_prefs(&home_err, &mut p_err)).await;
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
            validate_update_url(
                "https://github.com/aura-lab-wm/muster/releases/latest/download/latest.json"
            ),
            Ok(UrlKind::Https)
        );
        assert_eq!(
            validate_update_url("http://127.0.0.1:8080/Muster.app.tar.gz"),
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
        let good_tzf = "Muster.app/\nMuster.app/Contents/\nMuster.app/Contents/MacOS/muster-app\n";
        let good_tvzf = "drwxr-xr-x 0 a s 0 Nov 23 10:00 Muster.app/\ndrwxr-xr-x 0 a s 0 Nov 23 10:00 Muster.app/Contents/\n-rwxr-xr-x 0 a s 12 Nov 23 10:00 Muster.app/Contents/MacOS/muster-app\n";
        assert!(validate_tar_listings(good_tzf, good_tvzf).is_ok());

        let dot_prefix_tzf = "./\n./Muster.app/\n./Muster.app/Contents/Info.plist\n";
        let dot_prefix_tvzf = "drwxr-xr-x 0 a s 0 Nov 23 10:00 ./\ndrwxr-xr-x 0 a s 0 Nov 23 10:00 ./Muster.app/\n-rw-r--r-- 0 a s 10 Nov 23 10:00 ./Muster.app/Contents/Info.plist\n";
        assert!(validate_tar_listings(dot_prefix_tzf, dot_prefix_tvzf).is_ok());

        assert!(validate_tar_listings("", "").is_err());
        assert!(validate_tar_listings(
            "Muster.app/../../etc/passwd\n",
            "-rw-r--r-- 0 a s 1 Nov 23 10:00 Muster.app/../../etc/passwd\n"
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
            "Muster.app/link\n",
            "lrwxr-xr-x 0 a s 0 Nov 23 10:00 Muster.app/link -> /etc/passwd\n"
        )
        .is_err());
        assert!(validate_tar_listings(
            "Muster.app/hard\n",
            "hrw-r--r-- 0 a s 0 Nov 23 10:00 Muster.app/hard link to /etc/passwd\n"
        )
        .is_err());
    }

    #[test]
    fn sha256_verification_and_staging_fail_closed_on_mismatch_and_stage_valid_bundle() {
        let home = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let mac_dir = src.path().join("Muster.app/Contents/MacOS");
        std::fs::create_dir_all(&mac_dir).unwrap();
        std::fs::write(mac_dir.join("muster-app"), b"binary-bytes").unwrap();

        let archive = home.path().join("bundle.tar.gz");
        let status = std::process::Command::new(tar_bin())
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(src.path())
            .arg("Muster.app")
            .status()
            .unwrap();
        assert!(status.success());

        let actual_sha = sha256_file(&archive).unwrap();
        assert_eq!(actual_sha.len(), 64);

        // Wrong digest must fail closed and leave nothing staged.
        let wrong_sha = "0".repeat(64);
        assert!(verify_and_stage_tarball(home.path(), &archive, &wrong_sha).is_err());
        assert!(!staged_root_dir(home.path()).join("Muster.app").exists());

        // Exact digest succeeds and stages Muster.app.
        verify_and_stage_tarball(home.path(), &archive, &actual_sha).unwrap();
        let staged_app = staged_root_dir(home.path()).join("Muster.app");
        assert!(staged_app.is_dir());
        assert_eq!(
            std::fs::read(staged_app.join("Contents/MacOS/muster-app")).unwrap(),
            b"binary-bytes"
        );
    }

    #[test]
    fn windows_msi_staging_verifies_sha256_and_ole2_magic_header() {
        let home = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();

        // Valid OLE2/MSI header + payload
        let msi_path = dl.path().join("Muster-0.9.1-x86_64.msi");
        let mut msi_bytes = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        msi_bytes.extend_from_slice(b"simulated-msi-payload");
        std::fs::write(&msi_path, &msi_bytes).unwrap();
        let msi_sha = sha256_file(&msi_path).unwrap();

        // Wrong checksum fails closed
        let wrong_sha = "0".repeat(64);
        assert!(verify_and_stage_artifact(
            home.path(),
            &msi_path,
            "https://example.com/Muster-0.9.1-x86_64.msi",
            &wrong_sha
        )
        .is_err());
        assert!(!staged_root_dir(home.path())
            .join("Muster-setup.msi")
            .exists());

        // Non-MSI payload with matching checksum is still rejected
        let bogus_path = dl.path().join("fake.msi");
        std::fs::write(&bogus_path, b"<html>not an msi</html>").unwrap();
        let bogus_sha = sha256_file(&bogus_path).unwrap();
        assert!(verify_and_stage_artifact(
            home.path(),
            &bogus_path,
            "https://example.com/fake.msi",
            &bogus_sha
        )
        .is_err());

        // Valid MSI stages cleanly as Muster-setup.msi
        let staged_name = verify_and_stage_artifact(
            home.path(),
            &msi_path,
            "https://example.com/Muster-0.9.1-x86_64.msi",
            &msi_sha,
        )
        .unwrap();
        assert_eq!(staged_name, "Muster-setup.msi");
        assert!(staged_artifact_exists(home.path(), Some(&staged_name)));
        assert_eq!(
            std::fs::read(staged_root_dir(home.path()).join("Muster-setup.msi")).unwrap(),
            msi_bytes
        );
    }

    fn build_minimal_zip(entries: &[(&str, u16, u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, version_made_by, ext_attrs) in entries {
            let local_offset = out.len() as u32;
            let name_bytes = name.as_bytes();
            // Local file header
            out.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);

            // Central directory header
            cd.extend_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
            cd.extend_from_slice(&version_made_by.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&ext_attrs.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);
        // End of central directory
        out.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn zip_staging_rejects_traversal_and_symlinks_and_stages_valid_zip() {
        let home = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();

        let bad_zip = dl.path().join("bad.zip");
        std::fs::write(&bad_zip, build_minimal_zip(&[("../evil.exe", 0, 0)])).unwrap();
        let bad_sha = sha256_file(&bad_zip).unwrap();
        assert!(verify_and_stage_artifact(
            home.path(),
            &bad_zip,
            "https://example.com/bad.zip",
            &bad_sha
        )
        .is_err());

        let symlink_zip = dl.path().join("sym.zip");
        std::fs::write(
            &symlink_zip,
            build_minimal_zip(&[("muster/link", 3 << 8 | 20, 0o120777 << 16)]),
        )
        .unwrap();
        let sym_sha = sha256_file(&symlink_zip).unwrap();
        assert!(verify_and_stage_artifact(
            home.path(),
            &symlink_zip,
            "https://example.com/sym.zip",
            &sym_sha
        )
        .is_err());

        // macOS/Darwin (host OS == 19) symlink must also be rejected
        let darwin_sym_zip = dl.path().join("darwin-sym.zip");
        std::fs::write(
            &darwin_sym_zip,
            build_minimal_zip(&[("muster/darwin_link", 19 << 8 | 20, 0o120777 << 16)]),
        )
        .unwrap();
        assert!(validate_zip_file(&darwin_sym_zip).is_err());

        let good_zip = dl.path().join("good.zip");
        std::fs::write(
            &good_zip,
            build_minimal_zip(&[("muster/muster-app.exe", 0, 0)]),
        )
        .unwrap();
        let good_sha = sha256_file(&good_zip).unwrap();
        let staged = verify_and_stage_artifact(
            home.path(),
            &good_zip,
            "https://example.com/good.zip",
            &good_sha,
        )
        .unwrap();
        assert_eq!(staged, "Muster-update.zip");
        assert!(staged_artifact_exists(home.path(), Some(&staged)));
    }

    #[test]
    fn zip_validation_hardens_eocd_comment_zip64_and_trailing_cd_bytes() {
        let dl = tempfile::tempdir().unwrap();

        // 1. Spoofed EOCD signature inside a ZIP comment cannot fool EOCD scan.
        //    Attach a comment containing a fake PK\x05\x06 record followed by extra bytes
        //    to a malicious ZIP containing "../evil.exe": scanner must skip the spoofed EOCD
        //    and inspect the real central directory (rejecting the traversal).
        let mut evil_with_spoof = build_minimal_zip(&[("../evil.exe", 0, 0)]);
        let mut fake_comment = Vec::new();
        fake_comment.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        fake_comment.extend_from_slice(&[0u8; 18]); // fake comment_len = 0, but followed by bytes
        fake_comment.extend_from_slice(b"trailing-comment-bytes");
        let eocd_comment_len_offset = evil_with_spoof.len() - 2;
        evil_with_spoof[eocd_comment_len_offset..eocd_comment_len_offset + 2]
            .copy_from_slice(&(fake_comment.len() as u16).to_le_bytes());
        evil_with_spoof.extend_from_slice(&fake_comment);
        let spoof_evil_path = dl.path().join("spoof-evil.zip");
        std::fs::write(&spoof_evil_path, &evil_with_spoof).unwrap();
        assert!(validate_zip_file(&spoof_evil_path).is_err());

        // Same fake EOCD inside a valid ZIP's comment must still validate the real EOCD.
        let mut good_with_spoof = build_minimal_zip(&[("muster/muster-app.exe", 0, 0)]);
        let eocd_len_off = good_with_spoof.len() - 2;
        good_with_spoof[eocd_len_off..eocd_len_off + 2]
            .copy_from_slice(&(fake_comment.len() as u16).to_le_bytes());
        good_with_spoof.extend_from_slice(&fake_comment);
        let spoof_good_path = dl.path().join("spoof-good.zip");
        std::fs::write(&spoof_good_path, &good_with_spoof).unwrap();
        assert!(validate_zip_file(&spoof_good_path).is_ok());

        // 2. Reject ZIP64 sentinels (entries_on_disk, entries_total, cd_size, cd_offset).
        let base = build_minimal_zip(&[("muster/muster-app.exe", 0, 0)]);
        let eocd_start = base.len() - 22;
        for (name, range, sentinel) in [
            ("entries_on_disk", 8..10, vec![0xFF, 0xFF]),
            ("entries_total", 10..12, vec![0xFF, 0xFF]),
            ("cd_size", 12..16, vec![0xFF, 0xFF, 0xFF, 0xFF]),
            ("cd_offset", 16..20, vec![0xFF, 0xFF, 0xFF, 0xFF]),
        ] {
            let mut z = base.clone();
            z[eocd_start + range.start..eocd_start + range.end].copy_from_slice(&sentinel);
            let p = dl.path().join(format!("zip64-{name}.zip"));
            std::fs::write(&p, &z).unwrap();
            assert!(
                validate_zip_file(&p).is_err(),
                "expected ZIP64 sentinel {name} to be rejected"
            );
        }

        // 3. Reject central directory with trailing uninspected bytes (entries_total < actual CD).
        let mut hidden_entry =
            build_minimal_zip(&[("muster/ok.exe", 0, 0), ("../hidden.exe", 0, 0)]);
        let eocd_off = hidden_entry.len() - 22;
        hidden_entry[eocd_off + 8..eocd_off + 10].copy_from_slice(&1u16.to_le_bytes());
        hidden_entry[eocd_off + 10..eocd_off + 12].copy_from_slice(&1u16.to_le_bytes());
        let trailing_cd_path = dl.path().join("trailing-cd.zip");
        std::fs::write(&trailing_cd_path, &hidden_entry).unwrap();
        assert!(validate_zip_file(&trailing_cd_path).is_err());
    }

    #[test]
    fn windows_system32_bin_resolver_prefers_inbox_and_falls_back_cleanly() {
        let fake_root = tempfile::tempdir().unwrap();
        let sys32 = fake_root.path().join("System32");
        std::fs::create_dir_all(&sys32).unwrap();
        let inbox_tar = sys32.join("tar.exe");
        let inbox_curl = sys32.join("curl.exe");
        std::fs::write(&inbox_tar, b"bsdtar").unwrap();
        std::fs::write(&inbox_curl, b"curl").unwrap();

        assert_eq!(
            resolve_windows_system32_bin(Some(fake_root.path().as_os_str()), "tar.exe"),
            inbox_tar
        );
        assert_eq!(
            resolve_windows_system32_bin(Some(fake_root.path().as_os_str()), "curl.exe"),
            inbox_curl
        );
        assert_eq!(
            resolve_windows_system32_bin(Some(fake_root.path().as_os_str()), "missing.exe"),
            PathBuf::from("missing.exe")
        );
        assert_eq!(
            resolve_windows_system32_bin(None, "tar.exe"),
            PathBuf::from("tar.exe")
        );
    }

    #[test]
    fn save_state_preserving_prefs_retains_concurrent_channel_and_auto_check() {
        let home = tempfile::tempdir().unwrap();
        let initial = PersistedUpdateState {
            channel: "stable".to_string(),
            auto_check: true,
            status: "available".to_string(),
            ..PersistedUpdateState::default()
        };
        save_state(home.path(), &initial).unwrap();

        // Simulate a concurrent /updates/prefs write while apply() holds an older snapshot.
        let mut stale_apply_copy = load_state(home.path());
        let mut live_prefs = load_state(home.path());
        live_prefs.channel = "beta".to_string();
        live_prefs.auto_check = false;
        save_state(home.path(), &live_prefs).unwrap();

        stale_apply_copy.status = "ready_to_restart".to_string();
        save_state_preserving_prefs(home.path(), &mut stale_apply_copy).unwrap();

        assert_eq!(stale_apply_copy.channel, "beta");
        assert!(!stale_apply_copy.auto_check);
        let reloaded = load_state(home.path());
        assert_eq!(reloaded.status, "ready_to_restart");
        assert_eq!(reloaded.channel, "beta");
        assert!(!reloaded.auto_check);
    }

    #[test]
    fn staged_artifact_path_matches_platform_convention() {
        let home = Path::new("/tmp/muster-home");
        let p = staged_artifact_path(home);
        if cfg!(target_os = "macos") {
            assert!(p.ends_with("Muster.app"));
        } else if cfg!(target_os = "windows") {
            assert!(p.ends_with("Muster-setup.msi"));
        } else {
            assert!(p.ends_with("Muster.AppImage"));
        }
    }

    #[test]
    fn appimage_urls_are_staged_as_appimages() {
        for u in [
            "https://x/Muster-1.2.3-x86_64.AppImage",
            "https://x/a.appimage?sig=1",
            "https://x/A.APPIMAGE#frag",
        ] {
            assert_eq!(detect_artifact_kind(u), ArtifactKind::AppImage, "{u}");
        }
        assert_eq!(
            detect_artifact_kind("https://x/Muster.app.tar.gz"),
            ArtifactKind::TarGz
        );
    }

    /// The ELF magic, then the AppImage type-2 magic at byte 8, then a payload.
    fn fake_appimage(payload: &[u8]) -> Vec<u8> {
        let mut b = b"\x7fELF\x02\x01\x01\x00AI\x02".to_vec();
        b.extend_from_slice(payload);
        b
    }

    #[cfg(unix)]
    #[test]
    fn an_appimage_is_checked_then_staged_executable_for_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let dl = tempfile::tempdir().unwrap();
        let url = "https://example.com/Muster-0.9.1-x86_64.AppImage";
        let good = dl.path().join("good");
        std::fs::write(&good, fake_appimage(b"new")).unwrap();
        let sha = sha256_file(&good).unwrap();
        // a wrong checksum, or a file that is not an AppImage, stages nothing
        assert!(verify_and_stage_artifact(home.path(), &good, url, &"0".repeat(64)).is_err());
        let elf_only = dl.path().join("elf");
        std::fs::write(&elf_only, b"\x7fELF\x02\x01\x01\x00\x00\x00\x00rest").unwrap();
        let elf_sha = sha256_file(&elf_only).unwrap();
        assert!(
            verify_and_stage_artifact(home.path(), &elf_only, url, &elf_sha)
                .unwrap_err()
                .contains("not an AppImage")
        );
        let html = dl.path().join("html");
        std::fs::write(&html, b"<html>404</html>").unwrap();
        let html_sha = sha256_file(&html).unwrap();
        assert!(verify_and_stage_artifact(home.path(), &html, url, &html_sha).is_err());
        assert!(!staged_root_dir(home.path()).join(STAGED_APPIMAGE).exists());
        // the real one is staged as Muster.AppImage, executable for its owner only
        let name = verify_and_stage_artifact(home.path(), &good, url, &sha).unwrap();
        assert_eq!(name, STAGED_APPIMAGE);
        let staged = staged_root_dir(home.path()).join(&name);
        assert_eq!(std::fs::read(&staged).unwrap(), fake_appimage(b"new"));
        assert_eq!(
            std::fs::metadata(&staged).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(staged_artifact_exists(home.path(), Some(&name)));
    }

    #[cfg(unix)]
    #[test]
    fn the_running_appimage_is_replaced_in_one_rename_and_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let apps = tempfile::tempdir().unwrap();
        let target = apps.path().join("Muster-0.9.0-x86_64.AppImage");
        std::fs::write(&target, fake_appimage(b"old")).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        let staging = tempfile::tempdir().unwrap();
        let staged = staging.path().join(STAGED_APPIMAGE);
        std::fs::write(&staged, fake_appimage(b"new")).unwrap();
        let sha = sha256_file(&staged).unwrap();
        // the running Muster holds its AppImage open
        let mut running = std::fs::File::open(&target).unwrap();

        // a copy that does not match the checksum replaces nothing and leaves no temp file
        assert!(replace_appimage(&staged, &target, &"0".repeat(64)).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), fake_appimage(b"old"));

        replace_appimage(&staged, &target, &sha).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), fake_appimage(b"new"));
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let mut old = Vec::new();
        running.read_to_end(&mut old).unwrap();
        assert_eq!(old, fake_appimage(b"old"), "the running file is untouched");
        let names: Vec<_> = std::fs::read_dir(apps.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "no temp file is left: {names:?}");
        assert_eq!(appimage_target(Some(target.as_os_str())).unwrap(), target);
    }

    #[test]
    fn only_an_appimage_muster_runs_from_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        assert!(appimage_target(None)
            .unwrap_err()
            .contains("not started from an AppImage"));
        assert!(appimage_target(Some(std::ffi::OsStr::new(""))).is_err());
        assert!(
            appimage_target(Some(std::ffi::OsStr::new("Muster.AppImage")))
                .unwrap_err()
                .contains("full path")
        );
        let other = dir.path().join("muster");
        std::fs::write(&other, fake_appimage(b"x")).unwrap();
        assert!(
            appimage_target(Some(other.as_os_str())).is_err(),
            "not named .AppImage"
        );
        let script = dir.path().join("Muster.AppImage");
        std::fs::write(&script, b"#!/bin/sh\n").unwrap();
        assert!(appimage_target(Some(script.as_os_str()))
            .unwrap_err()
            .contains("not an AppImage"));
        assert!(
            appimage_target(Some(dir.path().join("gone.AppImage").as_os_str()))
                .unwrap_err()
                .contains("gone")
        );
        #[cfg(unix)]
        {
            let real = dir.path().join("real.AppImage");
            std::fs::write(&real, fake_appimage(b"x")).unwrap();
            let link = dir.path().join("link.AppImage");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(appimage_target(Some(link.as_os_str()))
                .unwrap_err()
                .contains("not a regular file"));
            assert_eq!(appimage_target(Some(real.as_os_str())).unwrap(), real);
        }
        if !cfg!(target_os = "linux") {
            assert!(appimage_here().is_err(), "only Linux runs AppImages");
        }
    }

    #[test]
    fn a_staged_update_is_downloaded_until_something_installs_it() {
        let home = tempfile::tempdir().unwrap();
        let staged = staged_root_dir(home.path());
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("Muster-update.zip"), b"zip").unwrap();
        let mut p = PersistedUpdateState {
            latest_version: Some("99.0.0".into()),
            download_url: Some("https://example.com/Muster-99.0.0.zip".into()),
            // what an older Muster wrote once it had staged an update
            status: "ready_to_restart".into(),
            staged_version: Some("99.0.0".into()),
            staged_artifact: Some("Muster-update.zip".into()),
            ..PersistedUpdateState::default()
        };
        let d = to_doc(home.path(), &p);
        assert_eq!(d.status, "downloaded");
        assert!(!d.restart_applies);
        assert!(d
            .staged_path
            .as_deref()
            .unwrap()
            .ends_with("Muster-update.zip"));
        let hint = d.install_hint.unwrap();
        assert!(
            hint.contains("not installed") && hint.contains(&d.release_url),
            "{hint}"
        );
        // installed in place (the Linux AppImage): only now does a restart run it
        p.installed_to = Some("/opt/Muster.AppImage".into());
        p.staged_artifact = None;
        let d = to_doc(home.path(), &p);
        assert_eq!(d.status, "ready_to_restart");
        assert!(d.restart_applies && d.staged_path.is_none());
        assert!(d.install_hint.unwrap().contains("restart Muster"));
    }

    #[test]
    fn an_appimage_update_with_nothing_to_replace_says_so_before_any_download() {
        if std::env::var_os("APPIMAGE").is_some() {
            return; // this test process runs from an AppImage
        }
        let home = tempfile::tempdir().unwrap();
        let p = PersistedUpdateState {
            latest_version: Some("99.0.0".into()),
            download_url: Some("https://example.com/Muster-99.0.0-x86_64.AppImage".into()),
            status: "available".into(),
            ..PersistedUpdateState::default()
        };
        let d = to_doc(home.path(), &p);
        assert_eq!(d.status, "available");
        assert!(!d.can_apply);
        let hint = d.install_hint.unwrap();
        assert!(
            hint.contains("Install v99.0.0 from") && hint.contains(&d.release_url),
            "{hint}"
        );
    }

    #[test]
    fn the_release_page_is_the_manifest_repository_s() {
        assert_eq!(release_url_of(DEFAULT_MANIFEST_URL), RELEASES_URL);
        assert_eq!(
            release_url_of("https://github.com/o-1/r.x/releases/download/v1/latest.json"),
            "https://github.com/o-1/r.x/releases/latest"
        );
        for other in [
            "http://127.0.0.1:9/latest.json",
            "https://github.com/o/r/blob/main/latest.json",
            "https://github.com/o/r%20x/releases/latest",
        ] {
            assert_eq!(release_url_of(other), RELEASES_URL, "{other}");
        }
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
        let st = std::process::Command::new(tar_bin())
            .args(&args)
            .status()
            .unwrap();
        assert!(st.success());
        let sha = sha256_file(&archive).unwrap();
        (archive, sha)
    }

    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    struct AsyncEnvGuard {
        _lock: tokio::sync::MutexGuard<'static, ()>,
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl AsyncEnvGuard {
        async fn set(vars: &[(&'static str, &str)]) -> Self {
            let lock = ENV_LOCK.lock().await;
            let mut saved = Vec::with_capacity(vars.len());
            for &(k, v) in vars {
                saved.push((k, std::env::var_os(k)));
                std::env::set_var(k, v);
            }
            Self { _lock: lock, saved }
        }
    }

    impl Drop for AsyncEnvGuard {
        fn drop(&mut self) {
            for (k, prev) in self.saved.drain(..).rev() {
                match prev {
                    Some(v) => std::env::set_var(k, v),
                    None => std::env::remove_var(k),
                }
            }
        }
    }

    #[tokio::test]
    async fn http_updates_roundtrip_check_apply_and_security_rejections() {
        use axum::{routing::get, Router};

        let artifacts = tempfile::tempdir().unwrap();
        let (good_tar, good_sha) = make_test_tarball(
            artifacts.path(),
            "good.app.tar.gz",
            &[("Muster.app/Contents/MacOS/muster-app", b"new-muster-binary")],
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

        let _env_guard = AsyncEnvGuard::set(&[
            ("MUSTER_UPDATE_MANIFEST_URL", &manifest_url),
            ("MUSTER_APP_VERSION", "0.9.0"),
        ])
        .await;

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
            .header("X-Muster", "1")
            .json(&serde_json::json!({"channel": "nightly"}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_prefs.status(), 400);

        let prefs_doc: UpdateStatusDoc = client
            .post(format!("{origin}/api/v1/updates/prefs"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Muster", "1")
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
                    "url": "http://evil.example/Muster.app.tar.gz",
                    "sha256": good_sha
                }
            }
        });
        let chk: UpdateStatusDoc = client
            .post(format!("{origin}/api/v1/updates/check"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Muster", "1")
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
            .header("X-Muster", "1")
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
            .header("X-Muster", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        let bad_sha_apply = client
            .post(format!("{origin}/api/v1/updates/apply"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Muster", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_sha_apply.status(), 400);
        assert!(!staged_root_dir(home.path()).join("Muster.app").exists());

        // 5. Path outside Muster.app fails closed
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
            .header("X-Muster", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        let bad_tar_apply = client
            .post(format!("{origin}/api/v1/updates/apply"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Muster", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_tar_apply.status(), 400);
        assert!(!staged_root_dir(home.path()).join("Muster.app").exists());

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
            .header("X-Muster", "1")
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
            .header("X-Muster", "1")
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        // checked and staged; nothing installs a staged bundle, so a restart would not apply it
        assert_eq!(ok_apply.status, "downloaded");
        assert!(!ok_apply.restart_applies);
        assert!(ok_apply
            .staged_path
            .as_deref()
            .unwrap()
            .ends_with("Muster.app"));
        assert!(ok_apply
            .install_hint
            .as_deref()
            .unwrap()
            .contains("not installed"));
        assert_eq!(
            std::fs::read(
                staged_root_dir(home.path())
                    .join("Muster.app")
                    .join("Contents/MacOS/muster-app")
            )
            .unwrap(),
            b"new-muster-binary"
        );

        mock_handle.abort();
        handle.stop().await;
    }
}

//! Small helpers: time, tokens, constant-time compare, error replies.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Days since 1970-01-01 to (year, month, day), Howard Hinnant's civil-from-days.
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn rfc3339(secs: u64) -> String {
    let secs = secs as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let (y, m, d) = civil(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

pub fn now_rfc3339() -> String {
    rfc3339(now_secs())
}

/// `YYYY-MM-DDTHH:MM:SS` with an optional fraction and a `Z` or `+00:00` offset; other offsets
/// are applied. Anything else is `None`.
pub fn parse_rfc3339(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b' ') {
        return None;
    }
    let n = |a: usize, z: usize| s.get(a..z)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (
        n(0, 4)?,
        n(5, 7)?,
        n(8, 10)?,
        n(11, 13)?,
        n(14, 16)?,
        n(17, 19)?,
    );
    let mut rest = &s[19..];
    if let Some(r) = rest.strip_prefix('.') {
        let digits = r.chars().take_while(char::is_ascii_digit).count();
        rest = &r[digits..];
    }
    let off = if rest == "Z" || rest.is_empty() {
        0
    } else if rest.len() == 6 && (rest.starts_with('+') || rest.starts_with('-')) {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let oh: i64 = rest.get(1..3)?.parse().ok()?;
        let om: i64 = rest.get(4..6)?.parse().ok()?;
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };
    let t = days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + se - off;
    u64::try_from(t).ok()
}

/// The offset of local time from UTC at `now`, in seconds (east is positive).
pub fn local_offset_secs(now: u64) -> i64 {
    #[cfg(unix)]
    {
        // SAFETY: localtime_r writes only into `tm`, which is zeroed and owned here.
        unsafe {
            let t = now as libc::time_t;
            let mut tm: libc::tm = std::mem::zeroed();
            if !libc::localtime_r(&t, &mut tm).is_null() {
                return tm.tm_gmtoff as i64;
            }
        }
        0
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: GetLocalTime fills the zeroed struct it is given.
        let st = unsafe {
            let mut st: SYSTEMTIME = std::mem::zeroed();
            GetLocalTime(&mut st);
            st
        };
        let local = days_from_civil(st.wYear as i64, st.wMonth as i64, st.wDay as i64) * 86400
            + st.wHour as i64 * 3600
            + st.wMinute as i64 * 60
            + st.wSecond as i64;
        // a second may tick between the two clocks: zone offsets are multiples of 15 minutes
        let raw = local - now as i64;
        ((raw as f64 / 900.0).round() as i64) * 900
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = now;
        0
    }
}

/// The start of the local day containing `now`, as epoch seconds, for a zone `offset` seconds
/// east of UTC.
pub fn midnight_at(now: u64, offset: i64) -> u64 {
    let local = now as i64 + offset;
    (local - local.rem_euclid(86400) - offset).max(0) as u64
}

/// Local midnight today, as epoch seconds (the platform's own zone, on every OS).
#[allow(dead_code)] // the clock-injected `midnight_at` is what /money uses now
pub fn local_midnight() -> u64 {
    let now = now_secs();
    midnight_at(now, local_offset_secs(now))
}

/// The git branch of the checkout holding `cwd`, read from `.git/HEAD` and nothing else. git is
/// never spawned (its hooks and filters must not run for a label). A `.git` file points at a
/// worktree's gitdir only when that directory sits under a `worktrees` or `modules` folder; every
/// file read is bounded; a symlinked `.git` or `HEAD`, a missing file or anything unexpected is
/// `None`. A detached HEAD reads `detached 1a2b3c4`.
pub fn git_branch(cwd: &std::path::Path) -> Option<String> {
    use std::io::Read;
    use std::path::{Path, PathBuf};
    fn small(p: &Path) -> Option<String> {
        let m = std::fs::symlink_metadata(p).ok()?;
        if !m.is_file() || m.len() > 4096 {
            return None;
        }
        let mut b = String::new();
        std::fs::File::open(p)
            .ok()?
            .take(4096)
            .read_to_string(&mut b)
            .ok()?;
        Some(b)
    }
    let mut dir: PathBuf = cwd.to_path_buf();
    for _ in 0..40 {
        let dot = dir.join(".git");
        if let Ok(m) = std::fs::symlink_metadata(&dot) {
            let gitdir = if m.is_dir() {
                dot
            } else if m.is_file() {
                let text = small(&dot)?;
                let target = text.lines().next()?.strip_prefix("gitdir:")?.trim();
                let t = Path::new(target);
                let t = if t.is_absolute() {
                    t.to_path_buf()
                } else {
                    dir.join(t)
                };
                let t = std::fs::canonicalize(t).ok()?;
                let kind = t.parent()?.file_name()?.to_str()?;
                if kind != "worktrees" && kind != "modules" {
                    return None;
                }
                t
            } else {
                return None;
            };
            let head = small(&gitdir.join("HEAD"))?;
            let head = head.lines().next()?.trim();
            if let Some(r) = head.strip_prefix("ref: refs/heads/") {
                let ok = !r.is_empty()
                    && r.len() <= 100
                    && !r.contains("..")
                    && r.chars().all(|c| !c.is_control());
                return ok.then(|| aura_core::sanitize::clean(r));
            }
            let hex = head.len() == 40 && head.chars().all(|c| c.is_ascii_hexdigit());
            return hex.then(|| format!("detached {}", &head[..7]));
        }
        if !dir.pop() {
            return None;
        }
    }
    None
}

pub fn token() -> anyhow::Result<String> {
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Compare two strings without an early exit on the first differing byte.
pub fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut d = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        d |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    d == 0
}

pub fn err(status: StatusCode, msg: impl AsRef<str>) -> Response {
    let m = aura_core::sanitize::mask_secrets(&aura_core::sanitize::clean_trunc(msg.as_ref(), 400));
    (status, Json(json!({"error": m}))).into_response()
}

pub type ApiResult = Result<Json<Value>, Response>;

pub fn bad(msg: impl AsRef<str>) -> Response {
    err(StatusCode::BAD_REQUEST, msg)
}

pub fn conflict(msg: impl AsRef<str>) -> Response {
    err(StatusCode::CONFLICT, msg)
}

pub fn not_found(msg: impl AsRef<str>) -> Response {
    err(StatusCode::NOT_FOUND, msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_round_trips() {
        let t = 1_794_682_646;
        assert_eq!(parse_rfc3339(&rfc3339(t)), Some(t));
        assert_eq!(
            parse_rfc3339("2026-11-20T03:59:59.566442+00:00"),
            parse_rfc3339("2026-11-20T03:59:59Z")
        );
        assert_eq!(parse_rfc3339("nonsense"), None);
    }

    #[test]
    fn midnight_is_local_not_utc() {
        let t = |s: &str| parse_rfc3339(s).unwrap();
        // 8 p.m. in New York (UTC-5) on Nov 14 is already Nov 15 in UTC: "today" starts Nov 14 05:00Z
        assert_eq!(
            midnight_at(t("2026-11-15T01:00:00Z"), -5 * 3600),
            t("2026-11-14T05:00:00Z")
        );
        // 7 a.m. in Tokyo (UTC+9) is still the previous day in UTC
        assert_eq!(
            midnight_at(t("2026-11-13T22:00:00Z"), 9 * 3600),
            t("2026-11-13T15:00:00Z")
        );
        assert_eq!(
            midnight_at(t("2026-11-14T12:00:00Z"), 0),
            t("2026-11-14T00:00:00Z")
        );
    }

    #[test]
    fn the_platform_zone_gives_a_sane_midnight() {
        let now = now_secs();
        let off = local_offset_secs(now);
        assert!(off.abs() <= 14 * 3600 && off % 900 == 0, "offset {off}");
        let m = local_midnight();
        assert!(m <= now && now - m < 86400 + 3600, "midnight {m} now {now}");
    }

    fn repo(head: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".git")).unwrap();
        std::fs::write(d.path().join(".git/HEAD"), head).unwrap();
        d
    }

    #[test]
    fn the_branch_comes_from_head_in_a_normal_repo_and_from_a_subfolder() {
        let d = repo("ref: refs/heads/improve/names\n");
        assert_eq!(git_branch(d.path()).as_deref(), Some("improve/names"));
        let sub = d.path().join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(git_branch(&sub).as_deref(), Some("improve/names"));
    }

    #[test]
    fn a_worktree_git_file_is_followed_only_into_a_worktrees_folder() {
        let main = repo("ref: refs/heads/main\n");
        let wt = main.path().join(".git/worktrees/w1");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join("HEAD"), "ref: refs/heads/feature\n").unwrap();
        let tree = tempfile::tempdir().unwrap();
        std::fs::write(
            tree.path().join(".git"),
            format!("gitdir: {}\n", wt.display()),
        )
        .unwrap();
        assert_eq!(git_branch(tree.path()).as_deref(), Some("feature"));
        // a pointer anywhere else is refused, even to a real gitdir
        let elsewhere = main.path().join(".git");
        let t2 = tempfile::tempdir().unwrap();
        std::fs::write(
            t2.path().join(".git"),
            format!("gitdir: {}\n", elsewhere.display()),
        )
        .unwrap();
        assert_eq!(git_branch(t2.path()), None);
    }

    #[test]
    fn detached_garbage_and_missing_heads_are_handled() {
        let sha = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            git_branch(repo(&format!("{sha}\n")).path()).as_deref(),
            Some("detached 0123456")
        );
        assert_eq!(git_branch(repo("what is this\n").path()), None);
        assert_eq!(git_branch(repo("ref: refs/heads/a..b\n").path()), None);
        assert_eq!(git_branch(repo(&"x".repeat(9000)).path()), None);
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".git")).unwrap();
        assert_eq!(git_branch(d.path()), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_head_or_git_dir_is_not_followed() {
        let d = tempfile::tempdir().unwrap();
        let real = repo("ref: refs/heads/secret\n");
        std::fs::create_dir_all(d.path().join(".git")).unwrap();
        std::os::unix::fs::symlink(real.path().join(".git/HEAD"), d.path().join(".git/HEAD"))
            .unwrap();
        assert_eq!(git_branch(d.path()), None);
        let e = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(real.path().join(".git"), e.path().join(".git")).unwrap();
        assert_eq!(git_branch(e.path()), None);
    }

    #[test]
    fn ct_eq_is_exact() {
        assert!(ct_eq("abc", "abc"));
        assert!(!ct_eq("abc", "abd") && !ct_eq("abc", "ab") && !ct_eq("", "a"));
    }
}

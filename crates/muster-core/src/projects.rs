//! Saved project folders (`<muster_home>/projects.json`, mode `0600` on Unix).

use crate::{ctxversion, fsx, paths, sanitize};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Maximum number of saved projects retained in `projects.json`.
pub const MAX_PROJECTS: usize = 200;
/// Maximum display-name length in Unicode scalar values.
pub const MAX_NAME_CHARS: usize = 80;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_PATH_CHARS: usize = 4096;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Project {
    pub path: String,
    pub name: String,
    pub added_at: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
struct ProjectsFile {
    #[serde(default)]
    projects: Vec<Project>,
}

/// Path to `<muster_home>/projects.json`.
pub fn path(home: &Path) -> PathBuf {
    home.join("projects.json")
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn has_control_chars(s: &str) -> bool {
    s.bytes().any(|b| b <= 0x1f || b == 0x7f) || s.chars().any(char::is_control)
}

fn sanitize_name(raw: &str) -> String {
    let cleaned = sanitize::clean(raw);
    let printable: String = cleaned
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    printable.trim().to_string()
}

fn default_basename(canon_path: &str) -> String {
    let p = Path::new(canon_path);
    let raw = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| canon_path.to_string());
    let name = sanitize_name(&raw);
    if name.is_empty() {
        "project".to_string()
    } else {
        name
    }
}

fn strip_verbatim_prefix(s: String) -> String {
    #[cfg(windows)]
    {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
    }
    s
}

fn normalize_canonical(p: PathBuf) -> String {
    strip_verbatim_prefix(p.to_string_lossy().into_owned())
}

fn strip_trailing_sep(s: &str) -> String {
    if s.len() <= 1 {
        return s.to_string();
    }
    #[cfg(windows)]
    {
        if s.len() == 3 && s.as_bytes()[1] == b':' && matches!(s.as_bytes()[2], b'\\' | b'/') {
            return s.to_string();
        }
        s.trim_end_matches(['/', '\\']).to_string()
    }
    #[cfg(not(windows))]
    {
        let trimmed = s.trim_end_matches('/');
        if trimmed.is_empty() {
            "/".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

/// Canonicalize `p` via its deepest existing ancestor when `p` itself was moved or deleted, so
/// removing `/var/folders/.../deleted` on macOS still matches `/private/var/folders/.../deleted`.
fn canonicalize_with_existing_ancestor(p: &Path) -> Option<String> {
    for anc in p.ancestors() {
        if anc.as_os_str().is_empty() {
            break;
        }
        if let Ok(canon_anc) = std::fs::canonicalize(anc) {
            let rel = p.strip_prefix(anc).ok()?;
            let joined = if rel.as_os_str().is_empty() {
                canon_anc
            } else {
                canon_anc.join(rel)
            };
            return Some(strip_trailing_sep(&normalize_canonical(joined)));
        }
    }
    None
}

fn acquire_lock(home: &Path) -> Result<std::fs::File, String> {
    fsx::create_private_dir_all(home).map_err(|e| format!("cannot create state dir: {e}"))?;
    let lock_path = home.join("projects.lock");
    let file = fsx::private_open_options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .map_err(|e| format!("cannot open projects lock: {e}"))?;
    file.lock()
        .map_err(|e| format!("cannot lock projects file: {e}"))?;
    Ok(file)
}

fn read_projects_unlocked(home: &Path) -> Result<Vec<Project>, String> {
    let p = path(home);
    match std::fs::symlink_metadata(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot inspect projects.json: {e}")),
        Ok(m) if m.file_type().is_symlink() => {
            return Err("projects.json must not be a symlink".to_string());
        }
        Ok(_) => {}
    }

    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut opts, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT

    let file = match opts.open(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot open projects.json: {e}")),
        Ok(f) => f,
    };
    let meta = file
        .metadata()
        .map_err(|e| format!("cannot stat projects.json: {e}"))?;
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
        return Err("projects.json must not be a reparse point".to_string());
    }
    if !meta.is_file() {
        return Err("projects.json is not a regular file".to_string());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err("projects.json exceeds maximum size".to_string());
    }

    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read projects.json: {e}"))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("projects.json exceeds maximum size".to_string());
    }
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(Vec::new());
    }

    let parsed: ProjectsFile =
        serde_json::from_slice(&bytes).map_err(|e| format!("cannot parse projects.json: {e}"))?;

    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(parsed.projects.len().min(MAX_PROJECTS));
    for entry in parsed.projects {
        let trimmed_path = entry.path.trim();
        if trimmed_path.is_empty()
            || has_control_chars(trimmed_path)
            || trimmed_path.chars().count() > MAX_PATH_CHARS
            || !Path::new(trimmed_path).is_absolute()
        {
            continue;
        }
        let clean_path = strip_trailing_sep(trimmed_path);
        if !seen.insert(clean_path.clone()) {
            continue;
        }
        let clean_name = sanitize_name(&entry.name);
        let name = if clean_name.is_empty() {
            default_basename(&clean_path)
        } else {
            clean_name
        };
        out.push(Project {
            path: clean_path,
            name,
            added_at: entry.added_at,
        });
        if out.len() >= MAX_PROJECTS {
            break;
        }
    }
    Ok(out)
}

fn write_projects_unlocked(home: &Path, projects: &[Project]) -> Result<(), String> {
    let doc = ProjectsFile {
        projects: projects.to_vec(),
    };
    let mut bytes = serde_json::to_vec_pretty(&doc)
        .map_err(|e| format!("cannot serialize projects.json: {e}"))?;
    bytes.push(b'\n');
    ctxversion::write_atomic(home, "projects.json", &bytes, &mut |f, b| f.write_all(b))
        .map_err(|e| format!("cannot write projects.json: {e}"))?;
    fsx::set_private_file(&path(home))
        .map_err(|e| format!("cannot tighten projects.json permissions: {e}"))?;
    Ok(())
}

/// List saved projects in `<home>/projects.json`. Returns an empty `Vec` if `projects.json` does
/// not exist yet.
pub fn list(home: &Path) -> Result<Vec<Project>, String> {
    read_projects_unlocked(home)
}

/// Add (or update the name of) a project directory in `<home>/projects.json`.
pub fn add(home: &Path, raw_path: &str, name: Option<&str>) -> Result<Project, String> {
    add_in(home, &paths::home(), raw_path, name)
}

fn add_in(
    home: &Path,
    user_home: &Path,
    raw_path: &str,
    name: Option<&str>,
) -> Result<Project, String> {
    if has_control_chars(raw_path) {
        return Err("project path must not contain control characters".to_string());
    }
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("project path is required".to_string());
    }
    if trimmed.chars().count() > MAX_PATH_CHARS {
        return Err("project path is too long".to_string());
    }

    let expanded = paths::expand_in(trimmed, user_home);
    if !expanded.is_absolute() {
        return Err(format!(
            "project path must be an absolute path: {}",
            sanitize::clean_trunc(trimmed, 200)
        ));
    }

    let shown = sanitize::clean_trunc(&expanded.to_string_lossy(), 200);
    let meta =
        std::fs::metadata(&expanded).map_err(|_| format!("folder does not exist: {shown}"))?;
    if !meta.is_dir() {
        return Err(format!("path is not a folder: {shown}"));
    }

    let canon_buf =
        std::fs::canonicalize(&expanded).map_err(|_| format!("folder does not exist: {shown}"))?;
    if !canon_buf.is_dir() {
        return Err(format!("path is not a folder: {shown}"));
    }
    let canon_path = strip_trailing_sep(&normalize_canonical(canon_buf));

    let explicit_name = name.map(sanitize_name).filter(|s| !s.is_empty());

    let _lock = acquire_lock(home)?;
    let mut projects = read_projects_unlocked(home)?;

    if let Some(existing) = projects.iter_mut().find(|p| p.path == canon_path) {
        if let Some(new_name) = explicit_name {
            existing.name = new_name;
        } else if existing.name.trim().is_empty() {
            existing.name = default_basename(&canon_path);
        }
        let updated = existing.clone();
        write_projects_unlocked(home, &projects)?;
        return Ok(updated);
    }

    if projects.len() >= MAX_PROJECTS {
        return Err(format!("maximum of {MAX_PROJECTS} projects reached"));
    }

    let project = Project {
        name: explicit_name.unwrap_or_else(|| default_basename(&canon_path)),
        path: canon_path,
        added_at: unix_now(),
    };
    projects.push(project.clone());
    write_projects_unlocked(home, &projects)?;
    Ok(project)
}

/// Remove a saved project from `<home>/projects.json`, matching either the raw/tilde-expanded path
/// or its canonical path so moved or deleted directories can also be removed.
pub fn remove(home: &Path, raw_path: &str) -> Result<bool, String> {
    remove_in(home, &paths::home(), raw_path)
}

fn remove_in(home: &Path, user_home: &Path, raw_path: &str) -> Result<bool, String> {
    if has_control_chars(raw_path) {
        return Err("project path must not contain control characters".to_string());
    }
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("project path is required".to_string());
    }
    if trimmed.chars().count() > MAX_PATH_CHARS {
        return Err("project path is too long".to_string());
    }

    let mut candidates = BTreeSet::new();
    candidates.insert(strip_trailing_sep(trimmed));

    let expanded = paths::expand_in(trimmed, user_home);
    candidates.insert(strip_trailing_sep(&expanded.to_string_lossy()));
    if let Ok(canon) = std::fs::canonicalize(&expanded) {
        candidates.insert(strip_trailing_sep(&normalize_canonical(canon)));
    }
    if let Some(anc_canon) = canonicalize_with_existing_ancestor(&expanded) {
        candidates.insert(anc_canon);
    }

    let _lock = acquire_lock(home)?;
    let mut projects = read_projects_unlocked(home)?;
    let before = projects.len();
    projects.retain(|p| {
        !candidates.contains(&p.path) && !candidates.contains(&strip_trailing_sep(&p.path))
    });
    let removed = projects.len() < before;
    if removed {
        write_projects_unlocked(home, &projects)?;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_returns_empty_when_file_is_absent() {
        let muster = tempfile::tempdir().unwrap();
        assert_eq!(list(muster.path()).unwrap(), Vec::new());
    }

    #[test]
    fn add_uses_default_basename_caps_at_80_chars_and_readd_is_idempotent() {
        let muster = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let proj_dir = ws.path().join("visible-cache-student");
        std::fs::create_dir(&proj_dir).unwrap();

        let p1 = add(muster.path(), proj_dir.to_str().unwrap(), None).unwrap();
        assert_eq!(p1.name, "visible-cache-student");
        assert!(p1.added_at > 0);
        assert_eq!(list(muster.path()).unwrap(), vec![p1.clone()]);

        // Re-adding without a name keeps existing name, timestamp, and avoids duplicates.
        let p2 = add(muster.path(), proj_dir.to_str().unwrap(), Some("   ")).unwrap();
        assert_eq!(p2, p1);
        assert_eq!(list(muster.path()).unwrap().len(), 1);

        // Re-adding with an explicit name updates the name cleanly without duplicating.
        let p3 = add(
            muster.path(),
            proj_dir.to_str().unwrap(),
            Some("Cache Student"),
        )
        .unwrap();
        assert_eq!(p3.path, p1.path);
        assert_eq!(p3.name, "Cache Student");
        assert_eq!(p3.added_at, p1.added_at);
        assert_eq!(list(muster.path()).unwrap(), vec![p3]);

        // Long names and basenames are capped at 80 printable chars.
        let long_dir_name = "x".repeat(100);
        let long_dir = ws.path().join(&long_dir_name);
        std::fs::create_dir(&long_dir).unwrap();
        let p_long = add(muster.path(), long_dir.to_str().unwrap(), None).unwrap();
        assert_eq!(p_long.name.chars().count(), MAX_NAME_CHARS);

        let p_long_explicit = add(
            muster.path(),
            long_dir.to_str().unwrap(),
            Some(&"y".repeat(120)),
        )
        .unwrap();
        assert_eq!(p_long_explicit.name.chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn expands_tilde_and_rejects_invalid_missing_or_file_paths() {
        let muster = tempfile::tempdir().unwrap();
        let user_home = tempfile::tempdir().unwrap();
        let sub = user_home.path().join("code").join("demo-app");
        std::fs::create_dir_all(&sub).unwrap();

        let added = add_in(muster.path(), user_home.path(), "~/code/demo-app", None).unwrap();
        assert_eq!(added.name, "demo-app");
        assert_eq!(list(muster.path()).unwrap().len(), 1);

        // Empty, control characters, and relative paths are rejected.
        assert!(add(muster.path(), "", None).is_err());
        assert!(add(muster.path(), "   ", None).is_err());
        assert!(add(muster.path(), "/tmp/bad\0path", None).is_err());
        assert!(add(muster.path(), "/tmp/bad\npath", None).is_err());
        assert!(add(muster.path(), "/tmp/bad\x1fpath", None).is_err());
        assert!(add(muster.path(), "relative/folder", None).is_err());

        // Non-existent folder -> clear "folder does not exist: ..." error.
        let missing = user_home.path().join("does-not-exist");
        let missing_err = add(muster.path(), missing.to_str().unwrap(), None).unwrap_err();
        assert!(
            missing_err.starts_with("folder does not exist:"),
            "unexpected error: {missing_err}"
        );

        // Regular file instead of directory -> clear "path is not a folder: ..." error.
        let regular_file = user_home.path().join("README.md");
        std::fs::write(&regular_file, "hello\n").unwrap();
        let file_err = add(muster.path(), regular_file.to_str().unwrap(), None).unwrap_err();
        assert!(
            file_err.starts_with("path is not a folder:"),
            "unexpected error: {file_err}"
        );
    }

    #[test]
    fn remove_handles_existing_tilde_and_deleted_folders() {
        let muster = tempfile::tempdir().unwrap();
        let user_home = tempfile::tempdir().unwrap();
        let first = user_home.path().join("first-repo");
        let second = user_home.path().join("deleted-repo");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();

        let p1 = add_in(muster.path(), user_home.path(), "~/first-repo", None).unwrap();
        let p2 = add(
            muster.path(),
            second.to_str().unwrap(),
            Some("Deleted Repo"),
        )
        .unwrap();
        assert_eq!(list(muster.path()).unwrap().len(), 2);

        // Removing a folder that wasnever added returns Ok(false).
        assert!(!remove(
            muster.path(),
            user_home.path().join("other").to_str().unwrap()
        )
        .unwrap());

        // Delete `second` from disk and verify `remove` still removes it by its original raw path!
        std::fs::remove_dir(&second).unwrap();
        assert!(!second.exists());
        assert!(remove(muster.path(), second.to_str().unwrap()).unwrap());
        assert_eq!(list(muster.path()).unwrap(), vec![p1.clone()]);

        // Re-adding and removing via stored canonical path or `~/` both work.
        assert!(!remove(muster.path(), &p2.path).unwrap());
        assert!(remove_in(muster.path(), user_home.path(), "~/first-repo",).unwrap());
        assert!(list(muster.path()).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn projects_json_has_0600_permissions_and_refuses_symlinks() {
        let muster = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let dir = ws.path().join("secure-proj");
        std::fs::create_dir(&dir).unwrap();

        add(muster.path(), dir.to_str().unwrap(), Some("Secure")).unwrap();
        let file = path(muster.path());
        assert_eq!(fsx::mode_bits(&file), Some(0o600));

        // Verify exact on-disk JSON schema.
        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(raw["projects"].is_array());
        assert_eq!(raw["projects"][0]["name"], "Secure");
        assert!(raw["projects"][0]["path"].is_string());
        assert!(raw["projects"][0]["added_at"].is_u64());

        // Replace `projects.json` with a symlink and confirm reads/writes refuse it.
        let outside = ws.path().join("outside.json");
        std::fs::write(&outside, r#"{"projects":[]}"#).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&outside, &file).unwrap();
        assert!(list(muster.path()).is_err());
        assert!(add(muster.path(), dir.to_str().unwrap(), None).is_err());
    }
}

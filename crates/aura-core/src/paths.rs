//! Home, `~` expansion and aura's own state directory.

use std::path::{Path, PathBuf};

/// The user's home directory on every OS: `$HOME` on Unix; `%USERPROFILE%` (then `$HOME`, which
/// Git Bash sets, then `%HOMEDRIVE%%HOMEPATH%`) on Windows.
pub fn home() -> PathBuf {
    #[cfg(windows)]
    {
        for v in ["USERPROFILE", "HOME"] {
            if let Some(p) = std::env::var_os(v).filter(|p| !p.is_empty()) {
                return PathBuf::from(p);
            }
        }
        if let (Some(d), Some(p)) = (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH")) {
            let mut h = d;
            h.push(p);
            return PathBuf::from(h);
        }
        PathBuf::from("C:\\")
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"))
    }
}

/// Expand a leading `~/` (or a bare `~`; also `~\` on Windows). Nothing else is expanded: no
/// `$VAR`, no `%VAR%`, no globs.
pub fn expand(p: &str) -> PathBuf {
    expand_in(p, &home())
}

/// Expand a path relative to the user home configured for a session.
pub fn expand_in(p: &str, user_home: &Path) -> PathBuf {
    if p == "~" {
        user_home.to_owned()
    } else if let Some(rest) = p.strip_prefix("~/") {
        user_home.join(rest)
    } else if let Some(rest) = cfg!(windows).then(|| p.strip_prefix("~\\")).flatten() {
        user_home.join(rest)
    } else {
        PathBuf::from(p)
    }
}

/// aura's state directory: `$AURA_HOME`, else `~/.aura-ai`.
pub fn aura_home() -> PathBuf {
    match std::env::var_os("AURA_HOME") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => home().join(".aura-ai"),
    }
}

/// Extensions Windows runs as programs, from `%PATHEXT%` (default `.COM;.EXE;.BAT;.CMD`),
/// lower-cased with the dot.
#[cfg(windows)]
fn pathext() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_default();
    let mut v: Vec<String> = raw
        .split(';')
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| e.starts_with('.') && e.len() > 1)
        .collect();
    if v.is_empty() {
        v = [".com", ".exe", ".bat", ".cmd"]
            .iter()
            .map(|s| s.to_string())
            .collect();
    }
    v
}

/// Is `p` a regular file aura may run? Unix: has an execute bit. Windows: has no execute bit,
/// so the extension decides (`%PATHEXT%`).
pub fn is_executable(p: &Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else {
        return false;
    };
    if !m.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o111 != 0
    }
    #[cfg(windows)]
    {
        let ext = p
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()));
        ext.is_some_and(|e| pathext().contains(&e))
    }
}

/// The path `name` would run as in directory `dir`: on Unix `dir/name`; on Windows `dir/name`
/// when it already ends in a PATHEXT extension, else `dir/name` + each PATHEXT extension in turn.
fn in_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    #[cfg(windows)]
    {
        if is_executable(&direct) {
            return Some(direct);
        }
        for e in pathext() {
            let p = dir.join(format!("{name}{e}"));
            if is_executable(&p) {
                return Some(p);
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        is_executable(&direct).then_some(direct)
    }
}

/// Resolve an explicit candidate path: as is, and on Windows also with each PATHEXT extension.
pub fn resolve_file(p: &Path) -> Option<PathBuf> {
    let name = p.file_name()?.to_string_lossy().into_owned();
    in_dir(p.parent().unwrap_or(Path::new("")), &name)
}

/// Search `$PATH` for an executable called `name` (Windows: honouring `%PATHEXT%`).
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|d| in_dir(&d, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_tilde_only() {
        assert!(expand("~/x/y").ends_with("x/y"));
        assert_eq!(expand("/abs/p"), PathBuf::from("/abs/p"));
        assert_eq!(expand("~"), home());
        assert_eq!(expand("$HOME/p"), PathBuf::from("$HOME/p"));
    }

    #[cfg(windows)]
    #[test]
    fn which_honours_pathext() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("fakeagent.cmd"), "@echo off\r\n").unwrap();
        std::fs::write(d.path().join("notrun.txt"), "x").unwrap();
        // `which` is `in_dir` over each PATH entry; testing `in_dir` avoids mutating PATH.
        let found = in_dir(d.path(), "fakeagent").expect("fakeagent.cmd via PATHEXT");
        assert_eq!(found, d.path().join("fakeagent.cmd"));
        assert!(in_dir(d.path(), "notrun").is_none());
        assert!(resolve_file(&d.path().join("fakeagent")).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn execute_bit_decides_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x");
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        assert!(!is_executable(&p));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(is_executable(&p));
        assert_eq!(resolve_file(&p), Some(p));
    }
}

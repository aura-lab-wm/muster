//! Home, `~` expansion and aura's own state directory.

use std::path::{Path, PathBuf};

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Expand a leading `~/` (or a bare `~`). Nothing else is expanded: no `$VAR`, no globs.
pub fn expand(p: &str) -> PathBuf {
    if p == "~" {
        home()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home().join(rest)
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

/// Is `p` a regular file with an execute bit?
pub fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Search `$PATH` for an executable called `name`.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| is_executable(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_tilde_only() {
        assert!(expand("~/x/y").ends_with("x/y"));
        assert_eq!(expand("/abs/p"), PathBuf::from("/abs/p"));
        assert_eq!(expand("$HOME/p"), PathBuf::from("$HOME/p"));
    }
}

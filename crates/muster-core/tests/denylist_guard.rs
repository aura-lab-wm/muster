//! The banned family's name is written in exactly one non-test constant. This test reads every
//! shipped source file and fails if the name appears anywhere else.

use muster_core::denylist::BANNED_FAMILY;
use std::path::{Path, PathBuf};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "target"
            || name == "node_modules"
            || name == "dist"
            || name == ".git"
            || name == "docs"
            || name.starts_with('.') && name != ".github"
        {
            continue;
        }
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

#[test]
fn the_name_appears_only_in_the_constant_and_its_own_tests() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    walk(&root, &mut files);
    assert!(files.len() > 20, "walked {} files", files.len());
    let mut hits = Vec::new();
    for f in files {
        let rel = f
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/"); // Windows paths use backslashes
                                 // The constant lives in denylist.rs; this file's own test names it through the constant.
        if rel.ends_with("crates/muster-core/src/denylist.rs") || rel.ends_with("Cargo.lock") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        let squashed: String = text
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        if squashed.contains(BANNED_FAMILY) {
            hits.push(rel);
        }
    }
    assert!(hits.is_empty(), "the banned name appears in: {hits:?}");
}

#[test]
fn builtin_registry_and_its_json_never_name_it() {
    let reg = muster_core::registry::Registry::builtin().unwrap();
    for m in &reg.agents {
        let j = serde_json::to_string(m).unwrap();
        assert!(!muster_core::denylist::is_banned(&j), "{}", m.name);
    }
}

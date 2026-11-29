//! The workspace crates carry the desktop app's version, so `partita --version` (and the
//! version the server reports) is the release's number. A release that bumps
//! apps/desktop without the workspace fails here.

use std::path::Path;

fn desktop() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/desktop")
}

fn package_version(cargo_toml: &str) -> Option<String> {
    let mut in_package = false;
    for line in cargo_toml.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package {
            if let Some(rest) = line.strip_prefix("version") {
                let v = rest
                    .trim_start()
                    .strip_prefix('=')?
                    .trim()
                    .trim_matches('"');
                return Some(v.to_string());
            }
        }
    }
    None
}

#[test]
fn crate_version_is_the_desktop_version() {
    let conf = std::fs::read_to_string(desktop().join("tauri.conf.json")).unwrap();
    let conf: serde_json::Value = serde_json::from_str(&conf).unwrap();
    let tauri = conf["version"].as_str().unwrap().trim();

    let cargo = std::fs::read_to_string(desktop().join("Cargo.toml")).unwrap();
    let desktop_crate = package_version(&cargo).expect("apps/desktop/Cargo.toml has a version");

    let ours = env!("CARGO_PKG_VERSION");
    assert_eq!(
        ours, tauri,
        "workspace version vs apps/desktop/tauri.conf.json"
    );
    assert_eq!(
        ours, desktop_crate,
        "workspace version vs apps/desktop/Cargo.toml"
    );
}

#[test]
fn reads_the_package_version_only() {
    let toml = "[package]\nname = \"x\"\nversion = \"1.2.3\"\n[dependencies]\nversion = \"9\"\n";
    assert_eq!(package_version(toml).as_deref(), Some("1.2.3"));
    assert_eq!(package_version("[dependencies]\nversion = \"9\"\n"), None);
}

fn main() {
    // `with-server` needs the muster-server crate and its path dependency line (see Cargo.toml).
    if std::env::var_os("CARGO_FEATURE_WITH_SERVER").is_some() {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates/muster-server/Cargo.toml");
        assert!(
            manifest.is_file(),
            "feature with-server needs crates/muster-server (not merged yet); run ./enable-server.sh after it is"
        );
    }
    let sha = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=MUSTER_BUILD_GIT_SHA={sha}");
    // No capability files exist on purpose: the window gets no Tauri IPC permission at all.
    tauri_build::build()
}

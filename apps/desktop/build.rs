fn main() {
    // `with-server` needs the aura-server crate and its path dependency line (see Cargo.toml).
    if std::env::var_os("CARGO_FEATURE_WITH_SERVER").is_some() {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates/aura-server/Cargo.toml");
        assert!(
            manifest.is_file(),
            "feature with-server needs crates/aura-server (not merged yet); run ./enable-server.sh after it is"
        );
    }
    // No capability files exist on purpose: the window gets no Tauri IPC permission at all.
    tauri_build::build()
}

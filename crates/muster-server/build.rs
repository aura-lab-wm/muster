//! Embed `web/dist` only when it exists at build time (`cfg(web_dist)`); the crate compiles
//! without it and then serves a placeholder page.

fn main() {
    println!("cargo:rustc-check-cfg=cfg(web_dist)");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../web/dist");
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR");
    let dist = std::path::PathBuf::from(manifest).join("../../web/dist");
    if dist.join("index.html").is_file() {
        println!("cargo:rustc-cfg=web_dist");
    }
}

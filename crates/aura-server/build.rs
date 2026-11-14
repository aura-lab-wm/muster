//! Embed `web/dist` only when it exists at build time (`cfg(web_dist)`); the crate compiles
//! without it and then serves a placeholder page.

fn main() {
    println!("cargo:rustc-check-cfg=cfg(web_dist)");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../web/dist");
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/dist");
    if dist.join("index.html").is_file() {
        println!("cargo:rustc-cfg=web_dist");
    }
}

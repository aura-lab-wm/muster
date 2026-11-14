//! aura-ai v1: the desktop shell. One window onto the local aura-server.
//!
//! Hardening, all of it deliberate:
//! * exactly one window, created here, loading `http://127.0.0.1:<port>/?t=<token>` (a free port,
//!   the per-launch token from the server);
//! * no Tauri commands (there is no invoke handler), no plugins, and no capability file, so the
//!   page gets no IPC permission at all; the UI talks to the server over HTTP and one WebSocket,
//!   the same as in a browser;
//! * every navigation, and every new window request, to any other origin is refused;
//! * the page's CSP comes from the server (`connect-src` is that exact origin); devtools are
//!   compiled out of release builds;
//! * `aura-ai --selftest` never creates a window (see `selftest.rs`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod console;
mod selftest;
mod server;

use std::sync::Mutex;
use tauri::webview::NewWindowResponse;
use tauri::{Manager, RunEvent, Url, WebviewUrl, WebviewWindowBuilder};

/// Is `url` the exact origin the server listens on?
fn same_origin(url: &Url, port: u16) -> bool {
    url.scheme() == "http" && url.host_str() == Some("127.0.0.1") && url.port() == Some(port)
}

fn main() {
    if std::env::args().skip(1).any(|a| a == "--selftest") {
        std::process::exit(selftest::run());
    }

    let running = match server::start() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("aura-ai: {e}");
            std::process::exit(1);
        }
    };
    let port = running.addr.port();
    let url: Url = running.url().parse().expect("a loopback URL parses");
    let slot = Mutex::new(Some(running));

    let app = tauri::Builder::default()
        .setup(move |app| {
            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .title("aura-ai v1")
                .inner_size(1440.0, 900.0)
                .min_inner_size(900.0, 600.0)
                .devtools(cfg!(debug_assertions))
                .on_navigation(move |u| same_origin(u, port))
                .on_new_window(|_url, _features| NewWindowResponse::Deny)
                .build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("cannot build the aura-ai v1 shell");

    app.run(move |app, event| {
        if let RunEvent::Exit = event {
            // Stopping the server closes every live session and ends its agent process tree.
            let _ = app.webview_windows(); // (windows are already gone; keeps `Manager` used)
            if let Some(r) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                r.stop();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_loopback_origin_may_be_navigated_to() {
        let ok = |s: &str| same_origin(&s.parse().unwrap(), 4321);
        assert!(ok("http://127.0.0.1:4321/"));
        assert!(ok("http://127.0.0.1:4321/?t=abc"));
        assert!(!ok("http://127.0.0.1:4322/"));
        assert!(!ok("http://localhost:4321/"));
        assert!(!ok("https://127.0.0.1:4321/"));
        assert!(!ok("http://127.0.0.1.evil.test:4321/"));
        assert!(!ok("http://evil.test/"));
        assert!(!ok("file:///etc/passwd"));
        assert!(!ok("about:blank"));
    }
}

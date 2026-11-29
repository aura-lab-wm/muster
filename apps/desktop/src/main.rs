//! muster-app: the desktop shell. One window onto the local muster-server.
//!
//! Hardening, all of it deliberate:
//! * exactly one window, created here, loading `http://127.0.0.1:<port>/?t=<token>` (a free port,
//!   the per-launch token from the server);
//! * no Tauri commands (there is no invoke handler) and no capability file, so the page gets no IPC
//!   permission at all; the UI talks to the server over HTTP and one WebSocket, the same as in a
//!   browser. On macOS two plugins are linked, the global hotkey and the notification, and both
//!   are driven from Rust only: without a capability no page can call their commands;
//! * every navigation, and every new window request, to any other origin is refused;
//! * a second window, the per-session Context window (`context_window.rs`), opened by the shell
//!   request `/desktop/context?session=<uuid>` from the main window or the popover, with the same
//!   hardening and no IPC;
//! * the page's CSP comes from the server (`connect-src` is that exact origin); devtools are
//!   compiled out of release builds;
//! * `muster-app --selftest` never creates a window (see `selftest.rs`).
//!
//! On macOS the app also has a menu bar item with a popover (`tray.rs`, decisions in
//! `tray_logic.rs`): a second window on the same origin that reaches the shell only through
//! exact same-origin paths its `on_navigation` intercepts. Still no commands or IPC. Option+Space
//! opens the popover from any app, and a session that newly needs you raises a notification
//! (`notify.rs`) whose buttons answer through the server's own API.
//! `muster-app --selftest-tray` (macOS) creates only the status item and cycles its three states.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod console;
mod context_window;
mod loopback;
#[cfg(target_os = "macos")]
mod notify;
mod notify_logic;
mod selftest;
mod server;
#[cfg(target_os = "macos")]
mod tray;
mod tray_logic;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{Manager, RunEvent, Url, WebviewUrl, WebviewWindowBuilder};

/// The one place the app context is generated (the macro may be expanded once per binary).
fn context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

/// The product name the shell shows: its window titles, the menu bar item, notifications and
/// `--version`. tauri.conf.json keeps `productName` "Muster": the bundle's file name (`Muster.app`),
/// the installers and the release assets the updater matches are derived from it.
pub(crate) const APP_NAME: &str = "Muster";

pub(crate) fn version_banner() -> String {
    format!(
        "{APP_NAME} v{} (commit {})",
        env!("CARGO_PKG_VERSION"),
        option_env!("MUSTER_BUILD_GIT_SHA").unwrap_or("unknown")
    )
}

fn muster_log_dir() -> Option<std::path::PathBuf> {
    if let Some(p) = muster_core::env::var_os("MUSTER_HOME").filter(|v| !v.is_empty()) {
        return Some(std::path::PathBuf::from(p));
    }
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .or_else(|| {
            let mut h = std::env::var_os("HOMEDRIVE")?;
            let p = std::env::var_os("HOMEPATH")?;
            h.push(p);
            (!h.is_empty()).then_some(h)
        });
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()));
    home.map(|h| {
        let h = std::path::PathBuf::from(h);
        // The log goes into the state folder: move a folder of the earlier name first, so this
        // write does not create `.muster` and block the move.
        muster_core::paths::migrate_legacy_home(&h);
        h.join(".muster")
    })
}

pub(crate) fn log_startup(line: &str) {
    console::println(line);
    if let Some(dir) = muster_log_dir() {
        let _ = std::fs::create_dir_all(&dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        if let Ok(mut f) = opts.open(dir.join("muster-app.log")) {
            use std::io::Write;
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let _ = writeln!(f, "[{ts}] {line}");
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        console::println(&version_banner());
        std::process::exit(0);
    }
    if args.iter().any(|a| a == "--selftest") {
        std::process::exit(selftest::run());
    }
    if args.iter().any(|a| a == "--selftest-tray") {
        #[cfg(target_os = "macos")]
        std::process::exit(tray::selftest());
        #[cfg(not(target_os = "macos"))]
        {
            eprintln!("muster-app: --selftest-tray is macOS only");
            std::process::exit(2);
        }
    }

    let running = match server::start() {
        Ok(r) => r,
        Err(e) => {
            log_startup(&format!("muster-app startup error: {e}"));
            eprintln!("muster-app: {e}");
            std::process::exit(1);
        }
    };
    let port = running.addr.port();
    log_startup(&format!(
        "{} started · server listening on 127.0.0.1:{port}",
        version_banner()
    ));
    let url: Url = running.url().parse().expect("a loopback URL parses");
    #[cfg(target_os = "macos")]
    let popover_url: Url = running
        .menubar_url()
        .parse()
        .expect("a loopback URL parses");
    #[cfg(target_os = "macos")]
    let api = running.api();
    let slot = Arc::new(Mutex::new(Some(running)));
    #[cfg(target_os = "macos")]
    let poll_slot = slot.clone();
    #[cfg(target_os = "macos")]
    let notify_slot = slot.clone();

    let builder = tauri::Builder::default();
    // The plugins are driven from Rust only (see the header): `tray::register_hotkey` and `notify::start`.
    #[cfg(target_os = "macos")]
    let builder = builder
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_notification::init());
    let app = builder
        .setup(move |app| {
            let main_shown = Arc::new(AtomicBool::new(false));
            let main_shown_on_load = main_shown.clone();
            let main = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .title(APP_NAME)
                .inner_size(1440.0, 900.0)
                .min_inner_size(900.0, 600.0)
                .visible(false)
                .background_color(context_window::WINDOW_BG)
                .devtools(cfg!(debug_assertions))
                // a fixed flag + pre-paint theme bootstrap for the page (not IPC): it runs inside the desktop shell,
                // so the app binds Cmd-[ and Cmd-] (previous / next session) there; in a browser they stay Back and Forward.
                .initialization_script(context_window::INIT_SCRIPT)
                .on_page_load(move |w, payload| {
                    if matches!(payload.event(), PageLoadEvent::Finished)
                        && !main_shown_on_load.swap(true, Ordering::SeqCst)
                    {
                        let _ = w.show();
                        let _ = w.set_focus();
                    }
                })
                // the shell's own request paths (`/desktop/...`) are taken from the popover only,
                // except `/desktop/context?session=<uuid>`, which opens the Context window
                .on_navigation({
                    let handle = app.handle().clone();
                    move |u| match tray_logic::main_nav(u, port) {
                        tray_logic::Nav::Allow => true,
                        tray_logic::Nav::Refuse => false,
                        tray_logic::Nav::Act(tray_logic::Action::OpenContext(id)) => {
                            context_window::open_async(&handle, port, id);
                            false
                        }
                        tray_logic::Nav::Act(_) => false,
                    }
                })
                .on_new_window(|_url, _features| NewWindowResponse::Deny)
                .build()?;
            context_window::schedule_show_fallback(
                app.handle().clone(),
                main.label().to_string(),
                main_shown,
                context_window::SHOW_FALLBACK_DELAY,
            );
            #[cfg(target_os = "macos")]
            {
                tray::hide_on_close(&main);
                tray::install(app, port, popover_url, move || {
                    poll_slot
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .map(|r| r.counts())
                })?;
                tray::register_hotkey(app.handle());
                notify::start(app.handle(), api, move || {
                    notify_slot
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .map(|r| r.counts())
                });
            }
            Ok(())
        })
        .build(context())
        .expect("cannot build the Muster shell");

    app.run(move |app, event| match event {
        RunEvent::Exit => {
            // Stopping the server closes every live session and ends its agent process tree.
            let _ = app.webview_windows(); // (windows are already gone; keeps `Manager` used)
            #[cfg(target_os = "macos")]
            tray::unregister_hotkey(app);
            if let Some(r) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                r.stop();
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => tray::reopen(app),
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::tray_logic::main_nav_allowed;

    #[test]
    fn only_the_exact_loopback_origin_may_be_navigated_to() {
        let ok = |s: &str| main_nav_allowed(&s.parse().unwrap(), 4321);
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

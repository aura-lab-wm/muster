//! The Context window: a second window onto the same local server (`<origin>/#/context/<uuid>`),
//! one per session, labelled `context-<uuid>`. It is opened by the shell request
//! `/desktop/context?session=<uuid>` (parsed in `tray_logic.rs`, accepted from the main window and
//! the popover only). It gets the main window's hardening: the exact origin only, no shell
//! request paths, no new windows, no devtools in release builds, and no IPC (there is none).

use crate::tray_logic::{context_window, main_nav_allowed};
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder};

/// Open the Context window of `id`, or focus it when it is already open. Anything but a canonical
/// UUID does nothing.
pub fn open(app: &AppHandle, port: u16, id: &str) {
    let Some(spec) = context_window(port, id) else {
        return;
    };
    if let Some(w) = app.get_webview_window(&spec.label) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        return;
    }
    let Ok(url) = spec.url.parse::<Url>() else {
        return;
    };
    let _ = WebviewWindowBuilder::new(app, &spec.label, WebviewUrl::External(url))
        .title(spec.title.replace("aura-ai", "AURA"))
        .inner_size(spec.size.0, spec.size.1)
        .min_inner_size(spec.min_size.0, spec.min_size.1)
        .devtools(cfg!(debug_assertions))
        // the same fixed flag the main window has (not IPC)
        .initialization_script("window.__auraShell = 'desktop';")
        .on_navigation(move |u| main_nav_allowed(u, port))
        .on_new_window(|_url, _features| NewWindowResponse::Deny)
        .build();
}

/// Off the event-loop callback that asked (a window is built from another thread).
pub fn open_async(app: &AppHandle, port: u16, id: String) {
    let app = app.clone();
    std::thread::spawn(move || open(&app, port, &id));
}

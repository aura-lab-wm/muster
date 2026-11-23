//! The Context window: a second window onto the same local server (`<origin>/#/context/<uuid>`),
//! one per session, labelled `context-<uuid>`. It is opened by the shell request
//! `/desktop/context?session=<uuid>` (parsed in `tray_logic.rs`, accepted from the main window and
//! the popover only). It gets the main window's hardening: the exact origin only, no shell
//! request paths, no new windows, no devtools in release builds, and no IPC (there is none).

use crate::tray_logic::{context_window, main_nav_allowed};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::window::Color;
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder};

/// Neutral graphite canvas (`#0c0d10`) used as the native WebView backing color so windows never
/// flash bright white while loading on macOS (WKWebView), Windows (WebView2), or Linux (WebKitGTK).
pub(crate) const WINDOW_BG: Color = Color(12, 13, 16, 255);

/// Maximum time a newly created hidden window waits for `PageLoadEvent::Finished` before being
/// shown unconditionally so a WebView2 / WebKit load-event quirk can never leave the app invisible.
pub(crate) const SHOW_FALLBACK_DELAY: Duration = Duration::from_millis(2500);

/// Schedule a one-shot fallback timer that reveals `label` if `PageLoadEvent::Finished` has not
/// already triggered within `delay`.
pub(crate) fn schedule_show_fallback(
    app: AppHandle,
    label: String,
    shown: Arc<AtomicBool>,
    delay: Duration,
) {
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        if !shown.swap(true, Ordering::SeqCst) {
            if let Some(w) = app.get_webview_window(&label) {
                let _ = w.show();
                let _ = w.set_focus();
            }
        }
    });
}

/// Runs before the document's first paint (WKUserScript / WebView2 AddScriptToExecuteOnDocumentCreated):
/// marks the desktop shell and applies the saved/system theme synchronously so neither main nor
/// Context windows flash between themes.
pub(crate) const INIT_SCRIPT: &str = r#"(function(){
  window.__auraShell = 'desktop';
  try {
    var t = localStorage.getItem('aura-theme') || 'system';
    var d = t === 'dark' || (t === 'system' && window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches);
    var r = document.documentElement;
    r.setAttribute('data-theme', d ? 'dark' : 'light');
    if (d) r.classList.add('t-dark'); else r.classList.remove('t-dark');
    r.style.colorScheme = d ? 'dark' : 'light';
    r.style.backgroundColor = d ? '#0c0d10' : '#f7f8fa';
  } catch (e) {}
})();"#;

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
    let shown = Arc::new(AtomicBool::new(false));
    let shown_on_load = shown.clone();
    if WebviewWindowBuilder::new(app, &spec.label, WebviewUrl::External(url))
        .title(spec.title.replace("aura-ai", "AURA"))
        .inner_size(spec.size.0, spec.size.1)
        .min_inner_size(spec.min_size.0, spec.min_size.1)
        .visible(false)
        .background_color(WINDOW_BG)
        .devtools(cfg!(debug_assertions))
        // the same fixed flag + pre-paint theme bootstrap the main window has (not IPC)
        .initialization_script(INIT_SCRIPT)
        .on_page_load(move |w, payload| {
            if matches!(payload.event(), PageLoadEvent::Finished)
                && !shown_on_load.swap(true, Ordering::SeqCst)
            {
                let _ = w.show();
                let _ = w.set_focus();
            }
        })
        .on_navigation(move |u| main_nav_allowed(u, port))
        .on_new_window(|_url, _features| NewWindowResponse::Deny)
        .build()
        .is_ok()
    {
        schedule_show_fallback(app.clone(), spec.label, shown, SHOW_FALLBACK_DELAY);
    }
}

/// Off the event-loop callback that asked (a window is built from another thread).
pub fn open_async(app: &AppHandle, port: u16, id: String) {
    let app = app.clone();
    std::thread::spawn(move || open(&app, port, &id));
}

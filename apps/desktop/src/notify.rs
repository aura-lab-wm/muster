//! The macOS notification for a session that newly needs you. Everything here is
//! `#[cfg(target_os = "macos")]` (see `main.rs`); what to say, which buttons to offer and what a
//! press means are decided in `notify_logic.rs` and tested there.
//!
//! How it works: a thread reads the in-process counts every `POLL_MS`. While some session waits on
//! you it reads that session's open requests over loopback (`loopback.rs`, the same `/api/v1`
//! routes the popover uses) and shows one banner per request it has not shown yet: "Codex wants to
//! run npm test in ~/Projects/aura-ai", with the buttons Open, Allow once and Reject (a button only
//! when the agent offers that answer). Open, and a click on the banner, show the popover. Allow
//! and Reject answer exactly that request through the server, which refuses an answer for a
//! request that is no longer open.
//!
//! No IPC is added: the notification plugin is driven from Rust only and the app has no
//! capability file, so none of its commands is reachable from a page.

use crate::loopback::Loopback;
use crate::notify_logic::{
    banner_options, button_set, fresh, message, press, requests_of, should_fetch, waiting_sessions,
    Key, Press, Request, ALLOW, OPEN, REJECT, SET_ALLOW, SET_BOTH, SET_OPEN, SET_REJECT,
};
use crate::tray_logic::{Counts, POLL_MS};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::AppHandle;
use tauri_plugin_notification::{Action, ActionType, NotificationExt};

/// The banners still on screen that a press can refer to, by notification id.
type Shown = Arc<Mutex<HashMap<i32, Request>>>;
/// More than this many banners at once are not tracked (the oldest answers are dropped).
const MAX_SHOWN: usize = 64;

fn button(id: &str, title: &str) -> Action {
    Action::builder(id, title).build()
}

/// The four button sets. Open is first: on macOS a click on the banner's "Options" menu reports
/// the first button, and that must never be an answer.
fn register_types(app: &AppHandle) -> tauri_plugin_notification::Result<()> {
    let open = || button(OPEN, "Open");
    let allow = || button(ALLOW, "Allow once");
    let reject = || button(REJECT, "Reject");
    let set = |id: &str, actions: Vec<Action>| ActionType::builder(id).actions(actions).build();
    app.notification().register_action_types(vec![
        set(SET_BOTH, vec![open(), allow(), reject()]),
        set(SET_ALLOW, vec![open(), allow()]),
        set(SET_REJECT, vec![open(), reject()]),
        set(SET_OPEN, vec![open()]),
    ])
}

/// What a press does. Answers run off the notification thread's callback.
fn on_press(app: &AppHandle, api: &Loopback, shown: &Shown, id: i32, action: &str) {
    let Some(req) = shown
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
    else {
        return;
    };
    match press(action, &banner_options(&req)) {
        Some(Press::Open) => crate::tray::open_popover(app),
        Some(Press::Answer(option)) => {
            let (app, api) = (app.clone(), api.clone());
            std::thread::spawn(move || match api.answer(&req.session, &req.id, option) {
                Ok(()) => {}
                Err(e) => {
                    // the request may have been answered elsewhere meanwhile; either way, show it
                    eprintln!("aura-ai: could not answer from the notification: {e}");
                    crate::tray::open_popover(&app);
                }
            });
        }
        None => {}
    }
}

fn show(app: &AppHandle, shown: &Shown, next_id: &mut i32, r: &Request, home: Option<&str>) {
    let (title, body) = message(r, home);
    let title = title.replace("aura-ai", "AURA");
    *next_id = next_id.wrapping_add(1).max(1);
    let id = *next_id;
    {
        let mut map = shown.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= MAX_SHOWN {
            map.clear();
        }
        map.insert(id, r.clone());
    }
    let shown_ok = app
        .notification()
        .builder()
        .id(id)
        .title(title)
        .body(body)
        .action_type_id(button_set(&banner_options(r)))
        .show();
    if let Err(e) = shown_ok {
        eprintln!("aura-ai: could not show the notification: {e}");
        shown.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    }
}

/// The open requests of every waiting session, in the order the server lists them.
fn open_requests(api: &Loopback) -> Result<Vec<Request>, String> {
    let list = api.get_json("/api/v1/sessions")?;
    let mut out = Vec::new();
    for id in waiting_sessions(&list) {
        // a session id the server hands out is a UUID; the client refuses anything else as a path
        if let Ok(detail) = api.get_json(&format!("/api/v1/sessions/{id}")) {
            out.extend(requests_of(&detail));
        }
    }
    Ok(out)
}

/// Start the watcher. `counts` returns `None` once the server is gone, which ends the thread.
/// A failure to register the buttons is logged and the banner then has none (a click still opens
/// the popover).
pub fn start(app: &AppHandle, api: Loopback, counts: impl Fn() -> Option<Counts> + Send + 'static) {
    if let Err(e) = register_types(app) {
        eprintln!("aura-ai: could not register the notification buttons: {e}");
    }
    let shown: Shown = Arc::default();
    {
        let (handle, api, shown) = (app.clone(), api.clone(), shown.clone());
        let handled = app.notification().on_action(move |p| {
            if let Some(n) = p.notification() {
                on_press(&handle, &api, &shown, n.id(), p.action_id());
            }
        });
        if let Err(e) = handled {
            eprintln!("aura-ai: could not listen to the notification buttons: {e}");
        }
    }
    let app = app.clone();
    let home = std::env::var("HOME").ok();
    std::thread::spawn(move || {
        let mut seen: HashSet<Key> = HashSet::new();
        let mut prev_needs = 0usize;
        let mut last_fetch: Option<Instant> = None;
        let mut next_id = 0i32;
        loop {
            std::thread::sleep(Duration::from_millis(POLL_MS));
            let Some(now) = counts() else { break };
            if now.needs_you == 0 {
                if prev_needs > 0 {
                    seen.clear();
                    shown.lock().unwrap_or_else(|e| e.into_inner()).clear();
                }
                prev_needs = 0;
                last_fetch = None;
                continue;
            }
            let since = last_fetch.map(|t| t.elapsed().as_millis());
            let fetch = should_fetch(prev_needs, now, since);
            prev_needs = now.needs_you;
            if !fetch {
                continue;
            }
            last_fetch = Some(Instant::now());
            match open_requests(&api) {
                Ok(current) => {
                    for r in fresh(&mut seen, &current) {
                        show(&app, &shown, &mut next_id, &r, home.as_deref());
                    }
                }
                Err(e) => eprintln!("aura-ai: could not read the open requests: {e}"),
            }
        }
    });
}

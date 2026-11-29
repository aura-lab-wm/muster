//! The macOS menu bar item and its popover. Everything here is `#[cfg(target_os = "macos")]`
//! (see `main.rs`); the decisions it makes live in `tray_logic.rs` and are tested there.
//!
//! No IPC is added. The popover is a second ordinary webview on the same origin; it asks for
//! things by navigating to exact same-origin paths that its `on_navigation` intercepts
//! (`/desktop/open`, `/desktop/open?session=<uuid>`, `/desktop/open?view=start`,
//! `/desktop/open?view=start&cwd=<percent-encoded folder>`, `/desktop/quit`, `/desktop/context?session=<uuid>`), accepted from that window (and the main
//! window for the last one) only and only in those shapes.
//!
//! The popover also opens from the global hotkey Option+Space (`register_hotkey`) and from a
//! click on the "needs you" notification (`open_popover`, see `notify.rs`).

use crate::tray_logic::{
    blur_hides, changed_view, click_shows, hotkey_anchor, hotkey_shows, place_popover, popover_nav,
    route_script, view, Action, Counts, Glyph, MonitorGeom, Nav, Rect, TrayView, HOTKEY_LABEL,
    POLL_MS,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// When the shell last showed the popover: a blur within `SHOW_GRACE_MS` of it is the focus settling.
static LAST_SHOW: Mutex<Option<Instant>> = Mutex::new(None);

/// Record that the popover is being shown now.
pub(crate) fn mark_shown() {
    if let Ok(mut t) = LAST_SHOW.lock() {
        *t = Some(Instant::now());
    }
}

fn ms_since_show() -> Option<u128> {
    LAST_SHOW
        .lock()
        .ok()
        .and_then(|t| t.map(|i| i.elapsed().as_millis()))
}
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::webview::NewWindowResponse;
use tauri::{
    ActivationPolicy, AppHandle, LogicalPosition, Manager, PhysicalPosition, Url, WebviewUrl,
    WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

const IDLE: &[u8] = include_bytes!("../icons/tray/idle-template.png");
const LIVE: &[u8] = include_bytes!("../icons/tray/live.png");
const NEEDS: &[u8] = include_bytes!("../icons/tray/needs.png");

/// The popover's size, in logical pixels.
const POPOVER: (f64, f64) = (380.0, 520.0);

type Blur = Arc<Mutex<Option<Instant>>>;

/// Option+Space, from any app.
fn hotkey_shortcut() -> Shortcut {
    Shortcut::new(Some(Modifiers::ALT), Code::Space)
}

fn image(g: Glyph) -> tauri::Result<Image<'static>> {
    Image::from_bytes(match g {
        Glyph::Idle => IDLE,
        Glyph::Live => LIVE,
        Glyph::Needs => NEEDS,
    })
}

/// Show one state: the image (a template for idle and live, which the menu bar tints; pre-coloured
/// for needs, whose orange badge a template would flatten), the title and the tooltip.
fn apply(tray: &TrayIcon, v: &TrayView) -> tauri::Result<()> {
    tray.set_icon(Some(image(v.glyph)?))?;
    tray.set_icon_as_template(v.glyph != Glyph::Needs)?;
    tray.set_title(v.title.as_deref())?;
    tray.set_tooltip(Some(&v.tooltip))
}

/// Show, unminimise and focus the main window.
fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn hide_popover(app: &AppHandle) {
    if let Some(p) = app.get_webview_window("menubar") {
        let _ = p.hide();
    }
}

/// Do what the menu or the popover asked for. Runs off the event-loop callback that asked.
pub fn perform(app: &AppHandle, action: Action) {
    if action == Action::Quit {
        // `RunEvent::Exit` (main.rs) stops the server and every live session
        app.exit(0);
        return;
    }
    hide_popover(app);
    show_main(app);
    if let (Some(js), Some(main)) = (route_script(&action), app.get_webview_window("main")) {
        let _ = main.eval(js);
    }
}

fn perform_async(app: &AppHandle, action: Action) {
    let app = app.clone();
    std::thread::spawn(move || perform(&app, action));
}

/// The status item with its right-click menu. `blur` is `None` in the windowless selftest.
fn build_tray(app: &AppHandle, blur: Option<Blur>) -> tauri::Result<TrayIcon> {
    let open_label = format!("Open {}", crate::APP_NAME);
    let open = MenuItem::with_id(app, "open", open_label, true, None::<&str>)?;
    let new = MenuItem::with_id(app, "new", "New session", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit_label = format!("Quit {}", crate::APP_NAME);
    let quit = MenuItem::with_id(app, "quit", quit_label, true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &new, &sep, &quit])?;
    let idle = view(Counts::default());
    TrayIconBuilder::with_id("main")
        .icon(image(idle.glyph)?)
        .icon_as_template(true)
        .tooltip(&idle.tooltip)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "open" => perform_async(app, Action::Open),
            "new" => perform_async(app, Action::OpenStart),
            "quit" => perform_async(app, Action::Quit),
            _ => {}
        })
        .on_tray_icon_event(move |tray, ev| {
            if let (
                Some(blur),
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    rect,
                    position,
                    ..
                },
            ) = (&blur, ev)
            {
                toggle_popover(tray.app_handle(), blur, rect, position);
            }
        })
        .build(app)
}

/// Left click: show the popover under the status item, or close it.
fn toggle_popover(app: &AppHandle, blur: &Blur, rect: tauri::Rect, click: PhysicalPosition<f64>) {
    let Some(pop) = app.get_webview_window("menubar") else {
        return;
    };
    let visible = pop.is_visible().unwrap_or(false);
    if visible {
        let _ = pop.hide();
        return;
    }
    let since = blur
        .lock()
        .ok()
        .and_then(|b| b.map(|t| t.elapsed().as_millis()));
    if !click_shows(visible, since) {
        return;
    }
    // tray-icon reports the icon rect and the click as logical points x the icon screen's
    // scale; the screen is not in the event, so `place_popover` resolves it per monitor.
    let pos = rect.position.to_physical::<f64>(1.0);
    let size = rect.size.to_physical::<f64>(1.0);
    place_and_show(
        app,
        &pop,
        Rect {
            x: pos.x,
            y: pos.y,
            w: size.width,
            h: size.height,
        },
        (click.x, click.y),
    );
}

/// Put the popover under the status item (`icon`, as tray-icon reports it, `click` in the same
/// unit) and give it focus. False when no monitor can hold it.
fn place_and_show(
    app: &AppHandle,
    pop: &tauri::WebviewWindow,
    icon: Rect,
    click: (f64, f64),
) -> bool {
    let monitors = monitor_geoms(app);
    let Some((x, y)) = place_popover(click, icon, POPOVER, &monitors) else {
        return false;
    };
    // logical: the window's own current screen scale must not reinterpret the number
    let _ = pop.set_position(LogicalPosition::new(x.round(), y.round()));
    mark_shown();
    let _ = pop.show();
    let _ = pop.set_focus();
    true
}

/// The status item's rect now, as `toggle_popover` gets it from a click event.
fn status_item_rect(app: &AppHandle) -> Option<Rect> {
    let r = app.tray_by_id("main")?.rect().ok()??;
    let pos = r.position.to_physical::<f64>(1.0);
    let size = r.size.to_physical::<f64>(1.0);
    Some(Rect {
        x: pos.x,
        y: pos.y,
        w: size.width,
        h: size.height,
    })
}

/// Show the popover under the status item without a click on it (the hotkey, a notification).
/// With no rect to place it from (the item is not on screen yet) the main window opens instead,
/// so the request is never left without a place to answer it.
pub fn open_popover(app: &AppHandle) {
    let Some(pop) = app.get_webview_window("menubar") else {
        return;
    };
    let placed = status_item_rect(app)
        .is_some_and(|icon| place_and_show(app, &pop, icon, hotkey_anchor(icon)));
    if !placed {
        eprintln!("muster-app: the status item has no position yet; opening the main window instead");
        perform_async(app, Action::Open);
    }
}

/// The global hotkey: open the popover, or close it when it is open.
fn on_hotkey(app: &AppHandle) {
    let visible = app
        .get_webview_window("menubar")
        .and_then(|p| p.is_visible().ok())
        .unwrap_or(false);
    if hotkey_shows(visible) {
        open_popover(app);
    } else {
        hide_popover(app);
    }
}

/// Register the global hotkey. It can fail (another app holds Option+Space, or the system refuses
/// the key): that is logged and the app goes on without it; the menu bar item still works.
pub fn register_hotkey(app: &AppHandle) {
    let result = app
        .global_shortcut()
        .on_shortcut(hotkey_shortcut(), |app, _, ev| {
            if ev.state() == ShortcutState::Pressed {
                on_hotkey(app);
            }
        });
    match result {
        Ok(()) => eprintln!("muster-app: {HOTKEY_LABEL} opens the popover from any app"),
        Err(e) => eprintln!("muster-app: could not register {HOTKEY_LABEL}: {e}"),
    }
}

/// Give the hotkey back on exit. A failure is only logged.
pub fn unregister_hotkey(app: &AppHandle) {
    if let Err(e) = app.global_shortcut().unregister(hotkey_shortcut()) {
        eprintln!("muster-app: could not unregister {HOTKEY_LABEL}: {e}");
    }
}

/// Every monitor as tao reports it (see `MonitorGeom`).
fn monitor_geoms(app: &AppHandle) -> Vec<MonitorGeom> {
    app.available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|m| {
            let rect = |p: PhysicalPosition<i32>, s: tauri::PhysicalSize<u32>| Rect {
                x: f64::from(p.x),
                y: f64::from(p.y),
                w: f64::from(s.width),
                h: f64::from(s.height),
            };
            let work = m.work_area();
            MonitorGeom {
                scale: m.scale_factor(),
                bounds: rect(*m.position(), *m.size()),
                work: rect(work.position, work.size),
            }
        })
        .collect()
}

/// Thaw's in-place request: open the popover below a rectangle Thaw names, so a click on this
/// app's item in Thaw's bar opens the popover there instead of Thaw first moving the real status
/// item into the menu bar. Opted in by `ThawInPlacePanel` in Info.plist; format and checks in
/// `tray_logic::thaw_anchor`.
mod thaw {
    use super::{monitor_geoms, POPOVER};
    use crate::tray_logic::{place_popover_at_anchor, thaw_anchor, THAW_ACK, THAW_REQUEST};
    use block2::RcBlock;
    use objc2_foundation::{
        NSDistributedNotificationCenter, NSNotification, NSOperationQueue, NSString,
    };
    use std::ptr::NonNull;
    use tauri::{AppHandle, LogicalPosition, Manager};

    pub fn listen(app: &AppHandle) {
        let handle = app.clone();
        let block = RcBlock::new(move |note: NonNull<NSNotification>| {
            // SAFETY: the notification centre passes a live notification for the block's duration.
            let object = unsafe { note.as_ref() }.object();
            if let Some(text) = object.as_deref().and_then(|o| o.downcast_ref::<NSString>()) {
                open(&handle, &text.to_string());
            }
        });
        let center = NSDistributedNotificationCenter::defaultCenter();
        // SAFETY: the main queue runs the block on the main thread, where Tauri windows are moved.
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(&NSString::from_str(THAW_REQUEST)),
                None,
                Some(&NSOperationQueue::mainQueue()),
                &block,
            )
        };
        // Observes for the life of the app.
        std::mem::forget(observer);
    }

    fn open(app: &AppHandle, object: &str) {
        let id = app.config().identifier.clone();
        let Some(anchor) = thaw_anchor(object, &id) else {
            return;
        };
        let Some(pop) = app.get_webview_window("menubar") else {
            return;
        };
        let Some((x, y)) = place_popover_at_anchor(anchor, POPOVER, &monitor_geoms(app)) else {
            return;
        };
        let _ = pop.set_position(LogicalPosition::new(x.round(), y.round()));
        super::mark_shown();
        let _ = pop.show();
        let _ = pop.set_focus();
        // SAFETY: plain string name and object, no userInfo.
        unsafe {
            NSDistributedNotificationCenter::defaultCenter()
                .postNotificationName_object_userInfo_deliverImmediately(
                    &NSString::from_str(THAW_ACK),
                    Some(&NSString::from_str(&id)),
                    None,
                    true,
                );
        }
    }
}

/// The popover: a hidden 380x520 undecorated webview on the server's origin.
fn build_popover(app: &tauri::App, port: u16, url: Url, blur: Blur) -> tauri::Result<()> {
    let handle = app.handle().clone();
    let pop = WebviewWindowBuilder::new(app, "menubar", WebviewUrl::External(url))
        .title(crate::APP_NAME)
        .inner_size(POPOVER.0, POPOVER.1)
        .resizable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .focused(false)
        .devtools(cfg!(debug_assertions))
        // a fixed flag for the page: it is inside the desktop shell, so its actions are the
        // shell paths. Not an IPC channel; there is none.
        .initialization_script("window.__musterShell = 'desktop';")
        .on_navigation(move |u| match popover_nav(u, port) {
            Nav::Allow => true,
            Nav::Refuse => false,
            Nav::Act(Action::OpenContext(id)) => {
                hide_popover(&handle);
                crate::context_window::open_async(&handle, port, id);
                false
            }
            Nav::Act(a) => {
                perform_async(&handle, a);
                false
            }
        })
        .on_new_window(|_url, _features| NewWindowResponse::Deny)
        .build()?;
    let me = pop.clone();
    pop.on_window_event(move |ev| {
        if let WindowEvent::Focused(false) = ev {
            if me.is_visible().unwrap_or(false) {
                if !blur_hides(ms_since_show()) {
                    // the focus settling right after the shell showed it: take the focus back
                    let _ = me.set_focus();
                    return;
                }
                let _ = me.hide();
                if let Ok(mut b) = blur.lock() {
                    *b = Some(Instant::now());
                }
            }
        }
    });
    Ok(())
}

/// Install the menu bar item and the popover, and poll `counts` every `POLL_MS` (a quarter of a
/// second, so a new permission request turns the icon orange within about half a second); the tray
/// changes only when the counts do (`changed_view`). `counts` returns `None` once the server is gone, which ends the poll.
pub fn install(
    app: &mut tauri::App,
    port: u16,
    popover_url: Url,
    counts: impl Fn() -> Option<Counts> + Send + 'static,
) -> tauri::Result<()> {
    let blur: Blur = Arc::new(Mutex::new(None));
    build_popover(app, port, popover_url, blur.clone())?;
    let tray = build_tray(app.handle(), Some(blur))?;
    thaw::listen(app.handle());
    std::thread::spawn(move || {
        let mut shown = Counts::default();
        loop {
            std::thread::sleep(Duration::from_millis(POLL_MS));
            let Some(now) = counts() else { break };
            if let Some(v) = changed_view(shown, now) {
                if apply(&tray, &v).is_ok() {
                    shown = now;
                }
            }
        }
    });
    Ok(())
}

/// Closing the main window hides it, so live sessions keep running; the Dock icon, "Open
/// Muster" and the popover bring it back, and Quit really quits.
pub fn hide_on_close(main: &tauri::WebviewWindow) {
    let w = main.clone();
    main.on_window_event(move |ev| {
        if let WindowEvent::CloseRequested { api, .. } = ev {
            api.prevent_close();
            let _ = w.hide();
        }
    });
}

pub fn reopen(app: &AppHandle) {
    show_main(app);
}

/// `muster-app --selftest-tray`: no window at all; create the status item and cycle its three
/// states. Prints `tray ok: idle live needs` and exits 0 (1 on any error or after 30 s).
pub fn selftest() -> i32 {
    let built = tauri::Builder::default()
        .setup(|app| {
            // no Dock icon, no window: only the status item
            app.set_activation_policy(ActivationPolicy::Accessory);
            let tray = build_tray(app.handle(), None)?;
            std::thread::spawn(move || {
                let cycle = || -> Result<(), String> {
                    for (name, c) in [
                        (
                            "idle",
                            Counts {
                                live: 0,
                                needs_you: 0,
                            },
                        ),
                        (
                            "live",
                            Counts {
                                live: 2,
                                needs_you: 0,
                            },
                        ),
                        (
                            "needs",
                            Counts {
                                live: 2,
                                needs_you: 1,
                            },
                        ),
                    ] {
                        apply(&tray, &view(c)).map_err(|e| format!("{name}: {e}"))?;
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    Ok(())
                };
                match cycle() {
                    Ok(()) => {
                        crate::console::println("tray ok: idle live needs");
                        std::process::exit(0);
                    }
                    Err(e) => {
                        crate::console::println(&format!("tray selftest: FAILED: {e}"));
                        std::process::exit(1);
                    }
                }
            });
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_secs(30));
                crate::console::println("tray selftest: FAILED: timed out");
                std::process::exit(1);
            });
            Ok(())
        })
        .build(crate::context());
    match built {
        Ok(app) => {
            app.run(|_, _| {});
            0
        }
        Err(e) => {
            crate::console::println(&format!("tray selftest: FAILED: {e}"));
            1
        }
    }
}

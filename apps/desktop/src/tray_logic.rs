//! The menu bar item's decisions, as pure functions (no Tauri, no window): what the status item
//! shows for a pair of counts, where the popover goes, whether a click opens or closes it, and
//! which navigations the popover may ask the shell for. They compile and are tested on every
//! OS; only the macOS shell (`tray.rs`) calls them.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use tauri::Url;

/// Live sessions and how many of them wait on the operator (an open permission request).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    pub live: usize,
    pub needs_you: usize,
}

/// Which of the three status item images to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    /// No live session: the template image (the menu bar tints it).
    Idle,
    /// At least one live session, none waiting on you: the glyph plus a dot, still a template.
    Live,
    /// At least one session waits on you: the glyph plus an orange badge, a pre-coloured image.
    Needs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayView {
    pub glyph: Glyph,
    /// The text next to the icon: the needs-you count, else the live count, else none.
    pub title: Option<String>,
    pub tooltip: String,
}

pub fn view(c: Counts) -> TrayView {
    let glyph = if c.needs_you > 0 {
        Glyph::Needs
    } else if c.live > 0 {
        Glyph::Live
    } else {
        Glyph::Idle
    };
    let title = match glyph {
        Glyph::Needs => Some(c.needs_you.to_string()),
        Glyph::Live => Some(c.live.to_string()),
        Glyph::Idle => None,
    };
    let mut parts = vec![crate::APP_NAME.to_string()];
    if c.live > 0 {
        parts.push(format!("{} live", c.live));
    }
    if c.needs_you > 0 {
        parts.push(format!("{} needs you", c.needs_you));
    }
    if parts.len() == 1 {
        parts.push("nothing running".into());
    }
    TrayView {
        glyph,
        title,
        tooltip: parts.join(" \u{b7} "),
    }
}

/// How often the menu bar item re-reads the in-process counts. The read takes the session
/// registry's locks for a few microseconds and touches no socket, so a short period is cheap; it
/// keeps a new permission request from waiting more than about a quarter of a second before the
/// icon turns orange.
pub const POLL_MS: u64 = 250;

/// What to draw for a fresh reading: `Some` only when the counts differ from the ones on show, so
/// an unchanged reading never touches the status item (no redraw, no flicker).
pub fn changed_view(shown: Counts, now: Counts) -> Option<TrayView> {
    (now != shown).then(|| view(now))
}

/// A rectangle; the unit is stated by whoever holds it (physical pixels of one monitor, or
/// logical points).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// The popover's top-left (in whatever one unit all three rects share): centred horizontally on the status item, its top edge at the icon's
/// bottom, then moved to lie inside the monitor (the left/top edge wins when it cannot fit).
pub fn popover_position(icon: Rect, size: (f64, f64), monitor: Rect) -> (f64, f64) {
    let clamp = |v: f64, lo: f64, hi: f64| v.min(hi).max(lo);
    let x = icon.x + icon.w / 2.0 - size.0 / 2.0;
    let y = icon.y + icon.h;
    (
        clamp(x, monitor.x, monitor.x + monitor.w - size.0),
        clamp(y, monitor.y, monitor.y + monitor.h - size.1),
    )
}

/// One monitor as tao reports it on macOS (tao 0.37.2, `platform_impl/macos/monitor.rs`):
/// `bounds` is `CGDisplayBounds` (logical points, global, top-left origin) multiplied by THIS
/// monitor's own `scale`; `work` is its `visibleFrame` in the same unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorGeom {
    pub scale: f64,
    pub bounds: Rect,
    pub work: Rect,
}

impl MonitorGeom {
    fn logical(&self, r: Rect) -> Rect {
        Rect {
            x: r.x / self.scale,
            y: r.y / self.scale,
            w: r.w / self.scale,
            h: r.h / self.scale,
        }
    }
}

/// Where the popover goes, in LOGICAL points (global, top-left origin), given what the tray
/// event holds. tray-icon 0.25.1 (`macos/mod.rs`, `get_tray_rect`) reports the icon rect and
/// the click as logical points times the scale of the screen the icon lives on, and tao's
/// `monitor_from_point` compares its argument to logical `CGDisplayBounds`, so feeding it the
/// event's physical click is wrong on any scaled screen. The screen is not in the event, so each
/// monitor is tried: the click divided by that monitor's scale must fall inside that monitor's
/// logical bounds. Where two monitors both accept it (a 2.0 screen beside a 1.0 one), the
/// icon's logical height must match the menu bar's thickness there (`work.y - bounds.y`); the
/// closer match wins, and a tie keeps the earlier monitor. With no accepting monitor the one at
/// the origin (the main display) is used. Everything after that, the clamp included, happens
/// in that monitor's logical space, and the caller positions with `LogicalPosition`, so the
/// window's current screen scale never enters.
pub fn place_popover(
    click: (f64, f64),
    icon: Rect,
    size: (f64, f64),
    monitors: &[MonitorGeom],
) -> Option<(f64, f64)> {
    let mut best: Option<(&MonitorGeom, f64)> = None;
    for m in monitors {
        let b = m.logical(m.bounds);
        let (cx, cy) = (click.0 / m.scale, click.1 / m.scale);
        if cx < b.x || cx >= b.x + b.w || cy < b.y || cy >= b.y + b.h {
            continue;
        }
        let bar = m.logical(m.work).y - b.y;
        let score = (icon.h / m.scale - bar).abs();
        if best.is_none_or(|(_, s)| score < s) {
            best = Some((m, score));
        }
    }
    let m = match best {
        Some((m, _)) => m,
        None => {
            let main = monitors
                .iter()
                .find(|m| m.bounds.x == 0.0 && m.bounds.y == 0.0)
                .or(monitors.first())?;
            // A status item kept off every screen (a menu bar manager such as Thaw parks hidden items at
            // x = -4000 or so) has no place to hang the popover from: put it where status items live, at
            // the top right of the main display's work area, instead of clamped to its left edge.
            let icon_l = main.logical(icon);
            let b = main.logical(main.bounds);
            if icon_l.x + icon_l.w <= b.x || icon_l.x >= b.x + b.w {
                let w = main.logical(main.work);
                return Some(((w.x + w.w - size.0 - EDGE_GAP).max(w.x), w.y));
            }
            main
        }
    };
    Some(popover_position(m.logical(icon), size, m.logical(m.work)))
}

// ---- Thaw's in-place request ------------------------------------------------------------------

/// Thaw (the menu bar manager) can ask an app that opted in (Info.plist `ThawInPlacePanel` = YES)
/// to open its panel below a rectangle, instead of moving the app's real status item into the menu
/// bar first. The distributed notification's object is `"<bundle id>|x|y|width|height"` in screen
/// points with a BOTTOM-left origin (AppKit); the answer is `THAW_ACK` with the bundle id as its
/// object. Same format and limits as Thaw's `InPlacePanelProtocol`
/// (thaw-topbar docs/topbar/in-place).
pub const THAW_REQUEST: &str = "com.stonerl.Thaw.openPanelInPlace";
pub const THAW_ACK: &str = "com.stonerl.Thaw.openPanelInPlace.ack";
/// Larger anchors are not a menu bar item.
const THAW_MAX_ANCHOR: (f64, f64) = (400.0, 200.0);

/// The anchor a Thaw request carries for `bundle_id` (AppKit points, bottom-left origin), or `None`
/// when the request is for another app or malformed.
pub fn thaw_anchor(object: &str, bundle_id: &str) -> Option<Rect> {
    let parts: Vec<&str> = object.split('|').collect();
    if parts.len() != 5 || parts[0] != bundle_id {
        return None;
    }
    let n: Vec<f64> = parts[1..]
        .iter()
        .filter_map(|p| p.parse::<f64>().ok())
        .collect();
    let ok = n.len() == 4
        && n.iter().all(|v| v.is_finite())
        && n[2] > 0.0
        && n[3] > 0.0
        && n[2] <= THAW_MAX_ANCHOR.0
        && n[3] <= THAW_MAX_ANCHOR.1;
    ok.then(|| Rect {
        x: n[0],
        y: n[1],
        w: n[2],
        h: n[3],
    })
}

/// Where the popover goes for a Thaw anchor, in LOGICAL points (global, top-left origin): the
/// anchor is flipped from AppKit's bottom-left origin using the main display (the monitor at the
/// origin), placed like a status item on the monitor that holds the anchor's centre, and kept
/// inside that monitor's work area. `None` when no monitor holds the anchor.
pub fn place_popover_at_anchor(
    anchor: Rect,
    size: (f64, f64),
    monitors: &[MonitorGeom],
) -> Option<(f64, f64)> {
    let main = monitors
        .iter()
        .find(|m| m.bounds.x == 0.0 && m.bounds.y == 0.0)?;
    let icon = Rect {
        x: anchor.x,
        y: main.bounds.h / main.scale - anchor.y - anchor.h,
        w: anchor.w,
        h: anchor.h,
    };
    let (cx, cy) = (icon.x + icon.w / 2.0, icon.y + icon.h / 2.0);
    let m = monitors.iter().find(|m| {
        let b = m.logical(m.bounds);
        cx >= b.x && cx < b.x + b.w && cy >= b.y && cy < b.y + b.h
    })?;
    Some(popover_position(icon, size, m.logical(m.work)))
}

/// A click on the status item while the popover is shown must close it, but that click first
/// takes focus away (the popover hides itself on blur), so by the time the click arrives the
/// popover is already hidden. A click within this long after a blur-hide is that second click.
pub const BLUR_GRACE_MS: u128 = 300;

/// Should this click show the popover (true) or leave it closed (false)?
pub fn click_shows(visible: bool, ms_since_blur_hide: Option<u128>) -> bool {
    !visible && !matches!(ms_since_blur_hide, Some(ms) if ms < BLUR_GRACE_MS)
}

/// How long after the shell shows the popover a lost focus is taken as part of showing it. Bringing an
/// accessory app forward can make its main window key for a moment, so the popover reports a blur right
/// after it appears; hiding on that blur flashed the popover for about 50 ms (seen on a real Mac with ⌥Space).
pub const SHOW_GRACE_MS: u128 = 400;

/// The gap between the popover and the right edge of the work area when it has no status item to hang from.
pub const EDGE_GAP: f64 = 8.0;

/// Does this lost focus close the popover (true), or is it the focus settling right after a show (false,
/// and the popover takes the focus back)?
pub fn blur_hides(ms_since_show: Option<u128>) -> bool {
    !matches!(ms_since_show, Some(ms) if ms < SHOW_GRACE_MS)
}

// ---- the global hotkey -----------------------------------------------------------------------------

/// The hotkey that opens the popover from any app, as the popover's footer writes it.
pub const HOTKEY_LABEL: &str = "\u{2325}Space";

/// What the hotkey does: a visible popover (it hides itself when it loses focus, so a visible one
/// has focus) is closed, a hidden one is opened. There is no second click to guard against, so
/// the blur grace of a click on the status item does not apply.
pub fn hotkey_shows(visible: bool) -> bool {
    !visible
}

/// The point the hotkey places the popover from: the middle of the status item's rect, which
/// stands in for the click a left click on it would report (same unit as the rect).
pub fn hotkey_anchor(icon: Rect) -> (f64, f64) {
    (icon.x + icon.w / 2.0, icon.y + icon.h / 2.0)
}

// ---- what the popover may ask the shell for ------------------------------------------------

/// The things the shell can be asked for, each by navigating to an exact same-origin path. The
/// popover may ask for all of them; the main window only for `OpenContext`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `/desktop/open`: show, unminimise and focus the main window.
    Open,
    /// `/desktop/open?session=<uuid>`: the same, then that session.
    OpenSession(String),
    /// `/desktop/open?view=start`: the same, then the Start screen.
    OpenStart,
    /// `/desktop/open?view=start&cwd=<percent-encoded absolute path>`: the same, with that folder
    /// already in the Start screen ("start from a recent folder").
    OpenStartIn(String),
    /// `/desktop/quit`: quit the app.
    Quit,
    /// `/desktop/context?session=<uuid>`: open (or focus) that session's Context window.
    OpenContext(String),
}

/// A canonical lowercase UUID: 8-4-4-4-12 hex digits, lowercase only.
pub fn is_canonical_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

fn is_origin(url: &Url, port: u16) -> bool {
    url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port() == Some(port)
        && url.username().is_empty()
        && url.password().is_none()
}

/// The path prefix every shell request lives under. Anything under it that is not exactly one of
/// the exact shapes is refused, never loaded as a page.
fn is_desktop_path(url: &Url) -> bool {
    let p = url.path();
    p == "/desktop" || p.starts_with("/desktop/")
}

/// The longest folder a request may carry (the Start screen's own limit).
const MAX_CWD: usize = 1000;

/// A folder the Start screen may be asked to show: an absolute path, one line, no `..` step.
pub fn is_start_folder(p: &str) -> bool {
    p.starts_with('/')
        && p.len() <= MAX_CWD
        && !p.chars().any(|c| c.is_control() || c == '\u{fffd}')
        && !p.split('/').any(|seg| seg == "..")
}

/// The `cwd` of `view=start&cwd=<value>`: exactly these two parameters in this order, the raw value
/// made only of unreserved characters and `%XX` escapes (so no `+`, no `&`, no `#`), and the decoded
/// value a valid start folder.
fn start_in(url: &Url) -> Option<String> {
    let raw = url.query()?.strip_prefix("view=start&cwd=")?;
    if raw.is_empty()
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~%".contains(&b))
    {
        return None;
    }
    let pairs: Vec<_> = url.query_pairs().collect();
    match pairs.as_slice() {
        [(k1, v1), (k2, v2)] if k1 == "view" && v1 == "start" && k2 == "cwd" => {
            is_start_folder(v2).then(|| v2.to_string())
        }
        _ => None,
    }
}

/// `value` as a URL component that holds nothing but `A-Za-z0-9-_.~/` and `%XX`: safe inside a
/// single-quoted JavaScript string and a URL hash alike.
pub fn hash_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The exact shapes, on the exact origin, with no fragment and no extra parameter.
pub fn parse_action(url: &Url, port: u16) -> Option<Action> {
    if !is_origin(url, port) || url.fragment().is_some() {
        return None;
    }
    match (url.path(), url.query()) {
        ("/desktop/quit", None) => Some(Action::Quit),
        ("/desktop/open", None) => Some(Action::Open),
        ("/desktop/open", Some("view=start")) => Some(Action::OpenStart),
        ("/desktop/open", Some(q)) if q.starts_with("view=start&") => {
            start_in(url).map(Action::OpenStartIn)
        }
        ("/desktop/open", Some(q)) => {
            let id = q.strip_prefix("session=")?;
            is_canonical_uuid(id).then(|| Action::OpenSession(id.to_string()))
        }
        ("/desktop/context", Some(q)) => {
            let id = q.strip_prefix("session=")?;
            is_canonical_uuid(id).then(|| Action::OpenContext(id.to_string()))
        }
        _ => None,
    }
}

/// What the popover's `on_navigation` does with a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Nav {
    /// The popover's own page: let it load.
    Allow,
    /// Anything else: no navigation, no action.
    Refuse,
    /// A valid shell request: perform it, and do not navigate.
    Act(Action),
}

pub fn popover_nav(url: &Url, port: u16) -> Nav {
    if is_origin(url, port) && is_desktop_path(url) {
        return parse_action(url, port).map_or(Nav::Refuse, Nav::Act);
    }
    if is_origin(url, port) && url.path() == "/menubar" {
        Nav::Allow
    } else {
        Nav::Refuse
    }
}

/// The main window may go anywhere on the exact origin except the shell request paths: those
/// are accepted from the popover only (and `/desktop/context?session=<uuid>`, see `main_nav`).
/// The Context window uses this same rule: it takes no shell request at all.
pub fn main_nav_allowed(url: &Url, port: u16) -> bool {
    is_origin(url, port) && !is_desktop_path(url)
}

/// What the main window's `on_navigation` does with a URL: the rest of the app loads, a valid
/// `/desktop/context?session=<uuid>` opens the Context window without navigating, and every other
/// shell request (`open`, `quit`, a malformed one) is refused.
pub fn main_nav(url: &Url, port: u16) -> Nav {
    if is_origin(url, port) && is_desktop_path(url) {
        return match parse_action(url, port) {
            Some(a @ Action::OpenContext(_)) => Nav::Act(a),
            _ => Nav::Refuse,
        };
    }
    if main_nav_allowed(url, port) {
        Nav::Allow
    } else {
        Nav::Refuse
    }
}

/// The Context window of one session: its label, the page it loads and its geometry. The id is
/// validated here, so the label and the URL are built only from a canonical UUID and a port.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextWindow {
    pub label: String,
    pub url: String,
    pub title: &'static str,
    pub size: (f64, f64),
    pub min_size: (f64, f64),
}

pub fn context_window(port: u16, id: &str) -> Option<ContextWindow> {
    is_canonical_uuid(id).then(|| ContextWindow {
        label: format!("context-{id}"),
        url: format!("http://127.0.0.1:{port}/#/context/{id}"),
        title: "Context \u{b7} Partita",
        size: (1280.0, 860.0),
        min_size: (980.0, 640.0),
    })
}

/// The fixed script that moves the main window's router; `session` is a validated UUID.
pub fn route_script(action: &Action) -> Option<String> {
    match action {
        Action::OpenSession(id) if is_canonical_uuid(id) => {
            Some(format!("window.location.hash = '#/sessions/{id}';"))
        }
        Action::OpenStart => Some("window.location.hash = '#/start';".into()),
        Action::OpenStartIn(cwd) if is_start_folder(cwd) => Some(format!(
            "window.location.hash = '#/start?cwd={}';",
            hash_component(cwd)
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_is_fast_enough_for_a_half_second_budget() {
        // worst case: one full period plus the draw; a busy loop is also wrong
        let worst_ms = std::hint::black_box(POLL_MS) * 2;
        assert!(
            worst_ms <= 500,
            "a request shows within about half a second"
        );
        assert!(std::hint::black_box(POLL_MS) >= 100, "not a busy loop");
    }

    #[test]
    fn changed_view_is_none_for_an_unchanged_reading() {
        let c = Counts {
            live: 2,
            needs_you: 0,
        };
        assert_eq!(changed_view(c, c), None);
        assert_eq!(changed_view(Counts::default(), Counts::default()), None);
    }

    #[test]
    fn changed_view_turns_orange_when_a_request_arrives() {
        let before = Counts {
            live: 2,
            needs_you: 0,
        };
        let after = Counts {
            live: 2,
            needs_you: 1,
        };
        let v = changed_view(before, after).expect("a change draws");
        assert_eq!(v.glyph, Glyph::Needs);
        assert_eq!(v, view(after));
        // and back to green once it is answered
        assert_eq!(
            changed_view(after, before).map(|v| v.glyph),
            Some(Glyph::Live)
        );
    }

    const PORT: u16 = 4321;
    const ID: &str = "0b7d6c1e-8a3f-4c52-9d10-1f2e3a4b5c6d";

    fn url(s: &str) -> Url {
        s.parse().unwrap()
    }
    fn act(s: &str) -> Option<Action> {
        parse_action(&url(s), PORT)
    }

    #[test]
    fn idle_shows_the_template_glyph_and_no_title() {
        let v = view(Counts::default());
        assert_eq!(v.glyph, Glyph::Idle);
        assert_eq!(v.title, None);
        assert_eq!(v.tooltip, "Partita \u{b7} nothing running");
    }

    #[test]
    fn live_sessions_show_green_and_their_count() {
        let v = view(Counts {
            live: 3,
            needs_you: 0,
        });
        assert_eq!(v.glyph, Glyph::Live);
        assert_eq!(v.title.as_deref(), Some("3"));
        assert_eq!(v.tooltip, "Partita \u{b7} 3 live");
    }

    #[test]
    fn a_waiting_session_wins_the_glyph_and_the_title() {
        let v = view(Counts {
            live: 2,
            needs_you: 1,
        });
        assert_eq!(v.glyph, Glyph::Needs);
        assert_eq!(v.title.as_deref(), Some("1"));
        assert_eq!(v.tooltip, "Partita \u{b7} 2 live \u{b7} 1 needs you");
        // every live session waiting: the zero part is still omitted, the other is not
        let v = view(Counts {
            live: 1,
            needs_you: 1,
        });
        assert_eq!(v.tooltip, "Partita \u{b7} 1 live \u{b7} 1 needs you");
    }

    /// The MacBook as tao reports it: 1512x982 points at scale 2, a 33-point menu bar.
    fn macbook() -> MonitorGeom {
        MonitorGeom {
            scale: 2.0,
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                w: 3024.0,
                h: 1964.0,
            },
            work: Rect {
                x: 0.0,
                y: 66.0,
                w: 3024.0,
                h: 1898.0,
            },
        }
    }

    #[test]
    fn a_thaw_request_for_this_app_carries_its_anchor() {
        let id = "edu.wm.auralab.aura-ai";
        assert_eq!(
            thaw_anchor(&format!("{id}|1000.0|909.0|89.0|33.0"), id),
            Some(Rect {
                x: 1000.0,
                y: 909.0,
                w: 89.0,
                h: 33.0
            })
        );
        assert_eq!(
            thaw_anchor(&format!("{id}|1000.0|909.0|89.0|33.0"), "com.other"),
            None
        );
    }

    #[test]
    fn a_malformed_thaw_request_is_ignored() {
        let id = "a.b";
        for bad in [
            "",
            "a.b",
            "a.b|1|2|3",
            "a.b|1|2|3|4|5",
            "a.b|x|2|3|4",
            "a.b|1|2|0|4",
            "a.b|1|2|-3|4",
            "a.b|NaN|2|3|4",
            "a.b|inf|2|3|4",
            "a.b|1|2|401|4",
            "a.b|1|2|3|201",
            "c.d|1|2|3|4",
        ] {
            assert_eq!(thaw_anchor(bad, id), None, "{bad}");
        }
    }

    #[test]
    fn the_thaw_popover_hangs_centred_under_the_anchor() {
        // Anchor 1000..1089 x, 909..942 AppKit y on the MacBook: top-left y 40..73.
        let anchor = Rect {
            x: 1000.0,
            y: 909.0,
            w: 89.0,
            h: 33.0,
        };
        assert_eq!(
            place_popover_at_anchor(anchor, (380.0, 520.0), &[macbook()]),
            Some((854.5, 73.0))
        );
    }

    #[test]
    fn the_thaw_popover_goes_to_the_monitor_that_holds_the_anchor() {
        // A 2560x1440 external at scale 1 to the left of the MacBook, tops aligned.
        let left = MonitorGeom {
            scale: 1.0,
            bounds: Rect {
                x: -2560.0,
                y: 0.0,
                w: 2560.0,
                h: 1440.0,
            },
            work: Rect {
                x: -2560.0,
                y: 33.0,
                w: 2560.0,
                h: 1407.0,
            },
        };
        let anchor = Rect {
            x: -100.0,
            y: 909.0,
            w: 80.0,
            h: 33.0,
        };
        let (x, y) = place_popover_at_anchor(anchor, (380.0, 520.0), &[macbook(), left]).unwrap();
        // centred would put the right edge past x=0, so it is pushed back inside the external
        assert_eq!((x, y), (-380.0, 73.0));
        // an anchor on no monitor is refused
        let nowhere = Rect {
            x: 9000.0,
            y: 909.0,
            w: 80.0,
            h: 33.0,
        };
        assert_eq!(
            place_popover_at_anchor(nowhere, (380.0, 520.0), &[macbook(), left]),
            None
        );
    }

    #[test]
    fn the_popover_is_centred_under_the_icon() {
        let monitor = Rect {
            x: 0.0,
            y: 0.0,
            w: 2880.0,
            h: 1800.0,
        };
        let icon = Rect {
            x: 2000.0,
            y: 0.0,
            w: 60.0,
            h: 48.0,
        };
        assert_eq!(
            popover_position(icon, (760.0, 1040.0), monitor),
            (1650.0, 48.0)
        );
    }

    #[test]
    fn the_popover_stays_inside_the_monitor() {
        let monitor = Rect {
            x: 100.0,
            y: 0.0,
            w: 1440.0,
            h: 900.0,
        };
        let size = (380.0, 520.0);
        // an icon at the far right: pushed left until its right edge meets the monitor's
        let right = Rect {
            x: 1500.0,
            y: 0.0,
            w: 30.0,
            h: 24.0,
        };
        assert_eq!(popover_position(right, size, monitor), (1160.0, 24.0));
        // an icon at the far left: pushed right to the monitor's left edge
        let left = Rect {
            x: 110.0,
            y: 0.0,
            w: 30.0,
            h: 24.0,
        };
        assert_eq!(popover_position(left, size, monitor), (100.0, 24.0));
        // a monitor shorter than the popover: the top edge wins
        let short = Rect {
            x: 0.0,
            y: 0.0,
            w: 1440.0,
            h: 400.0,
        };
        assert_eq!(popover_position(left, size, short).1, 0.0);
        // an icon on a second monitor to the left of the first (negative x)
        let second = Rect {
            x: -1440.0,
            y: 0.0,
            w: 1440.0,
            h: 900.0,
        };
        let icon = Rect {
            x: -1000.0,
            y: 0.0,
            w: 30.0,
            h: 24.0,
        };
        assert_eq!(popover_position(icon, size, second), (-1175.0, 24.0));
    }

    // ---- place_popover: mixed-scale layouts ----------------------------------------------

    fn mon(scale: f64, lx: f64, w: f64, h: f64, bar: f64) -> MonitorGeom {
        // logical x origin / size in points, converted the way tao does (own scale)
        MonitorGeom {
            scale,
            bounds: Rect {
                x: lx * scale,
                y: 0.0,
                w: w * scale,
                h: h * scale,
            },
            work: Rect {
                x: lx * scale,
                y: bar * scale,
                w: w * scale,
                h: (h - bar) * scale,
            },
        }
    }
    /// The icon as tray-icon reports it: logical points times its own screen's scale.
    fn icon_at(scale: f64, lx: f64, ly: f64) -> (Rect, (f64, f64)) {
        let r = Rect {
            x: lx * scale,
            y: ly * scale,
            w: 30.0 * scale,
            h: 24.0 * scale,
        };
        (r, (r.x + r.w / 2.0, r.y + r.h / 2.0))
    }
    const POP: (f64, f64) = (380.0, 520.0);

    #[test]
    fn retina_main_left_external_right_icon_on_the_external_screen() {
        // main 1440x900 @2 at x 0; external 1920x1080 @1 at x 1440 (logical)
        let ms = [
            mon(2.0, 0.0, 1440.0, 900.0, 24.0),
            mon(1.0, 1440.0, 1920.0, 1080.0, 24.0),
        ];
        // icon at logical x 2000 on the external screen: the physical click (2000) divided by
        // the Retina scale lands inside the Retina screen too; the menu bar height breaks it
        let (icon, click) = icon_at(1.0, 2000.0, 0.0);
        let (x, y) = place_popover(click, icon, POP, &ms).unwrap();
        assert_eq!((x, y), (2015.0 - 190.0, 24.0));
        // at the far right edge it is clamped inside the external screen's own logical bounds
        let (icon, click) = icon_at(1.0, 3340.0, 0.0);
        let (x, _) = place_popover(click, icon, POP, &ms).unwrap();
        assert_eq!(x, 1440.0 + 1920.0 - 380.0);
        // and an icon on the Retina screen still resolves to it
        let (icon, click) = icon_at(2.0, 1000.0, 0.0);
        let (x, y) = place_popover(click, icon, POP, &ms).unwrap();
        assert_eq!((x, y), (1015.0 - 190.0, 24.0));
    }

    #[test]
    fn external_main_left_retina_right_icon_on_the_retina_screen() {
        // main external 1920x1080 @1 at x 0; Retina 1440x900 @2 at x 1920 (logical)
        let ms = [
            mon(1.0, 0.0, 1920.0, 1080.0, 24.0),
            mon(2.0, 1920.0, 1440.0, 900.0, 24.0),
        ];
        // icon at logical x 2500 on the Retina screen: physical click 5000 matches only it
        let (icon, click) = icon_at(2.0, 2500.0, 0.0);
        let (x, y) = place_popover(click, icon, POP, &ms).unwrap();
        assert_eq!((x, y), (2515.0 - 190.0, 24.0));
        // icon at logical x 1000 on the main external screen
        let (icon, click) = icon_at(1.0, 1000.0, 0.0);
        let (x, y) = place_popover(click, icon, POP, &ms).unwrap();
        assert_eq!((x, y), (1015.0 - 190.0, 24.0));
        // far right of the Retina screen: clamped to its logical right edge, not a physical one
        let (icon, click) = icon_at(2.0, 3340.0, 0.0);
        let (x, _) = place_popover(click, icon, POP, &ms).unwrap();
        assert_eq!(x, 1920.0 + 1440.0 - 380.0);
    }

    #[test]
    fn a_click_outside_every_monitor_falls_back_to_the_main_display() {
        let ms = [
            mon(1.0, 1440.0, 1920.0, 1080.0, 24.0),
            mon(2.0, 0.0, 1440.0, 900.0, 24.0),
        ];
        let (icon, _) = icon_at(2.0, 700.0, 0.0);
        let (x, y) = place_popover((-5.0, -5.0), icon, POP, &ms).unwrap();
        assert_eq!((x, y), (715.0 - 190.0, 24.0));
        assert_eq!(place_popover((0.0, 0.0), icon, POP, &[]), None);
    }

    #[test]
    fn a_status_item_kept_off_every_screen_puts_the_popover_top_right_of_the_main_display() {
        let ms = [
            mon(1.0, 1440.0, 1920.0, 1080.0, 24.0),
            mon(2.0, 0.0, 1440.0, 900.0, 24.0),
        ];
        // Thaw parks hidden items far left of every screen
        let (icon, click) = icon_at(2.0, -4110.0, 4.0);
        let (x, y) = place_popover(click, icon, POP, &ms).unwrap();
        assert_eq!((x, y), (1440.0 - POP.0 - EDGE_GAP, 24.0));
        // an item on the main display but clicked from nowhere still hangs under the item, as before
        let (icon2, _) = icon_at(2.0, 700.0, 0.0);
        assert_eq!(
            place_popover((-5.0, -5.0), icon2, POP, &ms).unwrap(),
            (715.0 - 190.0, 24.0)
        );
    }

    #[test]
    fn a_blur_right_after_a_show_is_the_focus_settling_not_a_close() {
        assert!(!blur_hides(Some(0)));
        assert!(!blur_hides(Some(50))); // the ~50 ms flash seen with Option+Space
        assert!(!blur_hides(Some(SHOW_GRACE_MS - 1)));
        assert!(blur_hides(Some(SHOW_GRACE_MS)));
        assert!(blur_hides(None)); // never shown by the shell: a real blur
    }

    #[test]
    fn a_click_right_after_the_blur_hide_does_not_reopen_the_popover() {
        assert!(click_shows(false, None));
        assert!(click_shows(false, Some(BLUR_GRACE_MS)));
        assert!(!click_shows(false, Some(40)));
        assert!(!click_shows(true, None)); // visible: the click closes it
    }

    #[test]
    fn the_four_exact_shapes_are_accepted() {
        let o = format!("http://127.0.0.1:{PORT}");
        assert_eq!(act(&format!("{o}/desktop/open")), Some(Action::Open));
        assert_eq!(act(&format!("{o}/desktop/quit")), Some(Action::Quit));
        assert_eq!(
            act(&format!("{o}/desktop/open?view=start")),
            Some(Action::OpenStart)
        );
        assert_eq!(
            act(&format!("{o}/desktop/open?session={ID}")),
            Some(Action::OpenSession(ID.into()))
        );
    }

    #[test]
    fn hostile_urls_are_refused() {
        let o = format!("http://127.0.0.1:{PORT}");
        for bad in [
            // other origin or port
            format!("http://127.0.0.1:{}/desktop/quit", PORT + 1),
            format!("http://localhost:{PORT}/desktop/quit"),
            format!("https://127.0.0.1:{PORT}/desktop/quit"),
            format!("http://127.0.0.1.evil.test:{PORT}/desktop/quit"),
            "http://evil.test/desktop/quit".to_string(),
            format!("http://user:pw@127.0.0.1:{PORT}/desktop/quit"),
            format!("http://127.0.0.1@evil.test:{PORT}/desktop/quit"),
            // path shapes
            format!("{o}/desktop/openx"),
            format!("{o}/desktop/open/"),
            format!("{o}/desktop/open/extra"),
            format!("{o}/desktop/quit/"),
            format!("{o}/desktop/quitx"),
            format!("{o}/desktop"),
            format!("{o}/desktop/"),
            format!("{o}//desktop/open"),
            format!("{o}/desktop//open"),
            format!("{o}/Desktop/open"),
            format!("{o}/desktop%2Fopen"),
            format!("{o}/desktop/%6fpen"),
            format!("{o}/desktop/open%2F"),
            format!("{o}/menubar/desktop/open"),
            // query shapes
            format!("{o}/desktop/quit?x=1"),
            format!("{o}/desktop/quit?"),
            format!("{o}/desktop/open?"),
            format!("{o}/desktop/open?session="),
            format!("{o}/desktop/open?session=../x"),
            format!("{o}/desktop/open?session=..%2Fx"),
            format!("{o}/desktop/open?session={ID}%2F"),
            format!("{o}/desktop/open?session={}", ID.to_uppercase()),
            format!("{o}/desktop/open?session={}", ID.replace('-', "")),
            format!("{o}/desktop/open?session={ID}&session={ID}"),
            format!("{o}/desktop/open?session={ID}&view=start"),
            format!("{o}/desktop/open?view=start&session={ID}"),
            format!("{o}/desktop/open?session={ID}&x=1"),
            format!("{o}/desktop/open?session={ID}x"),
            format!("{o}/desktop/open?Session={ID}"),
            format!("{o}/desktop/open?x=1"),
            format!("{o}/desktop/open?view=Start"),
            format!("{o}/desktop/open?view=start&view=start"),
            format!("{o}/desktop/open?view=start%0a"),
            format!("{o}/desktop/open?session=0b7d6c1e-8a3f-4c52-9d10-1f2e3a4b5c6g"),
            format!("{o}/desktop/open?session=0b7d6c1e-8a3f-4c52-9d10-1f2e3a4b5c6'+alert(1)+'"),
            // fragments
            format!("{o}/desktop/quit#x"),
            format!("{o}/desktop/open#"),
            format!("{o}/desktop/open?session={ID}#x"),
        ] {
            assert_eq!(act(&bad), None, "{bad} must be refused");
        }
        for scheme_less in ["file:///desktop/quit", "about:blank", "data:text/html,x"] {
            assert_eq!(act(scheme_less), None, "{scheme_less}");
        }
    }

    #[test]
    fn the_popover_loads_only_its_own_page_and_acts_only_on_valid_requests() {
        let nav = |s: &str| popover_nav(&url(s), PORT);
        let o = format!("http://127.0.0.1:{PORT}");
        assert_eq!(nav(&format!("{o}/menubar")), Nav::Allow);
        assert_eq!(nav(&format!("{o}/menubar?t=abc")), Nav::Allow);
        assert_eq!(nav(&format!("{o}/desktop/quit")), Nav::Act(Action::Quit));
        // a refused shell request neither loads nor acts
        assert_eq!(nav(&format!("{o}/desktop/open?session=../x")), Nav::Refuse);
        assert_eq!(nav(&format!("{o}/desktop/quit?x=1")), Nav::Refuse);
        // the rest of the app, other origins and other schemes are not the popover's to visit
        for bad in [
            format!("{o}/"),
            format!("{o}/menubarx"),
            format!("{o}/menubar/x"),
            format!("{o}/api/v1/bootstrap"),
            "http://127.0.0.1:1/menubar".to_string(),
            "https://evil.test/menubar".to_string(),
            "file:///etc/passwd".to_string(),
        ] {
            assert_eq!(nav(&bad), Nav::Refuse, "{bad}");
        }
    }

    #[test]
    fn the_main_window_never_takes_shell_requests() {
        let ok = |s: &str| main_nav_allowed(&url(s), PORT);
        assert!(ok("http://127.0.0.1:4321/"));
        assert!(ok("http://127.0.0.1:4321/?t=abc"));
        assert!(ok("http://127.0.0.1:4321/menubar"));
        assert!(!ok("http://127.0.0.1:4321/desktop/quit"));
        assert!(!ok("http://127.0.0.1:4321/desktop/open?view=start"));
        assert!(!ok("http://127.0.0.1:4321/desktop"));
        assert!(!ok("http://127.0.0.1:4322/"));
        assert!(!ok("http://localhost:4321/"));
        assert!(!ok("https://127.0.0.1:4321/"));
        assert!(!ok("file:///etc/passwd"));
    }

    #[test]
    fn the_context_request_has_one_exact_shape() {
        let o = format!("http://127.0.0.1:{PORT}");
        assert_eq!(
            act(&format!("{o}/desktop/context?session={ID}")),
            Some(Action::OpenContext(ID.into()))
        );
        for bad in [
            format!("{o}/desktop/context"),
            format!("{o}/desktop/context?"),
            format!("{o}/desktop/context/"),
            format!("{o}/desktop/contextx?session={ID}"),
            format!("{o}/desktop/context/x?session={ID}"),
            format!("{o}/Desktop/context?session={ID}"),
            format!("{o}/desktop/context?session="),
            format!("{o}/desktop/context?session=../x"),
            format!("{o}/desktop/context?session=..%2Fx"),
            format!("{o}/desktop/context?session={ID}%2F"),
            format!("{o}/desktop/context?session={}", ID.to_uppercase()),
            format!("{o}/desktop/context?session={}", ID.replace('-', "")),
            format!("{o}/desktop/context?session={ID}&session={ID}"),
            format!("{o}/desktop/context?session={ID}&x=1"),
            format!("{o}/desktop/context?x=1&session={ID}"),
            format!("{o}/desktop/context?Session={ID}"),
            format!("{o}/desktop/context?view=start"),
            format!("{o}/desktop/context?session={ID}#x"),
            format!("{o}/desktop/context?session={ID}'+alert(1)+'"),
            format!("{o}/desktop/open/context?session={ID}"),
            format!("http://127.0.0.1:{}/desktop/context?session={ID}", PORT + 1),
            format!("http://localhost:{PORT}/desktop/context?session={ID}"),
            format!("https://127.0.0.1:{PORT}/desktop/context?session={ID}"),
            format!("http://127.0.0.1.evil.test:{PORT}/desktop/context?session={ID}"),
            format!("http://user:pw@127.0.0.1:{PORT}/desktop/context?session={ID}"),
            format!("http://evil.test/desktop/context?session={ID}"),
        ] {
            assert_eq!(act(&bad), None, "{bad} must be refused");
        }
        // the popover acts on it like on the other shell requests
        let o = format!("http://127.0.0.1:{PORT}");
        assert_eq!(
            popover_nav(&url(&format!("{o}/desktop/context?session={ID}")), PORT),
            Nav::Act(Action::OpenContext(ID.into()))
        );
        assert_eq!(
            popover_nav(&url(&format!("{o}/desktop/context?session=x")), PORT),
            Nav::Refuse
        );
    }

    #[test]
    fn the_main_window_takes_the_context_request_and_nothing_else_from_the_shell() {
        let nav = |s: &str| main_nav(&url(s), PORT);
        let o = format!("http://127.0.0.1:{PORT}");
        assert_eq!(
            nav(&format!("{o}/desktop/context?session={ID}")),
            Nav::Act(Action::OpenContext(ID.into()))
        );
        // the app itself still loads
        assert_eq!(nav(&format!("{o}/")), Nav::Allow);
        assert_eq!(nav(&format!("{o}/?t=abc")), Nav::Allow);
        assert_eq!(nav(&format!("{o}/menubar")), Nav::Allow);
        // every other shell request is refused, valid or not
        for bad in [
            format!("{o}/desktop/quit"),
            format!("{o}/desktop/open"),
            format!("{o}/desktop/open?view=start"),
            format!("{o}/desktop/open?session={ID}"),
            format!("{o}/desktop"),
            format!("{o}/desktop/context"),
            format!("{o}/desktop/context?session=x"),
            format!("{o}/desktop/context?session={ID}&x=1"),
            format!("{o}/desktop/context?session={ID}#x"),
            format!("http://localhost:{PORT}/desktop/context?session={ID}"),
            "http://evil.test/desktop/context?session=0b7d6c1e-8a3f-4c52-9d10-1f2e3a4b5c6d"
                .to_string(),
            "file:///etc/passwd".to_string(),
        ] {
            assert_eq!(nav(&bad), Nav::Refuse, "{bad}");
        }
        // the Context window itself takes no shell request at all
        assert!(!main_nav_allowed(
            &url(&format!("{o}/desktop/context?session={ID}")),
            PORT
        ));
        assert!(main_nav_allowed(&url(&format!("{o}/#/context/{ID}")), PORT));
    }

    #[test]
    fn the_context_window_is_built_only_from_a_canonical_uuid() {
        let w = context_window(PORT, ID).unwrap();
        assert_eq!(w.label, format!("context-{ID}"));
        assert_eq!(w.url, format!("http://127.0.0.1:{PORT}/#/context/{ID}"));
        assert_eq!(w.title, "Context \u{b7} Partita");
        assert_eq!(w.size, (1280.0, 860.0));
        assert_eq!(w.min_size, (980.0, 640.0));
        // the page it loads is on the exact origin and not a shell path
        assert!(main_nav_allowed(&url(&w.url), PORT));
        for bad in [
            "",
            "x",
            "../x",
            &ID.to_uppercase(),
            "0b7d6c1e-8a3f-4c52-9d10-1f2e3a4b5c6d/../x",
        ] {
            assert_eq!(context_window(PORT, bad), None, "{bad}");
        }
        // one window per session: the label is the key
        assert_eq!(context_window(PORT, ID), context_window(PORT, ID));
    }

    #[test]
    fn the_router_script_is_fixed_text_around_a_validated_id() {
        assert_eq!(
            route_script(&Action::OpenSession(ID.into())).as_deref(),
            Some("window.location.hash = '#/sessions/0b7d6c1e-8a3f-4c52-9d10-1f2e3a4b5c6d';")
        );
        assert_eq!(
            route_script(&Action::OpenStart).as_deref(),
            Some("window.location.hash = '#/start';")
        );
        assert_eq!(route_script(&Action::Open), None);
        assert_eq!(route_script(&Action::Quit), None);
        // an unvalidated id never reaches a script, even if a caller built the action by hand
        assert_eq!(
            route_script(&Action::OpenSession("x'; alert(1); '".into())),
            None
        );
    }

    #[test]
    fn uuids_must_be_canonical_lowercase() {
        assert!(is_canonical_uuid(ID));
        assert!(!is_canonical_uuid(&ID.to_uppercase()));
        assert!(!is_canonical_uuid(&ID.replace('-', "")));
        assert!(!is_canonical_uuid(""));
        assert!(!is_canonical_uuid(&format!("{ID} ")));
        assert!(!is_canonical_uuid(
            "0b7d6c1e-8a3f-4c52-9d10-1f2e3a4b5c6\u{e9}"
        ));
    }

    #[test]
    fn the_hotkey_opens_a_hidden_popover_and_closes_a_visible_one() {
        assert!(hotkey_shows(false));
        assert!(!hotkey_shows(true));
        // unlike a click on the status item, a hotkey right after a blur-hide still opens it
        assert!(hotkey_shows(false) && !click_shows(false, Some(10)));
    }

    #[test]
    fn the_hotkey_places_the_popover_from_the_middle_of_the_status_item() {
        let icon = Rect {
            x: 1000.0,
            y: 0.0,
            w: 30.0,
            h: 24.0,
        };
        assert_eq!(hotkey_anchor(icon), (1015.0, 12.0));
        assert_eq!(HOTKEY_LABEL, "\u{2325}Space");
    }

    #[test]
    fn start_from_a_folder_has_one_exact_shape() {
        let o = format!("http://127.0.0.1:{PORT}");
        assert_eq!(
            act(&format!(
                "{o}/desktop/open?view=start&cwd=%2FUsers%2Fme%2FProjects%2Faura-ai"
            )),
            Some(Action::OpenStartIn("/Users/me/Projects/aura-ai".into()))
        );
        assert_eq!(
            act(&format!(
                "{o}/desktop/open?view=start&cwd=%2FUsers%2Fme%2Fmy%20repo"
            )),
            Some(Action::OpenStartIn("/Users/me/my repo".into()))
        );
        for bad in [
            "view=start&cwd=",
            "view=start&cwd=%2FUsers&x=1",
            "view=start&cwd=%2FUsers&cwd=%2Fx",
            "cwd=%2FUsers&view=start",
            "view=start&cwd=relative%2Fpath",
            "view=start&cwd=%2Fa%2F..%2Fb",
            "view=start&cwd=%2Fa%0Ab",
            "view=start&cwd=%2Fa%00b",
            "view=start&cwd=%FF",
            "view=start&cwd=/Users/me",
            "view=start&cwd=%2Fa+b",
            "view=start&cwd=%2Fa&b",
            "view=Start&cwd=%2Fa",
            "view=start&Cwd=%2Fa",
            "session=0b7d6c1e-8a3f-4c52-9d10-1f2e3a4b5c6d&cwd=%2Fa",
        ] {
            assert_eq!(act(&format!("{o}/desktop/open?{bad}")), None, "{bad}");
        }
        let long = "a".repeat(MAX_CWD);
        assert_eq!(
            act(&format!("{o}/desktop/open?view=start&cwd=%2F{long}")),
            None
        );
        assert_eq!(
            act(&format!("{o}/desktop/open?view=start&cwd=%2Fa#x")),
            None
        );
        // only the popover takes it; the main window refuses every shell request but Context
        let main = main_nav(&url(&format!("{o}/desktop/open?view=start&cwd=%2Fa")), PORT);
        assert_eq!(main, Nav::Refuse);
        assert_eq!(
            popover_nav(&url(&format!("{o}/desktop/open?view=start&cwd=%2Fa")), PORT),
            Nav::Act(Action::OpenStartIn("/a".into()))
        );
    }

    #[test]
    fn the_start_script_holds_only_safe_characters_whatever_the_folder() {
        for folder in [
            "/Users/me/Projects/aura-ai",
            "/Users/me/my repo",
            "/Users/me/it's",
            "/Users/me/a\\b",
            "/Users/me/\"q\"</script>",
            "/Users/me/\u{e9}t\u{e9}",
            "/Users/me/x';alert(1);'",
        ] {
            let js = route_script(&Action::OpenStartIn(folder.into())).unwrap();
            let value = js
                .strip_prefix("window.location.hash = '#/start?cwd=")
                .and_then(|r| r.strip_suffix("';"))
                .unwrap();
            assert!(
                value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.~/%".contains(&b)),
                "{js}"
            );
        }
        assert_eq!(
            route_script(&Action::OpenStartIn("/Users/me/my repo".into())).unwrap(),
            "window.location.hash = '#/start?cwd=/Users/me/my%20repo';"
        );
        // an unvalidated folder gets no script at all
        assert_eq!(route_script(&Action::OpenStartIn("relative".into())), None);
        assert_eq!(route_script(&Action::OpenStartIn("/a/../b".into())), None);
    }

    /// The same cases the web app's `isStartFolder` is tested on (web/src/state/menubar.test.ts), so the two cannot
    /// drift apart: the shell refuses exactly what the page refuses.
    #[test]
    fn start_folder_answers_match_the_web_apps_on_the_shared_cases() {
        let shared: serde_json::Value =
            serde_json::from_str(include_str!("start_folder_cases.json")).unwrap();
        let cases = shared["cases"].as_array().unwrap();
        assert!(cases.len() > 20);
        for c in cases {
            let path = format!(
                "{}{}",
                c["head"].as_str().unwrap(),
                c["unit"]
                    .as_str()
                    .unwrap_or("")
                    .repeat(c["times"].as_u64().unwrap_or(0) as usize)
            );
            assert_eq!(
                is_start_folder(&path),
                c["ok"].as_bool().unwrap(),
                "{:?}",
                path.chars().take(40).collect::<String>()
            );
        }
    }
}

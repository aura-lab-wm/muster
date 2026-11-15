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
    /// At least one live session, none waiting on you: AURA green.
    Live,
    /// At least one session waits on you: orange.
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
    let mut parts = vec!["aura-ai".to_string()];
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

/// A rectangle in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// The popover's top-left: centred horizontally on the status item, its top edge at the icon's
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

/// A click on the status item while the popover is shown must close it, but that click first
/// takes focus away (the popover hides itself on blur), so by the time the click arrives the
/// popover is already hidden. A click within this long after a blur-hide is that second click.
pub const BLUR_GRACE_MS: u128 = 300;

/// Should this click show the popover (true) or leave it closed (false)?
pub fn click_shows(visible: bool, ms_since_blur_hide: Option<u128>) -> bool {
    !visible && !matches!(ms_since_blur_hide, Some(ms) if ms < BLUR_GRACE_MS)
}

// ---- what the popover may ask the shell for ------------------------------------------------

/// The four things the popover can ask for, each by navigating to an exact same-origin path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `/desktop/open`: show, unminimise and focus the main window.
    Open,
    /// `/desktop/open?session=<uuid>`: the same, then that session.
    OpenSession(String),
    /// `/desktop/open?view=start`: the same, then the Start screen.
    OpenStart,
    /// `/desktop/quit`: quit the app.
    Quit,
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
/// the four actions is refused, never loaded as a page.
fn is_desktop_path(url: &Url) -> bool {
    let p = url.path();
    p == "/desktop" || p.starts_with("/desktop/")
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
        ("/desktop/open", Some(q)) => {
            let id = q.strip_prefix("session=")?;
            is_canonical_uuid(id).then(|| Action::OpenSession(id.to_string()))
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
/// are accepted from the popover only.
pub fn main_nav_allowed(url: &Url, port: u16) -> bool {
    is_origin(url, port) && !is_desktop_path(url)
}

/// The fixed script that moves the main window's router; `session` is a validated UUID.
pub fn route_script(action: &Action) -> Option<String> {
    match action {
        Action::OpenSession(id) if is_canonical_uuid(id) => {
            Some(format!("window.location.hash = '#/sessions/{id}';"))
        }
        Action::OpenStart => Some("window.location.hash = '#/start';".into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(v.tooltip, "aura-ai \u{b7} nothing running");
    }

    #[test]
    fn live_sessions_show_green_and_their_count() {
        let v = view(Counts {
            live: 3,
            needs_you: 0,
        });
        assert_eq!(v.glyph, Glyph::Live);
        assert_eq!(v.title.as_deref(), Some("3"));
        assert_eq!(v.tooltip, "aura-ai \u{b7} 3 live");
    }

    #[test]
    fn a_waiting_session_wins_the_glyph_and_the_title() {
        let v = view(Counts {
            live: 2,
            needs_you: 1,
        });
        assert_eq!(v.glyph, Glyph::Needs);
        assert_eq!(v.title.as_deref(), Some("1"));
        assert_eq!(v.tooltip, "aura-ai \u{b7} 2 live \u{b7} 1 needs you");
        // every live session waiting: the zero part is still omitted, the other is not
        let v = view(Counts {
            live: 1,
            needs_you: 1,
        });
        assert_eq!(v.tooltip, "aura-ai \u{b7} 1 live \u{b7} 1 needs you");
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
}

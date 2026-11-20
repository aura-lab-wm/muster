//! The "a session needs you" notification, as pure functions: which open requests are new,
//! what the banner says, which buttons it offers and what a pressed button means. No Tauri and
//! no I/O; `notify.rs` (macOS) feeds it what the server reports and does what it decides.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use crate::tray_logic::Counts;
use serde_json::Value;
use std::collections::HashSet;

/// One permission request that is open now: who asked, for what, and how it may be answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub session: String,
    pub id: String,
    /// The agent's display name ("Claude Code"), else its id.
    pub agent: String,
    pub tool: String,
    pub title: String,
    pub cwd: Option<String>,
    /// What the agent offers: `allow_once`, `allow_always`, `reject_once`, `reject_always`.
    pub options: Vec<String>,
}

/// A request is told apart by its session and its id.
pub type Key = (String, String);

impl Request {
    pub fn key(&self) -> Key {
        (self.session.clone(), self.id.clone())
    }
}

/// The requests of `current` that were not open at the last look, and `seen` brought up to date:
/// it ends up holding exactly the keys open now. A request that stays open is reported once; one
/// that was answered and is raised again later (an agent reusing an id) counts as new, because its
/// key left `seen` while it was gone.
pub fn fresh(seen: &mut HashSet<Key>, current: &[Request]) -> Vec<Request> {
    let now: HashSet<Key> = current.iter().map(Request::key).collect();
    let new = current
        .iter()
        .filter(|r| !seen.contains(&r.key()))
        .cloned()
        .collect();
    *seen = now;
    new
}

/// How often the open requests are read while some session waits on you. The in-process counts
/// are cheap and are checked every poll; the JSON is only fetched this often, or at once when the
/// number of waiting sessions grows.
pub const FETCH_EVERY_MS: u128 = 1000;

/// Whether to read the open requests now: only while a session waits, and then when the count
/// went up since the last look or the last read is old enough (a second request of a session that
/// already waited does not change the count).
pub fn should_fetch(prev_needs: usize, now: Counts, since_last_fetch_ms: Option<u128>) -> bool {
    if now.needs_you == 0 {
        return false;
    }
    now.needs_you > prev_needs || since_last_fetch_ms.is_none_or(|ms| ms >= FETCH_EVERY_MS)
}

/// The ids of the sessions the list says wait on you (`needs_you`), from `GET /api/v1/sessions`.
pub fn waiting_sessions(list: &Value) -> Vec<String> {
    list.as_array()
        .map(|rows| {
            rows.iter()
                .filter(|r| r["needs_you"].as_bool() == Some(true))
                .filter_map(|r| r["id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// "Claude Code" from a session label like "Claude Code · Opus 5.5 · Anthropic plan"; the agent id
/// when the label has no usable first part.
pub fn agent_name(label: &str, agent: &str) -> String {
    let first = label.split('\u{b7}').next().unwrap_or("").trim();
    if first.is_empty() {
        agent.to_owned()
    } else {
        first.to_owned()
    }
}

/// The open requests of one session, from `GET /api/v1/sessions/<id>`.
pub fn requests_of(detail: &Value) -> Vec<Request> {
    let (Some(session), Some(pending)) = (
        detail["id"].as_str(),
        detail["pending_permissions"].as_array(),
    ) else {
        return Vec::new();
    };
    let agent = agent_name(
        detail["label"].as_str().unwrap_or(""),
        detail["agent"].as_str().unwrap_or("agent"),
    );
    let cwd = detail["cwd"]
        .as_str()
        .filter(|c| !c.is_empty())
        .map(str::to_owned);
    pending
        .iter()
        .filter_map(|p| {
            Some(Request {
                session: session.to_owned(),
                id: p["id"].as_str()?.to_owned(),
                agent: agent.clone(),
                tool: p["tool"].as_str().unwrap_or("").to_owned(),
                title: p["title"].as_str().unwrap_or("").to_owned(),
                cwd: cwd.clone(),
                options: p["options"]
                    .as_array()
                    .map(|o| {
                        o.iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        })
        .collect()
}

const MAX_WHAT: usize = 140;

/// One line of at most `MAX_WHAT` characters: runs of whitespace become one space.
fn one_line(s: &str) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= MAX_WHAT {
        return flat;
    }
    let cut: String = flat.chars().take(MAX_WHAT - 1).collect();
    format!("{cut}\u{2026}")
}

/// What the agent wants, as a verb phrase: "run npm test", "edit src/a.ts", "use browser: open x".
pub fn wants(tool: &str, title: &str) -> String {
    let t = tool.to_lowercase();
    let what = one_line(title);
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    let verb = if has(&["bash", "shell", "run", "exec", "command", "terminal"]) {
        "run"
    } else if has(&["edit", "write", "patch", "apply", "create", "delete"]) {
        "edit"
    } else if has(&["read", "view", "open"]) {
        "read"
    } else if has(&["fetch", "web", "http", "url"]) {
        "fetch"
    } else if has(&["search", "grep", "glob", "find"]) {
        "search"
    } else {
        ""
    };
    match (verb, what.is_empty()) {
        ("", true) if tool.trim().is_empty() => "do something".to_owned(),
        ("", true) => format!("use {}", one_line(tool)),
        ("", false) if tool.trim().is_empty() => what,
        ("", false) => format!("use {}: {what}", one_line(tool)),
        (v, true) => format!("{v} a file or command"),
        (v, false) => format!("{v} {what}"),
    }
}

/// `/Users/me/Projects/x` as `~/Projects/x` when it lies under `home`.
pub fn tilde(path: &str, home: Option<&str>) -> String {
    match home
        .map(|h| h.trim_end_matches('/'))
        .filter(|h| !h.is_empty())
    {
        Some(h) if path == h => "~".to_owned(),
        Some(h) if path.starts_with(&format!("{h}/")) => format!("~{}", &path[h.len()..]),
        _ => path.to_owned(),
    }
}

/// The banner: a fixed title and a sentence saying which agent wants what, where.
pub fn message(r: &Request, home: Option<&str>) -> (String, String) {
    let place = r
        .cwd
        .as_deref()
        .map(|c| format!(" in {}", tilde(c, home)))
        .unwrap_or_default();
    (
        "aura-ai".to_owned(),
        format!("{} wants to {}{place}", r.agent, wants(&r.tool, &r.title)),
    )
}

// ---- the buttons ---------------------------------------------------------------------------------

/// The ids of the buttons. `open` is always first: on macOS a click on the notification's "Options"
/// menu button reports the FIRST action, and that must never be an answer.
pub const OPEN: &str = "open";
pub const ALLOW: &str = "allow";
pub const REJECT: &str = "reject";

/// The registered button sets, by the request's options.
pub const SET_BOTH: &str = "needs-open-allow-reject";
pub const SET_ALLOW: &str = "needs-open-allow";
pub const SET_REJECT: &str = "needs-open-reject";
pub const SET_OPEN: &str = "needs-open";

/// The option an Allow button sends, only when the agent offers it (Allow once, never Always).
pub fn allow_option(options: &[String]) -> Option<&'static str> {
    options
        .iter()
        .any(|o| o == "allow_once")
        .then_some("allow_once")
}

/// The option a Reject button sends: Reject, else Never allow when that is all the agent offers.
pub fn reject_option(options: &[String]) -> Option<&'static str> {
    if options.iter().any(|o| o == "reject_once") {
        Some("reject_once")
    } else if options.iter().any(|o| o == "reject_always") {
        Some("reject_always")
    } else {
        None
    }
}

/// Which button set a request gets: a button appears only for an answer the agent offers.
pub fn button_set(options: &[String]) -> &'static str {
    match (
        allow_option(options).is_some(),
        reject_option(options).is_some(),
    ) {
        (true, true) => SET_BOTH,
        (true, false) => SET_ALLOW,
        (false, true) => SET_REJECT,
        (false, false) => SET_OPEN,
    }
}

/// What a pressed button (or a click on the banner) asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// Show the popover.
    Open,
    /// Answer with this option.
    Answer(&'static str),
}

/// The meaning of an action id for a request with `options`: a click on the banner (`tap`) and
/// `open` show the popover; `allow` and `reject` answer only when the agent offers that answer.
/// Anything else, or an answer the request does not offer, is `None` (nothing is sent).
pub fn press(action: &str, options: &[String]) -> Option<Press> {
    match action {
        "tap" | OPEN => Some(Press::Open),
        ALLOW => allow_option(options).map(Press::Answer),
        REJECT => reject_option(options).map(Press::Answer),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn req(session: &str, id: &str) -> Request {
        Request {
            session: session.into(),
            id: id.into(),
            agent: "Codex".into(),
            tool: "bash".into(),
            title: "npm test".into(),
            cwd: Some("/Users/me/Projects/aura-ai".into()),
            options: vec![
                "allow_once".into(),
                "allow_always".into(),
                "reject_once".into(),
            ],
        }
    }
    fn opts(o: &[&str]) -> Vec<String> {
        o.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_new_request_is_reported_once_while_it_stays_open() {
        let mut seen = HashSet::new();
        let a = req("s1", "p1");
        assert_eq!(fresh(&mut seen, std::slice::from_ref(&a)), vec![a.clone()]);
        assert!(fresh(&mut seen, std::slice::from_ref(&a)).is_empty());
        assert!(fresh(&mut seen, std::slice::from_ref(&a)).is_empty());
    }

    #[test]
    fn only_the_added_request_is_new() {
        let mut seen = HashSet::new();
        let (a, b) = (req("s1", "p1"), req("s1", "p2"));
        fresh(&mut seen, std::slice::from_ref(&a));
        assert_eq!(fresh(&mut seen, &[a.clone(), b.clone()]), vec![b]);
    }

    #[test]
    fn the_same_id_in_another_session_is_another_request() {
        let mut seen = HashSet::new();
        fresh(&mut seen, &[req("s1", "p1")]);
        assert_eq!(
            fresh(&mut seen, &[req("s1", "p1"), req("s2", "p1")]),
            vec![req("s2", "p1")]
        );
    }

    #[test]
    fn an_answered_request_raised_again_later_is_new_again() {
        let mut seen = HashSet::new();
        let a = req("s1", "p1");
        fresh(&mut seen, std::slice::from_ref(&a));
        assert!(fresh(&mut seen, &[]).is_empty());
        assert_eq!(fresh(&mut seen, std::slice::from_ref(&a)), vec![a]);
    }

    #[test]
    fn the_requests_are_read_only_while_someone_waits() {
        let c = |n| Counts {
            live: 2,
            needs_you: n,
        };
        assert!(!should_fetch(0, c(0), None));
        assert!(!should_fetch(1, c(0), Some(5000)));
        // a session that starts waiting is read at once
        assert!(should_fetch(0, c(1), Some(10)));
        assert!(should_fetch(1, c(2), Some(10)));
        // the same count is read again only when the last read is old
        assert!(!should_fetch(1, c(1), Some(400)));
        assert!(should_fetch(1, c(1), Some(1000)));
        assert!(should_fetch(1, c(1), None));
    }

    #[test]
    fn the_list_names_the_sessions_that_wait() {
        let list = json!([
            { "id": "a", "needs_you": true },
            { "id": "b", "needs_you": false },
            { "id": "c" },
            { "needs_you": true },
            { "id": "d", "needs_you": true },
        ]);
        assert_eq!(waiting_sessions(&list), vec!["a", "d"]);
        assert!(waiting_sessions(&json!({ "error": "x" })).is_empty());
    }

    #[test]
    fn a_session_detail_gives_its_open_requests_with_the_agent_name() {
        let d = json!({
            "id": "s1", "agent": "codex", "label": "Codex \u{b7} gpt-6-astra \u{b7} OpenAI plan", "cwd": "/Users/me/x",
            "pending_permissions": [
                { "id": "p1", "tool": "bash", "title": "npm test", "options": ["allow_once", "reject_once"], "t": 5 },
                { "tool": "no id" },
            ],
        });
        let r = requests_of(&d);
        assert_eq!(r.len(), 1);
        assert_eq!(
            (r[0].session.as_str(), r[0].id.as_str(), r[0].agent.as_str()),
            ("s1", "p1", "Codex")
        );
        assert_eq!(r[0].options, opts(&["allow_once", "reject_once"]));
        assert_eq!(r[0].cwd.as_deref(), Some("/Users/me/x"));
        assert!(requests_of(&json!({ "id": "s1" })).is_empty());
    }

    #[test]
    fn the_agent_id_stands_in_for_a_label_without_a_name() {
        assert_eq!(agent_name("", "grok"), "grok");
        assert_eq!(agent_name(" \u{b7} x", "grok"), "grok");
        assert_eq!(agent_name("Grok", "grok"), "Grok");
    }

    #[test]
    fn the_banner_says_which_agent_wants_what_and_where() {
        let (title, body) = message(&req("s1", "p1"), Some("/Users/me"));
        assert_eq!(title, "aura-ai");
        assert_eq!(body, "Codex wants to run npm test in ~/Projects/aura-ai");
    }

    #[test]
    fn the_banner_reads_for_every_kind_of_tool() {
        assert_eq!(wants("edit", "src/a.ts"), "edit src/a.ts");
        assert_eq!(wants("Read", "notes.md"), "read notes.md");
        assert_eq!(wants("WebFetch", "https://x.test"), "fetch https://x.test");
        assert_eq!(wants("grep", "TODO"), "search TODO");
        assert_eq!(wants("browser", "open x"), "use browser: open x");
        assert_eq!(wants("browser", ""), "use browser");
        assert_eq!(wants("", "ls"), "ls");
        assert_eq!(wants("", ""), "do something");
    }

    #[test]
    fn a_long_or_multiline_command_is_one_short_line() {
        let long = format!("echo {}\nsecond line", "x".repeat(300));
        let w = wants("bash", &long);
        assert!(!w.contains('\n'));
        assert_eq!(w.chars().count(), "run ".len() + MAX_WHAT);
        assert!(w.ends_with('\u{2026}'));
    }

    #[test]
    fn the_folder_is_in_the_banner_only_when_known() {
        let mut r = req("s", "p");
        r.cwd = None;
        assert_eq!(message(&r, None).1, "Codex wants to run npm test");
        assert_eq!(tilde("/Users/me", Some("/Users/me/")), "~");
        assert_eq!(tilde("/Users/meow/x", Some("/Users/me")), "/Users/meow/x");
        assert_eq!(tilde("/opt/x", Some("/Users/me")), "/opt/x");
        assert_eq!(tilde("/opt/x", None), "/opt/x");
    }

    #[test]
    fn a_button_appears_only_for_an_answer_the_agent_offers() {
        assert_eq!(button_set(&opts(&["allow_once", "reject_once"])), SET_BOTH);
        assert_eq!(
            button_set(&opts(&["allow_once", "allow_always"])),
            SET_ALLOW
        );
        assert_eq!(button_set(&opts(&["reject_always"])), SET_REJECT);
        assert_eq!(button_set(&opts(&["allow_always"])), SET_OPEN);
        assert_eq!(button_set(&[]), SET_OPEN);
    }

    #[test]
    fn a_banner_click_and_open_show_the_popover() {
        let o = opts(&["allow_once", "reject_once"]);
        assert_eq!(press("tap", &o), Some(Press::Open));
        assert_eq!(press(OPEN, &o), Some(Press::Open));
        assert_eq!(press(OPEN, &[]), Some(Press::Open));
    }

    #[test]
    fn allow_sends_allow_once_and_never_always() {
        let o = opts(&["allow_always", "allow_once", "reject_once"]);
        assert_eq!(press(ALLOW, &o), Some(Press::Answer("allow_once")));
        assert_eq!(press(ALLOW, &opts(&["allow_always"])), None);
    }

    #[test]
    fn reject_prefers_reject_once_and_falls_back_to_never_allow() {
        assert_eq!(
            press(REJECT, &opts(&["reject_always", "reject_once"])),
            Some(Press::Answer("reject_once"))
        );
        assert_eq!(
            press(REJECT, &opts(&["reject_always"])),
            Some(Press::Answer("reject_always"))
        );
        assert_eq!(press(REJECT, &opts(&["allow_once"])), None);
    }

    #[test]
    fn an_unknown_action_sends_nothing() {
        assert_eq!(press("", &opts(&["allow_once"])), None);
        assert_eq!(press("ALLOW", &opts(&["allow_once"])), None);
        assert_eq!(press("allow_always", &opts(&["allow_always"])), None);
    }
}

//! Plan windows: ONE collection shared by `/api/money`, the top bar, `aura money` and `aura routes`.
//!
//! Sources, newest reading of each (provider, window) wins:
//! - `rate_limit` events of live sessions (the server hands them in; they live in its memory),
//! - `dsh-hub status --json` (Anthropic),
//! - Codex's own rollout files, `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`, whose
//!   `token_count` events carry `rate_limits`.
//!
//! Every other agent aura runs (Kimi Code, Grok, Copilot, Qwen Code, Antigravity,
//! Muse) was checked on this Mac: none writes a plan or quota window to disk or sends one over
//! its protocol, so [`UNSOURCED`] lists each with a plain reason. Nothing here invents a window
//! or a percentage.
//!
//! File reads are bounded: only the few most recently modified rollout files, only the last
//! [`TAIL_CAP`] bytes of each, and no symlink below the sessions folder is followed (a link in
//! the tree is skipped, a link as a file is refused; see `rollout_walk`).

use crate::accounts::{self, AccountSel, Env, Identity};
use crate::clock::parse_rfc3339;
use crate::routes::{ascii_prefix_rest, plan_use, PlanWindow, Route};
use crate::{paths, proc, providers, sanitize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A reading older than this is flagged stale.
pub const STALE_S: u64 = 15 * 60;
/// The most bytes read from the end of one rollout file.
pub const TAIL_CAP: u64 = 512 * 1024;
/// The most rollout files read.
pub const MAX_FILES_READ: usize = 6;
/// The most directory entries examined across all date folders in one scan.
pub const MAX_SCAN_ENTRIES: usize = crate::rollout_walk::MAX_SCAN_ENTRIES;

/// Providers with an agent in aura that report no plan window anywhere on this Mac, with the
/// reason. `(provider id, label, reason)`. A provider that does have a reading is never listed.
pub const UNSOURCED: &[(&str, &str, &str)] = &[
    (
        "moonshot",
        "Moonshot",
        "Kimi Code reports token usage only; it writes no plan window",
    ),
    (
        "xai",
        "xAI",
        "Grok keeps only context-window use in its status files, no plan window",
    ),
    (
        "github",
        "GitHub",
        "Copilot writes no plan or quota window to disk or over its protocol",
    ),
    (
        "alibaba",
        "Alibaba",
        "Qwen Code writes no plan or quota window to disk or over its protocol",
    ),
    (
        "google",
        "Google",
        "Antigravity reports token usage only, no plan window",
    ),
    (
        "meta",
        "Meta",
        "Muse reports token usage only; it writes no plan window",
    ),
];

/// The display form and a stable id of a plan window, from the label `live::window_label` gives
/// (`5-hour`, `weekly`, `weekly opus`, `weekly Fable`).
pub fn window_meta(w: &str) -> (String, String) {
    let l = w.trim();
    let cap = |s: &str| {
        let mut c = s.chars();
        c.next()
            .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
            .unwrap_or_default()
    };
    // the prefix is cut from the original text, never by offsets taken from a lowercased copy
    let (base, rest) = if let Some(r) = ascii_prefix_rest(l, "5-hour") {
        ("five_hour", r)
    } else if let Some(r) = ascii_prefix_rest(l, "weekly") {
        ("week", r)
    } else {
        return (l.to_lowercase().replace(' ', "_"), cap(l));
    };
    let words: Vec<&str> = rest.split_whitespace().collect();
    let head = if base == "five_hour" {
        "5 hours"
    } else {
        "Week"
    };
    // a bare `scoped` is a window whose scope the source did not name: its own id, never "all models"
    if words.len() == 1 && words[0].eq_ignore_ascii_case("scoped") {
        return (
            format!("{base}:unknown"),
            format!("{head} \u{b7} unknown scope"),
        );
    }
    let rest = words
        .iter()
        .filter(|x| !x.eq_ignore_ascii_case("scoped"))
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    if rest.is_empty() {
        (base.to_string(), format!("{head} \u{b7} all models"))
    } else {
        (
            format!("{base}:{}", rest.to_lowercase()),
            format!("{head} \u{b7} {}", cap(&rest)),
        )
    }
}

/// One reading as the `/money` document carries it.
pub fn window_json(
    provider: &str,
    window: &str,
    used_pct: f64,
    resets_at: Value,
    age: Option<u64>,
    source: &str,
) -> Value {
    let (id, label) = window_meta(window);
    json!({
        "provider": provider, "provider_label": providers::display_name(provider),
        "window": window, "window_id": id, "label": label,
        "used_pct": used_pct, "resets_at": resets_at, "age_s": age,
        "stale": age.is_some_and(|a| a > STALE_S), "source": source,
    })
}

/// Keep the newest reading of each (provider, window): live events, the hub and the files are one
/// pool, so a stale reading from one cannot shadow a fresh one from another.
pub fn reconcile_windows(mut windows: Vec<Value>) -> Vec<Value> {
    windows.sort_by_key(|w| w["age_s"].as_u64().unwrap_or(u64::MAX));
    let mut seen = std::collections::BTreeSet::new();
    windows.retain(|w| {
        let id = w["window_id"]
            .as_str()
            .unwrap_or(w["window"].as_str().unwrap_or(""));
        // two accounts of one provider each keep their own newest reading
        seen.insert((
            providers::canonical_id(w["provider"].as_str().unwrap_or("")),
            w["account"]["key"].as_str().unwrap_or("").to_string(),
            id.to_string(),
        ))
    });
    windows
}

/// Tie each reading to the account it was read for (`None` leaves it untied). A reading with no
/// account is never shown as the plan use of a route whose account is known.
pub fn tag_account(windows: &mut [Value], who: Option<&Identity>) {
    for w in windows {
        w["account"] = who
            .map(|i| json!({"key": i.key(), "label": i.label()}))
            .unwrap_or(Value::Null);
    }
}

// ---- Codex rollout files ----

/// One `rate_limits` window of a Codex `token_count` event.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// `5-hour`, `weekly`, `weekly <scope>`, or `window N min` for a length aura has no name for.
    pub window: String,
    pub used_pct: f64,
    pub resets_at: Option<u64>,
    /// When the event was written (unix seconds).
    pub at: u64,
}

/// The windows of every `rate_limits` event in `bytes`, oldest first. `partial_head` drops the
/// first line (a tail read starts mid-line). Truncated or foreign lines, a window with no length,
/// and a percentage that is not a plain number are skipped, never guessed.
pub fn parse_rollout(bytes: &[u8], partial_head: bool) -> Vec<Reading> {
    let mut out = Vec::new();
    for (i, raw) in bytes.split(|b| *b == b'\n').enumerate() {
        if i == 0 && partial_head {
            continue;
        }
        let Ok(line) = std::str::from_utf8(raw) else {
            continue;
        };
        if !line.contains("rate_limits") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(at) = v["timestamp"].as_str().and_then(parse_rfc3339) else {
            continue;
        };
        let rl = &v["payload"]["rate_limits"];
        if !rl.is_object() {
            continue;
        }
        // a limit other than the plain "codex" one is scoped (a per-model limit)
        let scope = match rl["limit_id"].as_str() {
            None | Some("codex") => None,
            Some(_) => Some(
                rl["limit_name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(|n| sanitize::clean_trunc(n, 40))
                    .unwrap_or_else(|| "scoped".to_string()),
            ),
        };
        for key in ["primary", "secondary"] {
            let w = &rl[key];
            let (Some(pct), Some(min)) = (w["used_percent"].as_f64(), w["window_minutes"].as_u64())
            else {
                continue;
            };
            if !pct.is_finite() || !(0.0..=1000.0).contains(&pct) || min == 0 {
                continue;
            }
            let base = match min {
                300 => "5-hour".to_string(),
                10080 => "weekly".to_string(),
                m => format!("window {m} min"),
            };
            out.push(Reading {
                window: match &scope {
                    Some(s) => format!("{base} {s}"),
                    None => base,
                },
                used_pct: pct,
                resets_at: w["resets_at"].as_u64(),
                at,
            });
        }
    }
    out
}

fn open_nofollow(p: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut o, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    o.open(p)
}

/// The last `cap` bytes of a regular file (opened once, never through a link) and whether the cut
/// fell inside the file.
pub fn read_tail(p: &Path, cap: u64) -> std::io::Result<(Vec<u8>, bool)> {
    read_tail_file(open_nofollow(p)?, cap)
}

/// [`read_tail`] on a file that is already open (the walk opens each one component-relative).
pub fn read_tail_file(mut f: std::fs::File, cap: u64) -> std::io::Result<(Vec<u8>, bool)> {
    let m = f.metadata()?;
    if !m.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let cut = m.len() > cap;
    if cut {
        f.seek(SeekFrom::Start(m.len() - cap))?;
    }
    let mut b = Vec::new();
    (&mut f).take(cap).read_to_end(&mut b)?;
    Ok((b, cut))
}

/// The most recently MODIFIED rollout files under `root` (`YYYY/MM/DD/rollout-*.jsonl`), newest
/// first, at most [`MAX_FILES_READ`], opened. Date folders are scanned newest first up to
/// [`MAX_SCAN_ENTRIES`] directory entries, and the files are ranked by modification time across
/// all of them: Codex resumes a session by appending to its old rollout, which sits in the
/// folder of the day the session began. `root` may be the user's own symlink; nothing below it
/// is followed (see `rollout_walk`).
pub fn newest_rollouts(root: &Path) -> Vec<std::fs::File> {
    crate::rollout_walk::newest_rollout_files(root, MAX_FILES_READ, MAX_SCAN_ENTRIES)
        .into_iter()
        .map(|x| x.1)
        .collect()
}

/// What the Codex rollout files give at `now`.
#[derive(Debug, Default, Clone)]
pub struct CodexRead {
    pub windows: Vec<Value>,
    pub files_read: usize,
}

/// Where Codex keeps its rollout files: `CODEX_HOME/sessions`, else `<home>/.codex/sessions`.
pub fn codex_sessions_dir(home: &Path, env: &Env) -> PathBuf {
    env.codex_home
        .clone()
        .unwrap_or_else(|| home.join(".codex"))
        .join("sessions")
}

/// The newest reading of each Codex window across the newest rollout files under `root`
/// (`~/.codex/sessions`). A window whose `resets_at` has passed is flagged stale: the figure
/// belongs to a window that has since rolled over.
pub fn read_codex(root: &Path, now: u64) -> CodexRead {
    let mut best: BTreeMap<String, Reading> = BTreeMap::new();
    let mut files_read = 0;
    for f in newest_rollouts(root) {
        let Ok((bytes, cut)) = read_tail_file(f, TAIL_CAP) else {
            continue;
        };
        files_read += 1;
        for r in parse_rollout(&bytes, cut) {
            if best.get(&r.window).is_none_or(|b| r.at >= b.at) {
                best.insert(r.window.clone(), r);
            }
        }
    }
    let windows = best
        .into_values()
        .map(|r| {
            let mut w = window_json(
                "OpenAI",
                &r.window,
                r.used_pct,
                json!(r.resets_at),
                Some(now.saturating_sub(r.at)),
                "codex rollout file",
            );
            if r.resets_at.is_some_and(|t| t <= now) {
                w["stale"] = json!(true);
                w["reset_passed"] = json!(true);
            }
            w
        })
        .collect();
    CodexRead {
        windows,
        files_read,
    }
}

// ---- dsh-hub ----

/// `dsh-hub status --json`, or why it could not be read.
pub fn load_hub() -> Result<Value, String> {
    let p = paths::which("dsh-hub")
        .or_else(|| {
            let p = paths::home().join(".local/bin/dsh-hub");
            paths::is_executable(&p).then_some(p)
        })
        .ok_or_else(|| "dsh-hub not found".to_string())?;
    let argv = vec![
        p.to_string_lossy().into_owned(),
        "status".into(),
        "--json".into(),
    ];
    match proc::run(&argv, Duration::from_secs(8)) {
        Ok(o) if o.success() => serde_json::from_slice::<Value>(&o.stdout)
            .map(|v| sanitize::clean_value(&v))
            .map_err(|e| format!("not JSON: {e}")),
        Ok(o) => Err(if o.timed_out {
            "timed out".into()
        } else {
            format!("exit {:?}", o.code)
        }),
        Err(e) => Err(sanitize::clean_trunc(&e.to_string(), 120)),
    }
}

/// The Anthropic windows of a hub status: the readings, and whether a 5-hour one is among them.
pub fn hub_windows(hub: &Value, now: u64) -> (Vec<Value>, bool, Option<u64>) {
    let plan = &hub["plan"];
    let age = plan["fetchedAt"]
        .as_u64()
        .map(|ms| now.saturating_sub(ms / 1000));
    let mut out = Vec::new();
    let mut five_reported = false;
    for (key, name) in [
        ("fiveHour", "5-hour"),
        ("sevenDay", "weekly"),
        ("sevenDayOpus", "weekly opus"),
        ("sevenDaySonnet", "weekly sonnet"),
        ("scopedWeekly", "weekly"),
    ] {
        let w = &plan[key];
        let Some(p) = w["percent"].as_f64() else {
            continue;
        };
        five_reported |= key == "fiveHour";
        // a scoped window that names no scope stays an unknown scope: it applies to no route
        let label = w["label"].as_str().map(str::trim).filter(|l| !l.is_empty());
        let window = match (key, label) {
            (_, Some(l)) => format!("{name} {l}"),
            ("scopedWeekly", None) => "weekly scoped".to_string(),
            _ => name.to_string(),
        };
        out.push(window_json(
            "Anthropic",
            &window,
            p,
            json!(w["resetsAt"].as_str().and_then(parse_rfc3339)),
            age,
            "dsh-hub status --json",
        ));
    }
    tag_account(&mut out, accounts::hub_identity(hub).as_ref());
    (out, five_reported, age)
}

// ---- the shared collection ----

/// What one collection reads.
pub struct Inputs<'a> {
    /// Readings the caller already holds (the server's live `rate_limit` events).
    pub live: Vec<Value>,
    /// `dsh-hub status --json`, or why it is missing.
    pub hub: Result<&'a Value, Option<&'a str>>,
    /// The user's home directory when the on-disk sources are to be read (Codex's rollout files);
    /// `None` reads no file and lists no provider as unsourced.
    pub disk_home: Option<&'a Path>,
    pub now: u64,
}

#[derive(Debug, Default, Clone)]
pub struct Collected {
    pub windows: Vec<Value>,
    pub missing: Vec<Value>,
    pub sources: Vec<Value>,
}

/// Every plan window, merged: the newest reading of each (provider, window) wins, stale readings
/// are flagged, and each provider with a plan route but no reading is listed with its reason.
pub fn collect(i: &Inputs) -> Collected {
    let now = i.now;
    let mut windows: Vec<Value> = i.live.clone();
    let mut sources = vec![json!({
        "name": "rate_limit events of live sessions", "kind": "plan windows", "gives": "plan window",
        "used": !windows.is_empty(), "note": "kept in memory while aura runs",
        "why": if windows.is_empty() { "No live session has reported a window yet. Events are kept in memory while aura runs." } else { "Latest rate_limit event per window from live sessions." },
    })];
    match i.hub {
        Ok(h) => {
            let (ws, five_reported, age) = hub_windows(h, now);
            let n = ws.len();
            windows.extend(ws);
            sources.push(json!({"name": "dsh-hub status --json", "kind": "plan windows",
                "gives": "plan window", "used": n > 0, "windows": n, "age_s": age,
                "why": if five_reported { "Weekly and 5-hour windows of the Anthropic plan." } else if n > 0 { "Weekly windows of the Anthropic plan. It reports no 5-hour window right now." } else { "Reports no plan window." }}));
        }
        Err(e) => sources.push(
            json!({"name": "dsh-hub status --json", "kind": "plan windows",
            "gives": "plan window", "used": false, "error": e,
            "why": e.map(str::to_string).unwrap_or_else(|| "not read".into())}),
        ),
    }
    if let Some(home) = i.disk_home {
        // the rollouts of the CODEX_HOME that codex runs with (the one identity is read from too)
        let c = read_codex(&codex_sessions_dir(home, &Env::from_process()), now);
        let n = c.windows.len();
        let age = c.windows.iter().filter_map(|w| w["age_s"].as_u64()).min();
        sources.push(json!({"name": "codex rollout files (~/.codex/sessions)", "kind": "plan windows",
            "gives": "plan window", "used": n > 0, "windows": n, "age_s": age, "files_read": c.files_read,
            "why": if n > 0 { "Newest rate_limits reading per window from Codex's own session files." }
                   else { "No recent Codex session file holds a rate_limits reading." }}));
        // A rollout is written by whichever account was signed in when that session ran, and the
        // file does not say which. The reading is left untied (never stamped with whoever is signed
        // in now), so no account is shown another account's percentage.
        let mut cw = c.windows;
        tag_account(&mut cw, None);
        windows.extend(cw);
    }
    let windows = reconcile_windows(windows);
    let has = |p: &str| {
        windows
            .iter()
            .any(|w| providers::canonical_id(w["provider"].as_str().unwrap_or("")) == p)
    };
    let mut missing = Vec::new();
    {
        let p = "Anthropic";
        let has_five = windows
            .iter()
            .any(|w| w["provider"] == p && w["window_id"] == "five_hour");
        if has("anthropic") && !has_five {
            missing.push(
                json!({"provider": p, "provider_label": providers::display_name(p),
                "label": "5 hours \u{b7} all models",
                "reason": "no source reports it right now"}),
            );
        }
    }
    if i.disk_home.is_some() {
        if !has("openai") {
            missing.push(json!({"provider": "OpenAI", "provider_label": "OpenAI",
                "label": "Plan windows",
                "reason": "no recent Codex session file holds a rate_limits reading"}));
        }
        for (id, label, reason) in UNSOURCED {
            if !has(id) {
                missing.push(json!({"provider": label, "provider_label": label,
                    "label": "Plan windows", "reason": reason}));
            }
        }
    }
    Collected {
        windows,
        missing,
        sources,
    }
}

/// The collection for a process with no live sessions (the CLI): the hub and the files.
pub fn collect_local(now: u64) -> Collected {
    let hub = load_hub();
    let err = hub.as_ref().err().cloned();
    let home = paths::home();
    collect(&Inputs {
        live: Vec::new(),
        hub: match &hub {
            Ok(v) => Ok(v),
            Err(_) => Err(err.as_deref()),
        },
        disk_home: Some(&home),
        now,
    })
}

// ---- plan use per route ----

/// The windows of the provider a plan route runs on (`where` is `Anthropic plan`, `OpenAI plan`).
/// With `account`, only the readings taken for that account: a reading tied to another account,
/// or to none, is not this launch's plan use.
pub fn windows_for_where(
    windows: &[Value],
    where_: &str,
    now: u64,
    account: Option<&AccountSel>,
) -> Vec<PlanWindow> {
    let w = where_.trim();
    let name = w.strip_suffix(" plan").unwrap_or(w);
    let id = providers::canonical_id(name);
    windows
        .iter()
        .filter(|x| providers::canonical_id(x["provider"].as_str().unwrap_or("")) == id)
        .filter(|x| match account {
            None => true,
            Some(a) => a.key.as_deref().is_some_and(|k| x["account"]["key"] == k),
        })
        .filter_map(|x| {
            let resets_at = x["resets_at"].as_u64();
            // freshness travels with the reading: the reader's own flag, or a reset time that
            // has passed by `now` (a live event or a saved hub reading ages the same way)
            let reset_passed = x["reset_passed"] == true || resets_at.is_some_and(|t| t <= now);
            Some(PlanWindow {
                window: x["window"].as_str()?.to_string(),
                used_pct: x["used_pct"].as_f64()?,
                resets_at,
                stale: x["stale"] == true || reset_passed,
                reset_passed,
            })
        })
        .collect()
}

/// Unix seconds now.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Providers whose plan windows are read per account (the hub's identity, Codex's id_token).
const ACCOUNT_AWARE: [&str; 2] = ["anthropic", "openai"];

/// What a plan route shows: the text (`5h 5% · week 6%`, `On your plan` when no window applies,
/// or `not reported for <account>` when the route's launch account has no reading) and the window
/// that has hit 100%. `None` for a gateway route, which has no plan.
///
/// `account` is the account a launch of the route would use. A window read for another account
/// is never shown for it.
pub fn route_plan_use(
    r: &Route,
    windows: &[Value],
    now: u64,
    account: Option<&AccountSel>,
) -> Option<(String, Option<Value>)> {
    // a gateway route, or a model the agent sends to another endpoint: no plan window is its
    if r.kind == "gateway" || r.billing == "unknown" {
        return None;
    }
    let provider =
        providers::canonical_id(r.where_.trim().strip_suffix(" plan").unwrap_or(&r.where_));
    let account = account.filter(|_| ACCOUNT_AWARE.contains(&provider.as_str()));
    let used = plan_use(
        &r.model,
        &windows_for_where(windows, &r.where_, now, account),
    );
    let text = match (&used, account) {
        (Some(u), _) => u.text.clone(),
        (None, Some(a)) => format!("not reported for {}", a.label),
        (None, None) => "On your plan".to_string(),
    };
    let limit = used
        .and_then(|u| u.limited)
        .map(|(w, at)| json!({"window": w, "resets_at": at}));
    Some((text, limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_795_000_000;

    fn line(ts: &str, pct: f64, min: u64, reset: u64) -> String {
        format!(
            r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"limit_id":"codex","limit_name":null,"primary":{{"used_percent":{pct},"window_minutes":{min},"resets_at":{reset}}},"secondary":null,"credits":{{"has_credits":true,"unlimited":false,"balance":"1.0"}},"plan_type":"pro"}}}}}}"#
        )
    }

    #[test]
    fn a_real_shaped_line_gives_the_weekly_window() {
        let l = line("2026-11-15T16:36:47.353Z", 5.0, 10080, 1_795_328_102);
        let r = parse_rollout(l.as_bytes(), false);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].window, "weekly");
        assert_eq!(r[0].used_pct, 5.0);
        assert_eq!(r[0].resets_at, Some(1_795_328_102));
        assert_eq!(r[0].at, parse_rfc3339("2026-11-15T16:36:47Z").unwrap());
    }

    #[test]
    fn five_hour_secondary_and_odd_lengths_are_named_only_by_their_minutes() {
        let l = r#"{"timestamp":"2026-11-15T16:00:00Z","payload":{"rate_limits":{"limit_id":"codex","primary":{"used_percent":12.5,"window_minutes":300,"resets_at":9},"secondary":{"used_percent":3,"window_minutes":10080,"resets_at":10}}}}
{"timestamp":"2026-11-15T16:00:01Z","payload":{"rate_limits":{"limit_id":"codex","primary":{"used_percent":1,"window_minutes":45,"resets_at":9}}}}"#;
        let r = parse_rollout(l.as_bytes(), false);
        let names: Vec<_> = r.iter().map(|x| x.window.as_str()).collect();
        assert_eq!(names, ["5-hour", "weekly", "window 45 min"]);
        // a window that starts with 5 but is not the 5-hour one must not look like it
        assert!(!"window 45 min".starts_with('5'));
    }

    #[test]
    fn truncated_and_foreign_lines_missing_fields_and_bad_numbers_are_skipped() {
        let good = line("2026-11-15T16:36:47Z", 5.0, 10080, 1_795_328_102);
        let text = [
            "tail of a cut line rate_limits\"}}".to_string(), // partial head
            good[..good.len() / 2].to_string(),               // truncated mid-JSON
            r#"{"timestamp":"2026-11-15T16:00:00Z","payload":{"rate_limits":null}}"#.into(),
            r#"{"timestamp":"2026-11-15T16:00:00Z","payload":{"rate_limits":{"primary":{"used_percent":4.0}}}}"#.into(), // no length
            r#"{"timestamp":"2026-11-15T16:00:00Z","payload":{"rate_limits":{"primary":{"used_percent":-3,"window_minutes":300}}}}"#.into(),
            r#"{"timestamp":"2026-11-15T16:00:00Z","payload":{"rate_limits":{"primary":{"used_percent":"7","window_minutes":300}}}}"#.into(),
            r#"{"payload":{"rate_limits":{"primary":{"used_percent":4.0,"window_minutes":300}}}}"#.into(), // no timestamp
            r#"{"timestamp":"2026-11-15T16:00:00Z","payload":{"message":"mentions rate_limits only in prose"}}"#.into(),
            good.clone(),
        ]
        .join("\n");
        let r = parse_rollout(text.as_bytes(), true);
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0].used_pct, 5.0);
        // without the head cut the first line is also just skipped (it is not JSON)
        assert_eq!(parse_rollout(text.as_bytes(), false).len(), 1);
        assert!(parse_rollout(&[0xff, 0xfe, b'\n', 0xff], false).is_empty());
    }

    #[test]
    fn a_per_model_limit_is_scoped_by_its_name() {
        let l = r#"{"timestamp":"2026-11-15T16:00:00Z","payload":{"rate_limits":{"limit_id":"codex_spark","limit_name":"Spark","primary":{"used_percent":40,"window_minutes":10080,"resets_at":9}}}}
{"timestamp":"2026-11-15T16:00:00Z","payload":{"rate_limits":{"limit_id":"codex_x","limit_name":null,"primary":{"used_percent":41,"window_minutes":300,"resets_at":9}}}}"#;
        let r = parse_rollout(l.as_bytes(), false);
        assert_eq!(r[0].window, "weekly Spark");
        assert_eq!(r[1].window, "5-hour scoped");
        assert_eq!(window_meta("5-hour scoped").0, "five_hour:unknown");
    }

    fn rollout(root: &Path, day: &str, name: &str, lines: &[String]) -> PathBuf {
        let d = root.join(day);
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join(name);
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        p
    }

    #[test]
    fn the_newest_reading_wins_across_files_and_a_passed_reset_is_stale() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("sessions");
        rollout(
            &root,
            "2026/11/13",
            "rollout-a.jsonl",
            &[
                line("2026-11-13T10:00:00Z", 1.0, 10080, NOW + 5000),
                line("2026-11-15T16:30:00Z", 5.0, 10080, NOW + 5000),
            ],
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        rollout(
            &root,
            "2026/11/15",
            "rollout-b.jsonl",
            &[line("2026-11-15T07:00:00Z", 3.0, 10080, NOW + 5000)],
        );
        let at = parse_rfc3339("2026-11-15T16:30:00Z").unwrap();
        let c = read_codex(&root, at + 60);
        assert_eq!(c.files_read, 2);
        assert_eq!(c.windows.len(), 1);
        let w = &c.windows[0];
        assert_eq!(w["provider"], "OpenAI");
        assert_eq!(
            w["used_pct"], 5.0,
            "the 16:30 line beats the newer FILE's 07:00 line"
        );
        assert_eq!(w["age_s"], 60);
        assert_eq!(w["stale"], false);
        assert_eq!(w["window_id"], "week");
        // the same reading, read after its window reset, is flagged stale
        let late = read_codex(&root, NOW + 6000);
        assert_eq!(late.windows[0]["stale"], true);
        assert_eq!(late.windows[0]["reset_passed"], true);
    }

    #[test]
    fn only_the_tail_of_a_big_file_is_read_and_the_cut_line_is_dropped() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("sessions");
        let filler = "x".repeat(1000);
        let mut lines: Vec<String> = vec![line("2026-11-15T01:00:00Z", 9.0, 10080, NOW + 5000)];
        lines.extend((0..700).map(|_| format!("{{\"pad\":\"{filler}\"}}")));
        lines.push(line("2026-11-15T02:00:00Z", 6.0, 10080, NOW + 5000));
        let p = rollout(&root, "2026/11/15", "rollout-big.jsonl", &lines);
        assert!(std::fs::metadata(&p).unwrap().len() > TAIL_CAP);
        let (b, cut) = read_tail(&p, TAIL_CAP).unwrap();
        assert!(cut && b.len() as u64 <= TAIL_CAP);
        let c = read_codex(&root, NOW);
        assert_eq!(c.windows[0]["used_pct"], 6.0);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_never_followed() {
        use std::os::unix::fs::symlink;
        let t = tempfile::tempdir().unwrap();
        let outside = t.path().join("outside");
        rollout(
            &outside,
            "2026/11/15",
            "rollout-x.jsonl",
            &[line("2026-11-15T02:00:00Z", 77.0, 10080, NOW)],
        );
        // the sessions folder ITSELF may be the user's own link (dotfile managers do this): it is
        // resolved once and read; only what is below it is never followed
        symlink(&outside, t.path().join("sessions")).unwrap();
        assert_eq!(
            read_codex(&t.path().join("sessions"), NOW).windows.len(),
            1,
            "a symlinked root is the user's choice"
        );
        // a day folder is a link
        let root = t.path().join("real");
        std::fs::create_dir_all(root.join("2026/11")).unwrap();
        symlink(outside.join("2026/11/15"), root.join("2026/11/15")).unwrap();
        assert!(read_codex(&root, NOW).windows.is_empty());
        // a rollout file is a link
        let d = root.join("2026/11/16");
        std::fs::create_dir_all(&d).unwrap();
        symlink(
            outside.join("2026/11/15/rollout-x.jsonl"),
            d.join("rollout-l.jsonl"),
        )
        .unwrap();
        assert!(read_codex(&root, NOW).windows.is_empty());
        // and a direct read of a link is refused
        assert!(read_tail(&d.join("rollout-l.jsonl"), 100).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_year_month_day_or_file_below_the_root_is_skipped() {
        use std::os::unix::fs::symlink;
        let t = tempfile::tempdir().unwrap();
        let outside = t.path().join("outside");
        rollout(
            &outside,
            "2026/11/15",
            "rollout-x.jsonl",
            &[line("2026-11-15T02:00:00Z", 77.0, 10080, NOW)],
        );
        let root = t.path().join("real");
        std::fs::create_dir_all(&root).unwrap();
        // a symlinked YEAR folder
        symlink(outside.join("2026"), root.join("2026")).unwrap();
        assert!(read_codex(&root, NOW).windows.is_empty());
        std::fs::remove_file(root.join("2026")).unwrap();
        // a symlinked MONTH folder
        std::fs::create_dir_all(root.join("2026")).unwrap();
        symlink(outside.join("2026/11"), root.join("2026/11")).unwrap();
        assert!(read_codex(&root, NOW).windows.is_empty());
        std::fs::remove_file(root.join("2026/11")).unwrap();
        // a symlinked DAY folder
        std::fs::create_dir_all(root.join("2026/11")).unwrap();
        symlink(outside.join("2026/11/15"), root.join("2026/11/15")).unwrap();
        assert!(read_codex(&root, NOW).windows.is_empty());
        std::fs::remove_file(root.join("2026/11/15")).unwrap();
        // a symlinked rollout FILE inside a real day folder
        std::fs::create_dir_all(root.join("2026/11/15")).unwrap();
        symlink(
            outside.join("2026/11/15/rollout-x.jsonl"),
            root.join("2026/11/15/rollout-l.jsonl"),
        )
        .unwrap();
        assert!(read_codex(&root, NOW).windows.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_swapped_for_a_link_after_it_was_opened_does_not_redirect_reads() {
        use std::os::unix::fs::symlink;
        let t = tempfile::tempdir().unwrap();
        let outside = t.path().join("outside");
        rollout(
            &outside,
            "d",
            "rollout-evil.jsonl",
            &[line("2026-11-15T02:00:00Z", 99.0, 10080, NOW)],
        );
        let root = t.path().join("root");
        rollout(
            &root,
            "2026/11/15",
            "rollout-ok.jsonl",
            &[line("2026-11-15T01:00:00Z", 5.0, 10080, NOW)],
        );
        // hold the day directory the way the walk does, then swap its path for a link
        let h = crate::rollout_walk::newest_rollout_files(&root, 6, 4000);
        assert_eq!(h.len(), 1);
        let day = root.join("2026/11/15");
        std::fs::rename(&day, root.join("2026/11/15-moved")).unwrap();
        symlink(outside.join("d"), &day).unwrap();
        // the file opened component-relative still reads the REAL rollout
        let (b, _) = read_tail_file(h.into_iter().next().unwrap().1, TAIL_CAP).unwrap();
        assert!(String::from_utf8(b).unwrap().contains("\"used_percent\":5"));
    }

    #[test]
    fn a_rollout_modified_in_the_eighth_newest_folder_beats_older_readings() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("sessions");
        // the old session's folder (day 01) comes first alphabetically but is the OLDEST by date;
        // seven newer day folders hold untouched, older-reading rollouts
        let resumed = rollout(
            &root,
            "2026/11/01",
            "rollout-resumed.jsonl",
            &[line("2026-11-01T01:00:00Z", 10.0, 10080, NOW + 5000)],
        );
        for d in 2..=9 {
            rollout(
                &root,
                &format!("2026/11/{d:02}"),
                "rollout-n.jsonl",
                &[line(
                    &format!("2026-11-{d:02}T01:00:00Z"),
                    20.0 + d as f64,
                    10080,
                    NOW + 5000,
                )],
            );
        }
        // make every newer file old, then resume (append to) the eighth-newest one
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400 * 5);
        for d in 2..=9 {
            let f = std::fs::File::options()
                .write(true)
                .open(root.join(format!("2026/11/{d:02}/rollout-n.jsonl")))
                .unwrap();
            f.set_modified(old).unwrap();
        }
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&resumed)
            .unwrap();
        use std::io::Write;
        writeln!(
            f,
            "{}",
            line("2026-11-15T16:00:00Z", 55.0, 10080, NOW + 5000)
        )
        .unwrap();
        drop(f);
        let c = read_codex(&root, parse_rfc3339("2026-11-15T16:01:00Z").unwrap());
        assert_eq!(c.windows.len(), 1);
        assert_eq!(
            c.windows[0]["used_pct"], 55.0,
            "the freshly modified old-folder rollout must win"
        );
    }

    #[test]
    fn an_expired_full_reading_is_not_a_limit_and_is_labelled_stale() {
        let reg = crate::registry::Registry::builtin().unwrap();
        let codex = crate::routes::routes_for(reg.get("codex").unwrap(), &[]);
        let r = codex.routes.iter().find(|r| r.kind == "plan").unwrap();
        // a saved 100% reading whose reset passed 1000 s ago, read back from a rollout file
        let t = tempfile::tempdir().unwrap();
        rollout(
            &t.path().join(".codex/sessions"),
            "2026/11/15",
            "rollout-a.jsonl",
            &[line("2026-11-15T16:00:00Z", 100.0, 10080, NOW - 1000)],
        );
        let c = collect(&Inputs {
            live: vec![],
            hub: Err(Some("x")),
            disk_home: Some(t.path()),
            now: NOW,
        });
        let (text, limit) = route_plan_use(r, &c.windows, NOW, None).unwrap();
        assert!(
            limit.is_none(),
            "an expired reading disabled the route: {limit:?}"
        );
        assert!(text.contains("100%") && text.contains("stale"), "{text}");
        // the same reading before its reset is a real limit, labelled by age only when old
        let before = collect(&Inputs {
            live: vec![],
            hub: Err(Some("x")),
            disk_home: Some(t.path()),
            now: NOW - 2000,
        });
        let (_, limit) = route_plan_use(r, &before.windows, NOW - 2000, None).unwrap();
        assert_eq!(limit.unwrap()["window"], "weekly");
        // a live reading with no reader flag but a passed resets_at behaves the same
        let live = vec![window_json(
            "OpenAI",
            "weekly",
            100.0,
            json!(NOW - 5),
            Some(1),
            "rate_limit event",
        )];
        let (text, limit) = route_plan_use(r, &live, NOW, None).unwrap();
        assert!(limit.is_none() && text.contains("stale"), "{text}");
    }

    #[test]
    fn a_missing_root_or_an_empty_one_reads_nothing() {
        let t = tempfile::tempdir().unwrap();
        assert!(read_codex(&t.path().join("none"), NOW).windows.is_empty());
        assert!(read_codex(t.path(), NOW).windows.is_empty());
    }

    fn w(provider: &str, window: &str, pct: f64, age: Option<u64>, source: &str) -> Value {
        json!({"provider": provider, "window": window, "used_pct": pct, "age_s": age, "source": source})
    }

    #[test]
    fn the_newest_reading_of_each_window_wins_across_live_events_the_hub_and_files() {
        let out = reconcile_windows(vec![
            w("Anthropic", "5-hour", 80.0, Some(3600), "rate_limit event"),
            w(
                "Anthropic",
                "5-hour",
                12.0,
                Some(30),
                "dsh-hub status --json",
            ),
            w("Anthropic", "weekly", 11.0, None, "dsh-hub status --json"),
            w("Anthropic", "weekly", 10.0, Some(5), "rate_limit event"),
            w("OpenAI", "weekly", 9.0, Some(7000), "rate_limit event"),
            w("codex", "weekly", 5.0, Some(60), "codex rollout file"),
        ]);
        assert_eq!(out.len(), 3);
        let find = |p: &str, win: &str| {
            out.iter()
                .find(|x| x["provider"] == p && x["window"] == win)
                .unwrap()
        };
        assert_eq!(find("Anthropic", "5-hour")["used_pct"], 12.0);
        assert_eq!(find("Anthropic", "weekly")["used_pct"], 10.0);
        // a spelling of the same provider is one provider: the fresh file reading beats the old live one
        assert_eq!(
            out.iter()
                .filter(|x| providers::canonical_id(x["provider"].as_str().unwrap()) == "openai")
                .count(),
            1
        );
        assert_eq!(
            out.iter().find(|x| x["used_pct"] == 5.0).unwrap()["source"],
            "codex rollout file"
        );
    }

    #[test]
    fn account_a_at_100_percent_is_never_shown_for_account_b() {
        let t = tempfile::tempdir().unwrap();
        // the rollout was written while account A was signed in; B is signed in now
        rollout(
            &t.path().join(".codex/sessions"),
            "2026/11/15",
            "rollout-a.jsonl",
            &[line("2026-11-15T16:30:00Z", 100.0, 10080, NOW + 5000)],
        );
        let now = parse_rfc3339("2026-11-15T16:31:00Z").unwrap();
        let c = collect(&Inputs {
            live: vec![],
            hub: Err(Some("x")),
            disk_home: Some(t.path()),
            now,
        });
        let w = c
            .windows
            .iter()
            .find(|x| x["provider"] == "OpenAI")
            .unwrap();
        assert_eq!(w["used_pct"], 100.0);
        assert!(
            w["account"].is_null(),
            "a rollout reading is not stamped with the current login: {w}"
        );
        let b = AccountSel {
            key: Some("email:b@example.test".into()),
            label: "B".into(),
        };
        let r = Route {
            agent: "codex".into(),
            id: "default".into(),
            kind: "plan",
            model: "gpt".into(),
            where_: "OpenAI plan".into(),
            label: "x".into(),
            where_note: String::new(),
            billing: "plan".into(),
            group: None,
            ctx: None,
            vision: None,
            reasoning: None,
            cost_per_token: None,
            api_base: None,
            upstream: None,
            source: "t".into(),
        };
        let (text, limit) = route_plan_use(&r, &c.windows, now, Some(&b)).unwrap();
        assert_eq!(text, "not reported for B");
        assert!(limit.is_none());
    }

    #[test]
    fn rollouts_are_read_from_the_codex_home_identity_is_read_from() {
        let env = Env {
            codex_home: Some(PathBuf::from("/elsewhere/codex")),
            ..Env::default()
        };
        assert_eq!(
            codex_sessions_dir(Path::new("/home/u"), &env),
            PathBuf::from("/elsewhere/codex/sessions")
        );
        assert_eq!(
            codex_sessions_dir(Path::new("/home/u"), &Env::default()),
            PathBuf::from("/home/u/.codex/sessions")
        );
    }

    #[test]
    fn collect_merges_the_sources_and_lists_every_unsourced_provider() {
        let t = tempfile::tempdir().unwrap();
        rollout(
            &t.path().join(".codex/sessions"),
            "2026/11/15",
            "rollout-a.jsonl",
            &[line("2026-11-15T16:30:00Z", 5.0, 10080, NOW + 5000)],
        );
        let now = parse_rfc3339("2026-11-15T16:31:00Z").unwrap();
        let hub = json!({"plan": {"fetchedAt": (now - 10) * 1000, "sevenDay": {"percent": 40.0, "resetsAt": "2026-11-20T00:00:00Z"}}});
        let c = collect(&Inputs {
            live: vec![],
            hub: Ok(&hub),
            disk_home: Some(t.path()),
            now,
        });
        let provs: Vec<_> = c
            .windows
            .iter()
            .map(|x| x["provider"].as_str().unwrap())
            .collect();
        assert!(
            provs.contains(&"Anthropic") && provs.contains(&"OpenAI"),
            "{provs:?}"
        );
        // every unsourced provider is listed with a non-empty reason; OpenAI and Anthropic's weekly are not "missing"
        let m: Vec<_> = c
            .missing
            .iter()
            .map(|x| x["provider"].as_str().unwrap())
            .collect();
        for p in ["Moonshot", "xAI", "GitHub", "Alibaba", "Google", "Meta"] {
            assert!(m.contains(&p), "{p} missing from {m:?}");
        }
        assert!(!m.contains(&"OpenAI"));
        assert!(c
            .missing
            .iter()
            .all(|x| !x["reason"].as_str().unwrap().is_empty()));
        assert!(
            c.sources
                .iter()
                .any(|s| s["name"].as_str().unwrap().starts_with("codex rollout")
                    && s["used"] == true)
        );
        // with no disk home nothing is read and no provider is claimed unsourced
        let n = collect(&Inputs {
            live: vec![],
            hub: Ok(&hub),
            disk_home: None,
            now,
        });
        assert!(n.windows.iter().all(|x| x["provider"] == "Anthropic"));
        assert_eq!(n.missing.len(), 1); // Anthropic 5-hour only
    }

    #[test]
    fn a_provider_with_a_reading_is_never_listed_as_unsourced() {
        let t = tempfile::tempdir().unwrap();
        let live = vec![window_json(
            "Moonshot",
            "weekly",
            20.0,
            json!(null),
            Some(5),
            "rate_limit event",
        )];
        let c = collect(&Inputs {
            live,
            hub: Err(Some("x")),
            disk_home: Some(t.path()),
            now: NOW,
        });
        assert!(c.missing.iter().all(|x| x["provider"] != "Moonshot"));
        assert!(c.missing.iter().any(|x| x["provider"] == "OpenAI"));
    }

    #[test]
    fn route_plan_use_matches_the_route_provider_and_gateway_routes_have_none() {
        let ws = vec![
            window_json(
                "OpenAI",
                "weekly",
                5.0,
                json!(NOW + 5000),
                Some(1),
                "codex rollout file",
            ),
            window_json(
                "Anthropic",
                "weekly",
                77.0,
                json!(NOW + 5000),
                Some(1),
                "dsh-hub status --json",
            ),
        ];
        let pw = windows_for_where(&ws, "OpenAI plan", NOW - 100, None);
        assert_eq!(pw.len(), 1);
        assert_eq!(pw[0].used_pct, 5.0);
        assert_eq!(plan_use("GPT-6", &pw).unwrap().text, "week 5%");
        assert!(windows_for_where(&ws, "Moonshot plan", NOW - 100, None).is_empty());
        assert_eq!(
            windows_for_where(&ws, "Anthropic plan", NOW - 100, None)[0].used_pct,
            77.0
        );
    }

    #[test]
    fn the_codex_plan_route_shows_its_weekly_use_and_a_kimi_route_shows_none() {
        let reg = crate::registry::Registry::builtin().unwrap();
        let ws = vec![window_json(
            "OpenAI",
            "weekly",
            5.0,
            json!(NOW),
            Some(1),
            "codex rollout file",
        )];
        let codex = crate::routes::routes_for(reg.get("codex").unwrap(), &[]);
        let r = codex.routes.iter().find(|r| r.kind == "plan").unwrap();
        let (text, limit) = route_plan_use(r, &ws, NOW - 100, None).unwrap();
        assert_eq!(text, "week 5%");
        assert!(limit.is_none());
        let full = vec![window_json(
            "OpenAI",
            "weekly",
            100.0,
            json!(NOW),
            Some(1),
            "codex rollout file",
        )];
        let (_, limit) = route_plan_use(r, &full, NOW - 100, None).unwrap();
        assert_eq!(limit.unwrap()["window"], "weekly");
        let kimi = crate::routes::routes_for(reg.get("kimi").unwrap(), &[]);
        let k = kimi.routes.iter().find(|r| r.kind == "plan").unwrap();
        assert_eq!(
            route_plan_use(k, &ws, NOW - 100, None).unwrap().0,
            "On your plan"
        );
    }

    fn ident(email: &str, plan: &str) -> Identity {
        Identity::new(
            Some(email.into()),
            Some("Fake".into()),
            None,
            Some(plan.into()),
            None,
        )
        .unwrap()
    }

    fn tagged(provider: &str, window: &str, pct: f64, who: &Identity) -> Value {
        let mut w = [window_json(
            provider,
            window,
            pct,
            json!(NOW + 9000),
            Some(1),
            "t",
        )];
        tag_account(&mut w, Some(who));
        w[0].clone()
    }

    fn sel(i: &Identity) -> AccountSel {
        AccountSel {
            key: Some(i.key()),
            label: i.label(),
        }
    }

    #[test]
    fn a_route_shows_the_window_of_the_account_it_would_launch_with() {
        let hub = ident("hub@example.test", "Team");
        let login = ident("login@example.test", "Ultra");
        let ws = vec![tagged("Anthropic", "weekly", 6.0, &hub)];
        let reg = crate::registry::Registry::builtin().unwrap();
        let rs = crate::routes::routes_for(reg.get("claude").unwrap(), &[]);
        let r = rs.routes.iter().find(|r| r.kind == "plan").unwrap();
        // the hub's account: its own week
        assert_eq!(
            route_plan_use(r, &ws, NOW - 100, Some(&sel(&hub)))
                .unwrap()
                .0,
            "week 6%"
        );
        // another account launches: the hub's 6% is NOT shown for it
        let (text, limit) = route_plan_use(r, &ws, NOW - 100, Some(&sel(&login))).unwrap();
        assert_eq!(text, "not reported for Fake (Ultra)");
        assert!(limit.is_none());
    }

    #[test]
    fn switching_the_codex_login_from_a_to_b_never_shows_a_reading_for_b() {
        let home = tempfile::tempdir().unwrap();
        let login = |ws: &str| {
            let p = home.path().join(".codex/auth.json");
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(
                p,
                format!(r#"{{"auth_mode":"chatgpt","tokens":{{"account_id":"{ws}"}}}}"#),
            )
            .unwrap();
        };
        let reg = crate::registry::Registry::builtin().unwrap();
        let m = reg.get("codex").unwrap();
        let who = |ws: &str| {
            login(ws);
            accounts::resolve_named(m, None, home.path(), &Env::default(), None)
        };
        // A is signed in: a reading is taken for A at 100%
        let a = who("ws-a");
        let mut ws = vec![window_json(
            "OpenAI",
            "weekly",
            100.0,
            json!(NOW + 9000),
            Some(1),
            "t",
        )];
        tag_account(&mut ws, a.identity.as_ref());
        let rs = crate::routes::routes_for(m, &[]);
        let r = rs.routes.iter().find(|r| r.kind == "plan").unwrap();
        let (text, limit) = route_plan_use(r, &ws, NOW - 100, Some(&a.sel())).unwrap();
        assert_eq!(text, "week 100%");
        assert!(limit.is_some(), "A's own reading is shown for A");
        // the login switches to B (a different workspace)
        let b = who("ws-b");
        assert_ne!(a.key(), b.key());
        let (text, limit) = route_plan_use(r, &ws, NOW - 100, Some(&b.sel())).unwrap();
        assert_eq!(text, format!("not reported for {}", b.label()));
        assert!(limit.is_none(), "A's 100% must not block B");
        assert!(!text.contains("100"), "{text}");
    }

    #[test]
    fn a_limit_read_for_another_account_does_not_block_this_one() {
        let hub = ident("hub@example.test", "Team");
        let login = ident("login@example.test", "Ultra");
        let ws = vec![tagged("Anthropic", "weekly", 100.0, &hub)];
        let reg = crate::registry::Registry::builtin().unwrap();
        let rs = crate::routes::routes_for(reg.get("claude").unwrap(), &[]);
        let r = rs.routes.iter().find(|r| r.kind == "plan").unwrap();
        assert!(route_plan_use(r, &ws, NOW - 100, Some(&sel(&hub)))
            .unwrap()
            .1
            .is_some());
        assert!(route_plan_use(r, &ws, NOW - 100, Some(&sel(&login)))
            .unwrap()
            .1
            .is_none());
    }

    #[test]
    fn an_api_key_launch_has_no_account_so_no_plan_window_applies() {
        let hub = ident("hub@example.test", "Team");
        let ws = vec![tagged("Anthropic", "weekly", 6.0, &hub)];
        let reg = crate::registry::Registry::builtin().unwrap();
        let rs = crate::routes::routes_for(reg.get("claude").unwrap(), &[]);
        let r = rs.routes.iter().find(|r| r.kind == "plan").unwrap();
        let key = AccountSel {
            key: None,
            label: "API key".into(),
        };
        assert_eq!(
            route_plan_use(r, &ws, NOW - 100, Some(&key)).unwrap().0,
            "not reported for API key"
        );
    }

    #[test]
    fn untied_windows_never_match_a_known_account() {
        let who = ident("a@example.test", "Pro");
        let ws = vec![window_json(
            "Anthropic",
            "weekly",
            9.0,
            json!(NOW + 9000),
            Some(1),
            "t",
        )];
        assert!(windows_for_where(&ws, "Anthropic plan", NOW - 100, Some(&sel(&who))).is_empty());
        assert_eq!(
            windows_for_where(&ws, "Anthropic plan", NOW - 100, None).len(),
            1
        );
    }

    #[test]
    fn two_accounts_of_one_provider_keep_their_own_newest_reading() {
        let a = ident("a@example.test", "Team");
        let b = ident("b@example.test", "Ultra");
        let ws = reconcile_windows(vec![
            tagged("Anthropic", "weekly", 6.0, &a),
            tagged("Anthropic", "weekly", 40.0, &b),
        ]);
        assert_eq!(ws.len(), 2);
    }

    #[test]
    fn hub_windows_are_tied_to_the_hubs_signed_in_account() {
        let hub = json!({"identity": {"email": "Hub@Example.test", "org": "Lab", "plan": "Team"},
            "plan": {"fetchedAt": (NOW - 5) * 1000, "sevenDay": {"percent": 6, "resetsAt": "2026-11-20T04:00:00+00:00"}}});
        let (ws, _, _) = hub_windows(&hub, NOW);
        let who = accounts::hub_identity(&hub).unwrap();
        assert_eq!(ws[0]["account"]["key"], who.key());
        assert_eq!(ws[0]["account"]["label"], "Lab (Team)");
    }
}

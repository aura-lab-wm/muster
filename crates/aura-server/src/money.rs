//! `/money`: charged amounts from ledgers only. Estimates are flagged and kept apart.
//!
//! Ledgers: aura's own `turns.jsonl` rows (charged only for metered routes, and only when the
//! row is not an estimate) and the meter (`agent-patcher quota report --json`, today only).
//! Plan windows come from the latest `rate_limit` events and, when present, `dsh-hub status
//! --json`. Balances are read from the meter's own `balance-live.json` (a local file; no provider
//! API is called from here). Nothing here is computed from a price table.
//!
//! Every breakdown (agent, provider, billing) sums to the charged total: what the meter charged
//! outside any aura session is its own "outside aura" row, never silently dropped.

use crate::api::blocking;
use crate::live::{self, group_of_route_id};
use crate::recent::{self, Rec};
use crate::util::{
    bad, local_offset_secs, midnight_at, now_secs, parse_rfc3339, rfc3339, ApiResult,
};
use crate::AppState;
use aura_core::providers;
use aura_core::{paths, proc, sanitize};
use axum::extract::{Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// A reading older than this is flagged stale.
pub const STALE_S: u64 = 15 * 60;
/// The key of the agent row for charges that belong to no aura session.
pub const OUTSIDE: &str = "outside aura";

#[derive(Clone, Default)]
pub struct Tools {
    pub meter: Option<Value>,
    pub meter_error: Option<String>,
    pub hub: Option<Value>,
    pub hub_error: Option<String>,
}

fn run_json(argv: Vec<String>, t: u64) -> Result<Value, String> {
    match proc::run(&argv, Duration::from_secs(t)) {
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

fn load_tools() -> Tools {
    let mut t = Tools::default();
    match aura_core::patcher::locate() {
        Some(p) => {
            let argv = vec![
                p.to_string_lossy().into_owned(),
                "quota".into(),
                "report".into(),
                "--json".into(),
            ];
            match run_json(argv, 15) {
                Ok(v) => t.meter = Some(v),
                Err(e) => t.meter_error = Some(e),
            }
        }
        None => t.meter_error = Some("agent-patcher not found".into()),
    }
    let hub = paths::which("dsh-hub").or_else(|| {
        let p = paths::home().join(".local/bin/dsh-hub");
        paths::is_executable(&p).then_some(p)
    });
    match hub {
        Some(p) => {
            let argv = vec![
                p.to_string_lossy().into_owned(),
                "status".into(),
                "--json".into(),
            ];
            match run_json(argv, 8) {
                Ok(v) => t.hub = Some(v),
                Err(e) => t.hub_error = Some(e),
            }
        }
        None => t.hub_error = Some("dsh-hub not found".into()),
    }
    t
}

fn load_balances() -> Option<Value> {
    let p = paths::home().join(".config/rocco/meter/balance-live.json");
    // a small local file the meter writes; refuse anything large rather than read it whole
    let md = std::fs::metadata(&p).ok()?;
    if !md.is_file() || md.len() > 256 * 1024 {
        return None;
    }
    serde_json::from_slice(&std::fs::read(&p).ok()?).ok()
}

fn provider_of(agent: &str, route: Option<&str>) -> String {
    if let Some(g) = route.and_then(group_of_route_id) {
        return providers::canonical_id(g);
    }
    providers::canonical_id(agent)
}

fn add(m: &mut BTreeMap<String, f64>, k: &str, v: f64) {
    *m.entry(k.to_string()).or_insert(0.0) += v;
}

fn sum(m: &BTreeMap<String, f64>) -> f64 {
    m.values().sum()
}

fn billing_label(b: &str) -> &str {
    match b {
        "plan" => "Plan",
        "metered" => "Metered",
        "gpu" => "GPU server",
        "local" => "This Mac",
        "free" => "Free",
        "unpriced" => "Unpriced",
        other => other,
    }
}

fn rows_of(
    m: &BTreeMap<String, f64>,
    label: impl Fn(&str) -> String,
    note: impl Fn(&str) -> Option<String>,
) -> Vec<Value> {
    let mut v: Vec<(&String, &f64)> = m.iter().collect();
    v.sort_by(|a, b| b.1.partial_cmp(a.1).unwrap_or(std::cmp::Ordering::Equal));
    v.into_iter()
        .map(|(k, x)| json!({"id": k, "label": label(k), "usd": x, "note": note(k)}))
        .collect()
}

/// The display form and a stable id of a plan window, from the label `live::window_label` gives
/// (`5-hour`, `weekly`, `weekly opus`, `weekly Fable`).
pub fn window_meta(w: &str) -> (String, String) {
    let l = w.trim();
    let lower = l.to_lowercase();
    let cap = |s: &str| {
        let mut c = s.chars();
        c.next()
            .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
            .unwrap_or_default()
    };
    let scope = |rest: &str| {
        let r: Vec<&str> = rest
            .split_whitespace()
            .filter(|x| !x.eq_ignore_ascii_case("scoped"))
            .collect();
        r.join(" ")
    };
    let (base, rest) = if let Some(r) = lower.strip_prefix("5-hour") {
        ("five_hour", &l[l.len() - r.len()..])
    } else if let Some(r) = lower.strip_prefix("weekly") {
        ("week", &l[l.len() - r.len()..])
    } else {
        return (lower.replace(' ', "_"), cap(l));
    };
    let rest = scope(rest);
    let head = if base == "five_hour" {
        "5 hours"
    } else {
        "Week"
    };
    if rest.is_empty() {
        (base.to_string(), format!("{head} \u{b7} all models"))
    } else {
        (
            format!("{base}:{}", rest.to_lowercase()),
            format!("{head} \u{b7} {}", cap(&rest)),
        )
    }
}

fn window_json(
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

#[derive(Deserialize)]
pub struct MoneyQ {
    since: Option<String>,
}

/// Everything `compute` reads, so a test can hand it fixture ledgers and a fixed clock.
pub struct Input<'a> {
    pub rec: &'a BTreeMap<String, Rec>,
    pub tools: &'a Tools,
    pub balances: Option<Value>,
    pub live_windows: Vec<Value>,
    pub since: &'a str,
    pub now: u64,
    /// Seconds east of UTC.
    pub offset: i64,
}

pub fn compute(i: &Input) -> Result<Value, String> {
    let (since, now) = (i.since, i.now);
    let midnight = midnight_at(now, i.offset);
    let cutoff = match since {
        "today" => midnight,
        "7d" => now.saturating_sub(7 * 86400),
        _ => return Err("since must be today or 7d".into()),
    };
    let tools = i.tools;
    let hist_start = midnight.saturating_sub(6 * 86400);
    let (mut h_charged, mut h_est) = ([0.0f64; 7], [0.0f64; 7]);

    let (mut rows, mut est_total) = (0u64, 0.0);
    // charged rows before today (aura's turn rows only) and today's (the meter may replace them)
    type Maps = (
        BTreeMap<String, f64>,
        BTreeMap<String, f64>,
        BTreeMap<String, f64>,
    );
    let (mut earlier, mut today): (Maps, Maps) = (Default::default(), Default::default());
    let (mut aura_earlier, mut aura_today) = (0.0, 0.0);
    for r in i.rec.values() {
        let l = &r.launch;
        let (agent, route) = (l["agent"].as_str().unwrap_or("?"), l["route"].as_str());
        let billing = recent::billing_of(l);
        for t in &r.turns {
            let Some(ts) = t["ts"].as_str().and_then(parse_rfc3339) else {
                continue;
            };
            let Some(c) = t["cost_usd"].as_f64() else {
                if ts >= cutoff {
                    rows += 1;
                }
                continue;
            };
            let charged = billing == "metered" && t["est"] != json!(true);
            if ts >= hist_start {
                let d = (((ts - hist_start) / 86400) as usize).min(6);
                if charged {
                    h_charged[d] += c;
                } else {
                    h_est[d] += c;
                }
            }
            if ts < cutoff {
                continue;
            }
            rows += 1;
            if charged {
                let (m, sum_) = if ts >= midnight {
                    (&mut today, &mut aura_today)
                } else {
                    (&mut earlier, &mut aura_earlier)
                };
                *sum_ += c;
                add(&mut m.0, agent, c);
                add(&mut m.1, &provider_of(agent, route), c);
                add(&mut m.2, billing, c);
            } else {
                est_total += c;
            }
        }
    }

    let mut sources = vec![json!({
        "name": "aura turns.jsonl", "kind": "ledger", "gives": "ledger", "used": true, "rows": rows,
        "note": "charged = metered routes with a non-estimate cost; every other cost is an estimate",
        "why": "Charged = metered routes with a non-estimate cost. Every other cost is an estimate.",
    })];
    let mut outside = Value::Null;
    let mut meter_meta = Value::Null;
    let meter_today = tools
        .meter
        .as_ref()
        .and_then(|m| m["global"]["spent_usd"].as_f64());
    // today's block: aura's rows, or the meter (ledger of record) with the rest as "outside aura"
    let mut total_today = aura_today;
    match &tools.meter {
        Some(m) => {
            let spent = meter_today.unwrap_or(0.0);
            // adding the meter and aura's rows would count the same spend twice
            let mut prov = BTreeMap::new();
            for p in m["providers"].as_array().into_iter().flatten() {
                if let (Some(id), Some(s)) = (p["id"].as_str(), p["spent_usd"].as_f64()) {
                    if s > 0.0 {
                        add(&mut prov, &providers::canonical_id(id), s);
                    }
                }
            }
            total_today = spent.max(aura_today).max(sum(&prov));
            let resid = total_today - sum(&prov);
            if resid > 1e-9 {
                add(&mut prov, "unattributed", resid);
            }
            today.1 = prov;
            today.2.clear();
            if total_today > 0.0 {
                add(&mut today.2, "metered", total_today);
            }
            let out = total_today - aura_today;
            if out > 1e-9 {
                add(&mut today.0, OUTSIDE, out);
                outside = json!({"usd": out, "ledger": "agent-patcher meter",
                    "note": "charged by the meter to calls that belong to no aura session"});
            }
            let at = m["generated_at"].as_str().and_then(parse_rfc3339);
            sources.push(json!({
                "name": "agent-patcher quota report --json", "kind": "ledger", "gives": "ledger", "used": true,
                "covers": "today (the meter's own day)", "day": m["day"],
                "generated_at": m["generated_at"], "age_s": at.map(|a| now.saturating_sub(a)),
                "note": "today's total and by_provider/by_billing come from the meter; by_agent is attributed from aura's turn rows",
                "why": if since == "today" { "Ledger of record for metered spend today. Spend with no aura session is shown as Outside aura." }
                       else { "Ledger of record for today only; earlier days come from aura's turn rows." },
            }));
            meter_meta = json!({
                "day": m["day"], "spent_usd": spent, "providers": m["providers"],
                "caps_env": m["gateway"]["caps_env"],
            });
        }
        None => sources.push(json!({
            "name": "agent-patcher quota report --json", "kind": "ledger", "gives": "ledger", "used": false,
            "error": tools.meter_error,
            "why": tools.meter_error.clone().unwrap_or_else(|| "not read".into()),
        })),
    }
    let (mut by_agent, mut by_provider, mut by_billing) = today;
    let mut total = total_today;
    if since == "7d" {
        total += aura_earlier;
        for (dst, src) in [
            (&mut by_agent, earlier.0),
            (&mut by_provider, earlier.1),
            (&mut by_billing, earlier.2),
        ] {
            for (k, v) in src {
                add(dst, &k, v);
            }
        }
    }

    // plan windows: the latest rate_limit events, then the hub
    let mut windows: Vec<Value> = i.live_windows.clone();
    sources.push(json!({
        "name": "rate_limit events of live sessions", "kind": "plan windows", "gives": "plan window",
        "used": !windows.is_empty(), "note": "kept in memory while aura runs",
        "why": if windows.is_empty() { "No live session has reported a window yet. Events are kept in memory while aura runs." } else { "Latest rate_limit event per window from live sessions." },
    }));
    match &tools.hub {
        Some(h) => {
            let plan = &h["plan"];
            let age = plan["fetchedAt"]
                .as_u64()
                .map(|ms| now.saturating_sub(ms / 1000));
            let mut n = 0;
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
                n += 1;
                five_reported |= key == "fiveHour";
                let window = match w["label"].as_str() {
                    Some(l) => format!("{name} {l}"),
                    None => name.to_string(),
                };
                windows.push(window_json(
                    "Anthropic",
                    &window,
                    p,
                    json!(w["resetsAt"].as_str().and_then(parse_rfc3339)),
                    age,
                    "dsh-hub status --json",
                ));
            }
            sources.push(json!({"name": "dsh-hub status --json", "kind": "plan windows",
                "gives": "plan window", "used": n > 0, "windows": n, "age_s": age,
                "why": if five_reported { "Weekly and 5-hour windows of the Anthropic plan." } else if n > 0 { "Weekly windows of the Anthropic plan. It reports no 5-hour window right now." } else { "Reports no plan window." }}));
        }
        None => sources.push(
            json!({"name": "dsh-hub status --json", "kind": "plan windows",
            "gives": "plan window", "used": false, "error": tools.hub_error,
            "why": tools.hub_error.clone().unwrap_or_else(|| "not read".into())}),
        ),
    }
    // Live observations and the hub reading are one pool: keep the newest of each
    // (provider, window), so a stale live reading cannot shadow a fresh hub one.
    let windows = reconcile_windows(windows);
    let mut missing = Vec::new();
    {
        let p = "Anthropic";
        let has_any = windows.iter().any(|w| w["provider"] == p);
        let has_five = windows
            .iter()
            .any(|w| w["provider"] == p && w["window_id"] == "five_hour");
        if has_any && !has_five {
            missing.push(
                json!({"provider": p, "provider_label": providers::display_name(p),
                "label": "5 hours \u{b7} all models",
                "reason": "no source reports it right now"}),
            );
        }
    }

    // balances: the meter's own readings, never a provider call from here
    let mut balances = Vec::new();
    let mut balances_note = Value::Null;
    match &i.balances {
        Some(b) => {
            for (k, v) in b.as_object().into_iter().flatten() {
                if k.starts_with('_') {
                    continue;
                }
                let Some(left) = v["left"].as_f64() else { continue };
                let at = v["fetched_at"].as_str().and_then(parse_rfc3339);
                let age = at.map(|a| now.saturating_sub(a)).unwrap_or(u64::MAX / 2);
                let failed = v["error_at"].as_str().and_then(parse_rfc3339).zip(at).is_some_and(|(e, a)| e > a);
                balances.push(json!({
                    "provider": k, "label": providers::display_name(k), "usd": left,
                    "cap_usd": v["total"].as_f64(), "age_s": age,
                    "stale": age > STALE_S || failed,
                    "error": if failed { json!(v["error"].as_str().map(|e| sanitize::clean_trunc(e, 120))) } else { Value::Null },
                    "source": json!(v["source"].as_str().map(|e| sanitize::clean_trunc(e, 80))),
                }));
            }
            sources.push(json!({"name": "meter balance-live.json", "kind": "balance", "gives": "balance",
                "used": !balances.is_empty(), "why": "The meter's last real balance read per provider (a local file)."}));
        }
        None => sources.push(json!({"name": "meter balance-live.json", "kind": "balance", "gives": "balance",
            "used": false, "why": "Not found. It is written by agent-patcher balance, on a Mac with the meter."})),
    }
    if balances.is_empty() {
        balances_note = json!("No provider balance is available: the meter has not written a balance reading (agent-patcher balance), so nothing can be shown without calling a provider.");
    }

    // history: seven local days, charged (by billing) and the ~API value apart
    if let Some(m) = meter_today {
        h_charged[6] = h_charged[6].max(m);
    }
    let days: Vec<Value> = (0..7)
        .map(|d| {
            let day =
                rfc3339(((hist_start + d as u64 * 86400) as i64 + i.offset + 12 * 3600) as u64);
            json!({"day": &day[..10], "charged_usd": h_charged[d],
                   "by_billing": {"metered": h_charged[d]}, "api_value_usd": h_est[d]})
        })
        .collect();

    // every breakdown sums to the total
    let out_note = |k: &str| (k == OUTSIDE).then(|| "agent-patcher meter ledger".to_string());
    let agent_rows = rows_of(
        &by_agent,
        |k| {
            if k == OUTSIDE {
                "Outside aura".into()
            } else {
                k.to_string()
            }
        },
        out_note,
    );
    let provider_rows = rows_of(
        &by_provider,
        |k| {
            if k == "unattributed" {
                "Unattributed".into()
            } else {
                providers::display_name(k)
            }
        },
        |_| None,
    );
    let billing_rows = rows_of(&by_billing, |k| billing_label(k).to_string(), |_| None);
    let reconciled = [&by_agent, &by_provider, &by_billing]
        .iter()
        .all(|m| (sum(m) - total).abs() < 1e-6);

    Ok(json!({
        "since": since,
        "charged": {"total_usd": total, "by_agent": by_agent, "by_provider": by_provider, "by_billing": by_billing,
                    "rows": {"agent": agent_rows, "provider": provider_rows, "billing": billing_rows},
                    "outside_aura": outside, "reconciled": reconciled},
        "est": {"api_value_usd": est_total, "estimate": true,
                "note": "API-list value of plan routes and estimated usage; not billed"},
        "plan_windows": windows,
        "plan_windows_missing": missing,
        "balances": balances,
        "balances_note": balances_note,
        "history": {"days": days, "note": "Days before today count aura's own metered turns; the meter's total is used for today."},
        "meter": meter_meta,
        "sources": sources.iter().map(source_line).collect::<Vec<_>>(),
        "source_details": sources,
    }))
}

/// The same document as `GET /api/v1/money`, for the CLI: no live sessions, so no live windows.
pub fn report(home: &Path, since: &str) -> Result<Value, String> {
    let now = now_secs();
    let tools = load_tools();
    compute(&Input {
        rec: &recent::load(home),
        tools: &tools,
        balances: load_balances(),
        live_windows: vec![],
        since,
        now,
        offset: local_offset_secs(now),
    })
}

pub async fn money(State(st): State<Arc<AppState>>, Query(q): Query<MoneyQ>) -> ApiResult {
    let since = q.since.as_deref().unwrap_or("today").to_string();
    if since != "today" && since != "7d" {
        return Err(bad("since must be today or 7d"));
    }
    blocking(move || {
        let now = now_secs();
        let tools = if st.external_tools {
            crate::cached(&st.cache.tools, Duration::from_secs(20), load_tools)
        } else {
            Tools::default()
        };
        let live_sessions: Vec<Arc<live::Live>> =
            live::lock(&st.sessions).values().cloned().collect();
        let mut live_windows = Vec::new();
        for l in &live_sessions {
            let provider = providers::display_name(&l.meta.agent);
            for w in live::rate_json(&live::lock(&l.state), &provider, now) {
                live_windows.push(window_json(
                    &provider,
                    w["window"].as_str().unwrap_or("?"),
                    w["used_pct"].as_f64().unwrap_or(0.0),
                    w["resets_at"].clone(),
                    w["age_s"].as_u64(),
                    "rate_limit event",
                ));
            }
        }
        compute(&Input {
            rec: &recent::load(&st.home),
            tools: &tools,
            balances: if st.external_tools {
                load_balances()
            } else {
                None
            },
            live_windows,
            since: &since,
            now,
            offset: local_offset_secs(now),
        })
        .map(Json)
        .map_err(|e| bad(&e))
    })
    .await?
}

fn source_line(s: &Value) -> String {
    let name = s["name"].as_str().unwrap_or("?");
    let kind = s["kind"].as_str().unwrap_or("");
    let state = if s["used"] == json!(true) {
        "used".to_string()
    } else {
        match s["error"].as_str().or(s["note"].as_str()) {
            Some(e) => format!("not used: {e}"),
            None => "not used".into(),
        }
    };
    format!("{name} ({kind}, {state})")
}

/// One reading per (provider, window): the newest (smallest `age_s`; no age counts as oldest).
pub fn reconcile_windows(mut windows: Vec<Value>) -> Vec<Value> {
    windows.sort_by_key(|w| w["age_s"].as_u64().unwrap_or(u64::MAX));
    let mut seen = std::collections::BTreeSet::new();
    windows.retain(|w| {
        let id = w["window_id"]
            .as_str()
            .unwrap_or(w["window"].as_str().unwrap_or(""));
        seen.insert((
            providers::canonical_id(w["provider"].as_str().unwrap_or("")),
            id.to_string(),
        ))
    });
    windows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(provider: &str, window: &str, pct: f64, age: Option<u64>, source: &str) -> Value {
        json!({"provider": provider, "window": window, "used_pct": pct, "age_s": age, "source": source})
    }

    #[test]
    fn the_newest_reading_of_each_window_wins_across_live_events_and_the_hub() {
        let out = reconcile_windows(vec![
            w("Anthropic", "5-hour", 80.0, Some(3600), "rate_limit event"),
            w("Anthropic", "weekly", 10.0, Some(5), "rate_limit event"),
            w(
                "Anthropic",
                "5-hour",
                12.0,
                Some(30),
                "dsh-hub status --json",
            ),
            w("Anthropic", "weekly", 11.0, None, "dsh-hub status --json"),
            w("OpenAI", "5-hour", 1.0, Some(9), "rate_limit event"),
        ]);
        assert_eq!(out.len(), 3);
        let find = |p: &str, win: &str| {
            out.iter()
                .find(|x| x["provider"] == p && x["window"] == win)
                .unwrap()
        };
        // a fresh hub reading replaces the stale live one
        assert_eq!(find("Anthropic", "5-hour")["used_pct"], 12.0);
        // a fresh live reading beats a hub reading with no age
        assert_eq!(find("Anthropic", "weekly")["used_pct"], 10.0);
        assert_eq!(find("OpenAI", "5-hour")["used_pct"], 1.0);
    }

    // ---- reconciliation on fixture ledgers ----
    const NOW: u64 = 1_800_000_000 + 12 * 3600; // a fixed clock, UTC zone

    fn rec_of(rows: &[(&str, &str, &str, u64, f64, bool)]) -> BTreeMap<String, Rec> {
        // (session, agent, route, ts, cost, est); every route here is a metered gateway route
        let mut m: BTreeMap<String, Rec> = BTreeMap::new();
        for (s, agent, route, ts, c, est) in rows {
            let e = m.entry(s.to_string()).or_insert_with(|| Rec {
                launch: json!({"session": s, "agent": agent, "route": route, "billing": "metered"}),
                turns: vec![],
            });
            e.turns
                .push(json!({"ts": rfc3339(*ts), "cost_usd": c, "est": est}));
        }
        m
    }

    fn doc(rec: &BTreeMap<String, Rec>, tools: &Tools, since: &str) -> Value {
        compute(&Input {
            rec,
            tools,
            balances: None,
            live_windows: vec![],
            since,
            now: NOW,
            offset: 0,
        })
        .unwrap()
    }

    fn total_of(v: &Value) -> f64 {
        v.as_object()
            .unwrap()
            .values()
            .map(|x| x.as_f64().unwrap())
            .sum()
    }

    fn assert_reconciled(d: &Value) {
        let t = d["charged"]["total_usd"].as_f64().unwrap();
        for k in ["by_agent", "by_provider", "by_billing"] {
            assert!(
                (total_of(&d["charged"][k]) - t).abs() < 1e-9,
                "{k} does not sum to {t}: {d}"
            );
        }
        for k in ["agent", "provider", "billing"] {
            let s: f64 = d["charged"]["rows"][k]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["usd"].as_f64().unwrap())
                .sum();
            assert!((s - t).abs() < 1e-9, "rows {k}");
        }
        assert_eq!(d["charged"]["reconciled"], true);
    }

    fn meter(spent: f64) -> Tools {
        Tools {
            meter: Some(
                json!({"day": "x", "generated_at": rfc3339(NOW - 5), "global": {"spent_usd": spent},
                "providers": [{"id": "nearai", "spent_usd": spent - 0.2}, {"id": "abliteration", "spent_usd": 0.2},
                              {"id": "ollama-cloud", "spent_usd": 0.0}]}),
            ),
            ..Tools::default()
        }
    }

    #[test]
    fn the_three_breakdowns_sum_to_the_total_for_today_and_seven_days() {
        let route = "claude-nearai-qwen3.8-27b-abliterated";
        let rec = rec_of(&[
            ("a", "claude", route, NOW - 600, 0.25, false),
            ("a", "claude", route, NOW - 500, 0.5, true),
            ("b", "grok", route, NOW - 3 * 86400, 0.75, false),
        ]);
        for since in ["today", "7d"] {
            assert_reconciled(&doc(&rec, &Tools::default(), since));
        }
        assert_eq!(
            doc(&rec, &Tools::default(), "today")["charged"]["total_usd"],
            0.25
        );
        assert_eq!(
            doc(&rec, &Tools::default(), "7d")["charged"]["total_usd"],
            1.0
        );
    }

    #[test]
    fn meter_spend_with_no_aura_session_is_the_outside_aura_row() {
        let route = "claude-nearai-qwen3.8-27b-abliterated";
        let rec = rec_of(&[("a", "claude", route, NOW - 600, 0.25, false)]);
        for since in ["today", "7d"] {
            let d = doc(&rec, &meter(1.75), since);
            assert_reconciled(&d);
        }
        let d = doc(&rec, &meter(1.75), "today");
        assert_eq!(d["charged"]["total_usd"], 1.75);
        assert_eq!(d["charged"]["by_agent"]["claude"], 0.25);
        assert_eq!(d["charged"]["by_agent"][OUTSIDE], 1.5);
        assert_eq!(d["charged"]["outside_aura"]["usd"], 1.5);
        let outside = d["charged"]["rows"]["agent"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == OUTSIDE)
            .unwrap()
            .clone();
        assert_eq!(outside["label"], "Outside aura");
        assert_eq!(outside["note"], "agent-patcher meter ledger");
        // providers carry display names; billing sums to the meter's total
        let labels: Vec<&str> = d["charged"]["rows"]["provider"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, ["NEAR AI", "abliteration.ai"]);
        assert_eq!(d["charged"]["by_billing"]["metered"], 1.75);
        // 7 days: the meter stands in for today, aura's turn rows cover the days before
        let rec7 = rec_of(&[
            ("a", "claude", route, NOW - 600, 0.25, false),
            ("b", "grok", route, NOW - 3 * 86400, 0.75, false),
        ]);
        let d7 = doc(&rec7, &meter(1.75), "7d");
        assert_reconciled(&d7);
        assert_eq!(d7["charged"]["total_usd"], 2.5);
        assert_eq!(d7["charged"]["by_agent"]["grok"], 0.75);
        assert_eq!(d7["charged"]["by_agent"][OUTSIDE], 1.5);
        assert_eq!(d7["charged"]["by_billing"]["metered"], 2.5);
    }

    #[test]
    fn nothing_charged_is_an_empty_but_reconciled_document() {
        let d = doc(&BTreeMap::new(), &Tools::default(), "today");
        assert_reconciled(&d);
        assert_eq!(d["charged"]["total_usd"], 0.0);
        assert_eq!(d["history"]["days"].as_array().unwrap().len(), 7);
    }

    #[test]
    fn history_has_seven_local_days_with_charged_and_estimates_apart() {
        let route = "claude-nearai-qwen3.8-27b-abliterated";
        let rec = rec_of(&[
            ("a", "claude", route, NOW - 100, 0.25, false),
            ("a", "claude", route, NOW - 90, 0.5, true),
            ("a", "claude", route, NOW - 86400 - 100, 1.0, false),
        ]);
        let d = doc(&rec, &Tools::default(), "today");
        let days = d["history"]["days"].as_array().unwrap();
        assert_eq!(days.len(), 7);
        assert_eq!(days[6]["charged_usd"], 0.25);
        assert_eq!(days[6]["api_value_usd"], 0.5);
        assert_eq!(days[5]["charged_usd"], 1.0);
        assert!(days[0]["day"].as_str().unwrap() < days[6]["day"].as_str().unwrap());
        // the meter's total stands in for today
        assert_eq!(
            doc(&rec, &meter(2.0), "7d")["history"]["days"][6]["charged_usd"],
            2.0
        );
    }

    #[test]
    fn plan_windows_get_clear_labels_and_stale_readings_are_flagged() {
        assert_eq!(window_meta("5-hour").1, "5 hours \u{b7} all models");
        assert_eq!(window_meta("weekly").1, "Week \u{b7} all models");
        assert_eq!(window_meta("weekly Fable").1, "Week \u{b7} Fable");
        assert_eq!(window_meta("weekly opus").1, "Week \u{b7} Opus");
        assert_eq!(window_meta("weekly scoped Fable").0, "week:fable");
        let hub = Tools {
            hub: Some(
                json!({"plan": {"fetchedAt": (NOW - 3600) * 1000, "fiveHour": null,
                "sevenDay": {"percent": 6, "resetsAt": "2026-11-20T03:59:59+00:00"},
                "scopedWeekly": {"percent": 11, "resetsAt": "2026-11-20T03:59:59+00:00", "label": "Fable"}}}),
            ),
            ..Tools::default()
        };
        let d = doc(&BTreeMap::new(), &hub, "today");
        let ws = d["plan_windows"].as_array().unwrap();
        let labels: Vec<&str> = ws.iter().map(|w| w["label"].as_str().unwrap()).collect();
        assert!(
            labels.contains(&"Week \u{b7} all models") && labels.contains(&"Week \u{b7} Fable")
        );
        assert!(
            ws.iter().all(|w| w["stale"] == true),
            "a one-hour-old reading is stale"
        );
        // no source reports the 5-hour window: it is named as missing, not dropped
        assert_eq!(
            d["plan_windows_missing"][0]["label"],
            "5 hours \u{b7} all models"
        );
        // when one does, it shows and nothing is missing
        let hub5 = Tools {
            hub: Some(
                json!({"plan": {"fetchedAt": (NOW - 10) * 1000, "fiveHour": {"percent": 40, "resetsAt": "2026-11-20T03:59:59+00:00"}}}),
            ),
            ..Tools::default()
        };
        let d = doc(&BTreeMap::new(), &hub5, "today");
        assert_eq!(d["plan_windows"][0]["label"], "5 hours \u{b7} all models");
        assert_eq!(d["plan_windows"][0]["stale"], false);
        assert_eq!(d["plan_windows_missing"], json!([]));
    }

    #[test]
    fn balances_come_from_the_meter_file_or_say_what_is_missing() {
        let b = json!({"nearai": {"left": 26.5, "total": 50.0, "fetched_at": rfc3339(NOW - 5)},
            "abliteration": {"left": 0.0, "total": 9.0, "fetched_at": rfc3339(NOW - 40000), "error": "HTTP None", "error_at": rfc3339(NOW - 100)},
            "_day_base": {}});
        let d = compute(&Input {
            rec: &BTreeMap::new(),
            tools: &Tools::default(),
            balances: Some(b),
            live_windows: vec![],
            since: "today",
            now: NOW,
            offset: 0,
        })
        .unwrap();
        let bs = d["balances"].as_array().unwrap();
        assert_eq!(bs.len(), 2);
        let near = bs.iter().find(|x| x["provider"] == "nearai").unwrap();
        assert_eq!(
            (
                near["label"].as_str(),
                near["usd"].as_f64(),
                near["stale"].as_bool()
            ),
            (Some("NEAR AI"), Some(26.5), Some(false))
        );
        let ab = bs.iter().find(|x| x["provider"] == "abliteration").unwrap();
        assert_eq!(ab["stale"], true);
        assert_eq!(ab["error"], "HTTP None");
        let none = doc(&BTreeMap::new(), &Tools::default(), "today");
        assert_eq!(none["balances"], json!([]));
        assert!(none["balances_note"]
            .as_str()
            .unwrap()
            .contains("agent-patcher balance"));
    }
}

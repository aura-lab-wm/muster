//! `/money`: charged amounts from ledgers only. Estimates are flagged and kept apart.
//!
//! Ledgers: aura's own `turns.jsonl` rows (charged only for metered routes, and only when the
//! row is not an estimate) and the meter (`agent-patcher quota report --json`, today only).
//! Plan windows come from the latest `rate_limit` events and, when present, `dsh-hub status
//! --json`. Nothing here is computed from a price table.

use crate::api::blocking;
use crate::live::{self, group_of_route_id};
use crate::recent;
use crate::util::{bad, local_midnight, now_secs, parse_rfc3339, ApiResult};
use crate::AppState;
use aura_core::{paths, proc, sanitize};
use axum::extract::{Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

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

fn provider_of(agent: &str, route: Option<&str>) -> String {
    if let Some(g) = route.and_then(group_of_route_id) {
        return g.to_string();
    }
    // The names the UI uses for plan providers (Sessions' inspector matches on them).
    match agent {
        "claude" | "dsh" => "Anthropic",
        "codex" => "OpenAI",
        "grok" => "xAI",
        "agy" | "gemini" => "Google",
        "qwen" => "Alibaba",
        "kimi" => "Moonshot",
        "copilot" => "GitHub",
        other => other,
    }
    .to_string()
}

fn add(m: &mut BTreeMap<String, f64>, k: &str, v: f64) {
    *m.entry(k.to_string()).or_insert(0.0) += v;
}

#[derive(Deserialize)]
pub struct MoneyQ {
    since: Option<String>,
}

pub async fn money(State(st): State<Arc<AppState>>, Query(q): Query<MoneyQ>) -> ApiResult {
    let since = q.since.as_deref().unwrap_or("today").to_string();
    let now = now_secs();
    let cutoff = match since.as_str() {
        "today" => local_midnight(),
        "7d" => now.saturating_sub(7 * 86400),
        _ => return Err(bad("since must be today or 7d")),
    };
    blocking(move || {
        let tools = if st.external_tools {
            crate::cached(&st.cache.tools, Duration::from_secs(20), load_tools)
        } else {
            Tools::default()
        };
        let rec = recent::load(&st.home);

        // aura's turn rows
        let (mut rows, mut est_total) = (0u64, 0.0);
        let (mut by_agent, mut by_provider, mut by_billing) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let mut aura_charged = 0.0;
        for r in rec.values() {
            let l = &r.launch;
            let (agent, route) = (l["agent"].as_str().unwrap_or("?"), l["route"].as_str());
            let billing = recent::billing_of(l);
            for t in &r.turns {
                if t["ts"].as_str().and_then(parse_rfc3339).is_none_or(|x| x < cutoff) {
                    continue;
                }
                rows += 1;
                let Some(c) = t["cost_usd"].as_f64() else { continue };
                if billing == "metered" && t["est"] != json!(true) {
                    aura_charged += c;
                    add(&mut by_agent, agent, c);
                    add(&mut by_provider, &provider_of(agent, route), c);
                    add(&mut by_billing, billing, c);
                } else {
                    est_total += c;
                }
            }
        }

        let mut sources = vec![json!({
            "name": "aura turns.jsonl", "kind": "ledger", "used": true, "rows": rows,
            "note": "charged = metered routes with a non-estimate cost; every other cost is an estimate",
        })];
        let mut total = aura_charged;
        let mut meter_meta = Value::Null;
        match (&tools.meter, since.as_str()) {
            (Some(m), "today") => {
                let spent = m["global"]["spent_usd"].as_f64().unwrap_or(0.0);
                // The meter is the ledger of record for metered routes; aura's rows only
                // attribute that spend to agents (adding both would count it twice).
                total = spent;
                by_provider.clear();
                by_billing.clear();
                for p in m["providers"].as_array().into_iter().flatten() {
                    if let (Some(id), Some(s)) = (p["id"].as_str(), p["spent_usd"].as_f64()) {
                        if s > 0.0 {
                            add(&mut by_provider, id, s);
                        }
                    }
                }
                if spent > 0.0 {
                    add(&mut by_billing, "metered", spent);
                }
                let at = m["generated_at"].as_str().and_then(parse_rfc3339);
                sources.push(json!({
                    "name": "agent-patcher quota report --json", "kind": "ledger", "used": true,
                    "covers": "today (the meter's own day)", "day": m["day"],
                    "generated_at": m["generated_at"], "age_s": at.map(|a| now.saturating_sub(a)),
                    "note": "total and by_provider/by_billing come from the meter; by_agent is attributed from aura's turn rows",
                }));
                meter_meta = json!({
                    "day": m["day"], "spent_usd": spent, "providers": m["providers"],
                    "caps_env": m["gateway"]["caps_env"],
                });
            }
            (Some(m), _) => sources.push(json!({
                "name": "agent-patcher quota report --json", "kind": "ledger", "used": false,
                "note": "the meter report covers today only", "generated_at": m["generated_at"],
            })),
            (None, _) => sources.push(json!({
                "name": "agent-patcher quota report --json", "kind": "ledger", "used": false,
                "error": tools.meter_error,
            })),
        }

        // plan windows: the latest rate_limit events, then the hub
        let mut windows: Vec<Value> = Vec::new();
        let live_sessions: Vec<Arc<live::Live>> = live::lock(&st.sessions).values().cloned().collect();
        for l in &live_sessions {
            let provider = provider_of(&l.meta.agent, None);
            windows.extend(live::rate_json(&live::lock(&l.state), &provider, now));
        }
        sources.push(json!({
            "name": "rate_limit events of live sessions", "kind": "plan windows",
            "used": !windows.is_empty(), "note": "kept in memory while aura runs",
        }));
        match &tools.hub {
            Some(h) => {
                let plan = &h["plan"];
                let age = plan["fetchedAt"].as_u64().map(|ms| now.saturating_sub(ms / 1000));
                let mut n = 0;
                for (key, name) in [
                    ("fiveHour", "5-hour"),
                    ("sevenDay", "weekly"),
                    ("sevenDayOpus", "weekly Opus"),
                    ("sevenDaySonnet", "weekly Sonnet"),
                    ("scopedWeekly", "weekly scoped"),
                ] {
                    let w = &plan[key];
                    let Some(p) = w["percent"].as_f64() else { continue };
                    n += 1;
                    let window = match w["label"].as_str() {
                        Some(l) => format!("{name} {l}"),
                        None => name.to_string(),
                    };
                    windows.push(json!({
                        "provider": "Anthropic", "window": window, "used_pct": p,
                        "resets_at": w["resetsAt"].as_str().and_then(parse_rfc3339),
                        "age_s": age, "source": "dsh-hub status --json",
                    }));
                }
                sources.push(json!({"name": "dsh-hub status --json", "kind": "plan windows",
                    "used": n > 0, "windows": n, "age_s": age}));
            }
            None => sources.push(json!({"name": "dsh-hub status --json", "kind": "plan windows",
                "used": false, "error": tools.hub_error})),
        }

        // Live observations and the hub reading are one pool: keep the newest of each
        // (provider, window), so a stale live reading cannot shadow a fresh hub one.
        let windows = reconcile_windows(windows);

        Ok(Json(json!({
            "since": since,
            "charged": {"total_usd": total, "by_agent": by_agent, "by_provider": by_provider, "by_billing": by_billing},
            "est": {"api_value_usd": est_total, "estimate": true,
                    "note": "API-list value of plan routes and estimated usage; not billed"},
            "plan_windows": windows,
            "balances": [],
            "meter": meter_meta,
            "sources": sources.iter().map(source_line).collect::<Vec<_>>(),
            "source_details": sources,
        })))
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
    windows.retain(|w| seen.insert((w["provider"].to_string(), w["window"].to_string())));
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
}

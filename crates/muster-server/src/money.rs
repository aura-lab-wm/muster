//! `/money`: charged amounts from ledgers only. Estimates are flagged and kept apart.
//!
//! Ledgers: muster's own `turns.jsonl` rows (charged only for metered routes, and only when the
//! row is not an estimate) and the meter's per-call ledger `~/.config/rocco/meter/spend.jsonl`
//! (every day; the file `rocco-meter spend` reads). Without that file the meter's report
//! (`agent-patcher quota report --json`) stands in for today only; with it, the report is a
//! cross-check. "7 days" is the seven local days the chart shows.
//! Plan windows come from the latest `rate_limit` events and, when present, `dsh-hub status
//! --json`. Balances are read from the meter's own `balance-live.json` (a local file; no provider
//! API is called from here). Nothing here is computed from a price table.
//!
//! Every breakdown (agent, provider, billing) sums to the charged total: what the meter charged
//! outside any muster session is its own "outside muster" row, never silently dropped.

use crate::api::blocking;
use crate::live::{self, group_of_route_id};
use crate::recent::{self, Rec};
use crate::util::{
    bad, day_boundaries, local_offset_secs, now_secs, parse_rfc3339, rfc3339, ApiResult,
};
use crate::AppState;
use axum::extract::{Query, State};
use axum::Json;
use muster_core::plan_windows::{self, window_json};
use muster_core::providers;
use muster_core::{paths, proc, sanitize};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

pub use muster_core::plan_windows::STALE_S;
/// The key of the agent row for charges that belong to no muster session.
pub const OUTSIDE: &str = "outside muster";

#[derive(Clone, Default)]
pub struct Tools {
    pub meter: Option<Value>,
    pub meter_error: Option<String>,
    pub hub: Option<Value>,
    pub hub_error: Option<String>,
    /// `dsh-hub accounts --json`.
    pub hub_accounts: Option<Value>,
    pub hub_accounts_error: Option<String>,
    /// Codex's app-server answer for its signed-in account (`account/rateLimits/read`).
    pub codex_live: Option<plan_windows::CodexLive>,
    pub codex_live_error: Option<String>,
    /// The meter's own per-call ledger (`spend.jsonl`), the charged amount of every day.
    pub ledger: Option<Ledger>,
    pub ledger_error: Option<String>,
}

/// One call the meter charged.
#[derive(Clone, Debug, PartialEq)]
pub struct LedgerRow {
    pub ts: u64,
    /// Canonical provider id (a row with no provider is abliteration, the ledger's own rule).
    pub provider: String,
    pub usd: f64,
}

/// The rows of the meter's ledger from `since` on.
#[derive(Clone, Debug, Default)]
pub struct Ledger {
    pub rows: Vec<LedgerRow>,
    /// The earliest moment the read is known to cover: 0 when the whole file was read, else the
    /// time of the first row in the tail that was read (anything before it is not known).
    pub covers_from: u64,
}

/// The tail of `spend.jsonl` read at most (far above 7 days of rows: the operator's whole ledger,
/// September to mid-November 2026, is ~3 MB).
const LEDGER_CAP: u64 = 32 * 1024 * 1024;

fn ledger_path() -> std::path::PathBuf {
    paths::home().join(".config/rocco/meter/spend.jsonl")
}

/// The meter's ledger rows dated `since` or later. The file is append-only JSONL written by the
/// meter (`rocco-meter spend` reads the same file): `ts`, `usd` and, on newer rows, `provider`.
pub fn load_ledger_from(p: &Path, since: u64) -> Result<Ledger, String> {
    let (bytes, whole) = crate::util::read_plain_tail(p, LEDGER_CAP)?;
    let mut rows = Vec::new();
    let mut first = None;
    for line in bytes.split(|&c| c == b'\n') {
        let Ok(r) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let Some(ts) = r["ts"].as_str().and_then(parse_rfc3339) else {
            continue;
        };
        first.get_or_insert(ts);
        let Some(usd) = r["usd"].as_f64().filter(|u| u.is_finite()) else {
            continue;
        };
        if ts < since {
            continue;
        }
        let provider = r["provider"]
            .as_str()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or("abliteration");
        rows.push(LedgerRow {
            ts,
            provider: providers::canonical_id(&sanitize::clean_trunc(provider, 40)),
            usd,
        });
    }
    Ok(Ledger {
        rows,
        covers_from: if whole { 0 } else { first.unwrap_or(u64::MAX) },
    })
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

/// The reads `load_tools` makes, one per source (a test hands in its own).
pub(crate) struct ToolReaders {
    pub meter: fn() -> Result<Value, String>,
    pub hub: fn() -> Result<Value, String>,
    pub hub_accounts: fn() -> Result<Value, String>,
    pub ledger: fn() -> Result<Ledger, String>,
    pub codex: fn() -> Result<plan_windows::CodexLive, String>,
}

const READERS: ToolReaders = ToolReaders {
    meter: read_meter,
    hub: plan_windows::load_hub,
    hub_accounts: muster_core::accounts::load_hub_accounts,
    ledger: read_ledger,
    codex: read_codex,
};

/// `agent-patcher quota report --json`: the meter's report.
fn read_meter() -> Result<Value, String> {
    let p = muster_core::patcher::locate().ok_or("agent-patcher not found")?;
    run_json(
        vec![
            p.to_string_lossy().into_owned(),
            "quota".into(),
            "report".into(),
            "--json".into(),
        ],
        15,
    )
}

/// Eight days back covers the chart's seven local days in any zone.
fn read_ledger() -> Result<Ledger, String> {
    load_ledger_from(&ledger_path(), now_secs().saturating_sub(8 * 86400))
}

/// Codex's app-server is asked (no thread, no prompt); one answer is reused for CODEX_LIVE_TTL, so
/// the 20 s tools cache does not start a Codex process each time.
fn read_codex() -> Result<plan_windows::CodexLive, String> {
    plan_windows::codex_live_cached(plan_windows::CODEX_LIVE_TTL)
}

fn load_tools() -> Tools {
    load_tools_with(&READERS)
}

/// Every source at once, each on its own thread: the slowest one sets the time, not their sum.
fn load_tools_with(r: &ToolReaders) -> Tools {
    fn joined<V>(h: std::thread::ScopedJoinHandle<'_, Result<V, String>>) -> Result<V, String> {
        h.join().unwrap_or_else(|_| Err("the read stopped".into()))
    }
    std::thread::scope(|sc| {
        let codex = sc.spawn(r.codex);
        let meter = sc.spawn(r.meter);
        let hub = sc.spawn(r.hub);
        let hub_accounts = sc.spawn(r.hub_accounts);
        let ledger = sc.spawn(r.ledger);
        let mut t = Tools::default();
        match joined(meter) {
            Ok(v) => t.meter = Some(v),
            Err(e) => t.meter_error = Some(e),
        }
        match joined(hub) {
            Ok(v) => t.hub = Some(v),
            Err(e) => t.hub_error = Some(e),
        }
        match joined(hub_accounts) {
            Ok(v) => t.hub_accounts = Some(v),
            Err(e) => t.hub_accounts_error = Some(e),
        }
        match joined(ledger) {
            Ok(l) => t.ledger = Some(l),
            Err(e) => t.ledger_error = Some(e),
        }
        match joined(codex) {
            Ok(c) => t.codex_live = Some(c),
            Err(e) => t.codex_live_error = Some(e),
        }
        t
    })
}

/// The tools' hub documents, as `accounts::document` takes them.
pub fn cached_tools(st: &AppState) -> Tools {
    if st.external_tools {
        st.cache.tools.get(load_tools)
    } else {
        Tools::default()
    }
}

const BALANCE_CAP: u64 = 256 * 1024;

fn load_balances() -> Option<Value> {
    load_balances_from(&paths::home().join(".config/rocco/meter/balance-live.json"))
}

/// A small local file the meter writes. It is opened once without following a link, must be a
/// regular file, and at most the cap plus one byte is read, so a swap or growth after any check
/// cannot make this read a link target or an unbounded file.
fn load_balances_from(p: &Path) -> Option<Value> {
    serde_json::from_slice(&crate::util::read_plain_file(p, BALANCE_CAP).ok()?).ok()
}

/// A diagnostic string from the balance file, masked for credentials, then cut.
fn shown(s: &str, n: usize) -> String {
    sanitize::clean_trunc(&sanitize::mask_secrets(s), n)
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
    /// The user's home when the on-disk plan-window sources (Codex's rollout files) are read.
    pub disk_home: Option<std::path::PathBuf>,
    pub since: &'a str,
    pub now: u64,
    /// Seconds east of UTC.
    pub offset: Option<i64>,
}

pub fn compute(i: &Input) -> Result<Value, String> {
    let (since, now) = (i.since, i.now);
    let offset_at = |ts| i.offset.unwrap_or_else(|| local_offset_secs(ts));
    let (starts, first_date) = day_boundaries(now, offset_at);
    // "7 days" is the seven local days the chart shows (today and the six before it), the same
    // days `rocco-meter spend --since <date>` counts; a rolling 168 hours would add part of an
    // eighth day the chart does not show
    let first_day = match since {
        "today" => 6,
        "7d" => 0,
        _ => return Err("since must be today or 7d".into()),
    };
    let tools = i.tools;
    let hist_start = starts[0];
    let day_of = |ts: u64| {
        (ts >= hist_start && ts < starts[7])
            .then(|| starts.partition_point(|start| *start <= ts) - 1)
    };

    type Maps = (
        BTreeMap<String, f64>,
        BTreeMap<String, f64>,
        BTreeMap<String, f64>,
    );
    // muster's own charged turn rows (metered routes, non-estimate) and estimates, per local day.
    // Each day's rows are split where the ledger's read starts ([0] before it, [1] from it on):
    // before that moment muster's rows are the only record, from it the ledger is. With no ledger
    // every row is [1] (the meter's report, when it stands in, covers its whole day).
    let cut = tools.ledger.as_ref().map_or(0, |l| l.covers_from);
    let mut muster: [[Maps; 2]; 7] = Default::default();
    let mut muster_sum = [[0.0f64; 2]; 7];
    let mut h_est = [0.0f64; 7];
    let mut rows = 0u64;
    for r in i.rec.values() {
        let l = &r.launch;
        let (agent, route) = (l["agent"].as_str().unwrap_or("?"), l["route"].as_str());
        let billing = recent::billing_of(l);
        for t in &r.turns {
            let Some(ts) = t["ts"].as_str().and_then(parse_rfc3339) else {
                continue;
            };
            let Some(d) = day_of(ts) else {
                continue;
            };
            if d >= first_day {
                rows += 1;
            }
            let Some(c) = t["cost_usd"].as_f64() else {
                continue;
            };
            if billing == "metered" && t["est"] != json!(true) {
                let s = usize::from(ts >= cut);
                muster_sum[d][s] += c;
                add(&mut muster[d][s].0, agent, c);
                add(&mut muster[d][s].1, &provider_of(agent, route), c);
                add(&mut muster[d][s].2, billing, c);
            } else {
                h_est[d] += c;
            }
        }
    }

    let mut sources = vec![json!({
        "name": "Muster turns.jsonl", "kind": "ledger", "gives": "ledger", "used": true, "rows": rows,
        "note": "charged = metered routes with a non-estimate cost; every other cost is an estimate",
        "why": "Charged = metered routes with a non-estimate cost. Every other cost is an estimate.",
    })];

    // the meter's charged total and providers, per local day: from its ledger file for every day
    // it covers, else (no ledger file) from its report, for today only
    let mut meter_day: [Option<(f64, BTreeMap<String, f64>)>; 7] = Default::default();
    // A day is complete only when a source covers all of it: the meter's ledger read from before
    // the day starts or, for today alone, a current meter report standing in for the ledger.
    // Every other day (no ledger, a ledger read that starts after the day does, no current
    // report) counts muster's own metered turns only: spend outside muster on it is not known, so
    // its charged amount is a floor.
    let mut incomplete = [true; 7];
    let mut ledger_note = "agent-patcher meter ledger";
    let mut ledger_today = None;
    let mut ledger_from = None;
    match &tools.ledger {
        Some(l) => {
            ledger_note = "meter ledger spend.jsonl";
            for (d, slot) in meter_day.iter_mut().enumerate() {
                // a day that ended before the read starts is not known to the ledger; a day it
                // starts inside is known only from that moment on
                let start = starts[d];
                if l.covers_from < starts[d + 1] {
                    *slot = Some((0.0, BTreeMap::new()));
                }
                incomplete[d] = l.covers_from > start;
            }
            let mut n = 0u64;
            for r in &l.rows {
                let Some(d) = day_of(r.ts) else { continue };
                if let Some((t, prov)) = meter_day[d].as_mut() {
                    *t += r.usd;
                    if r.usd > 0.0 {
                        add(prov, &r.provider, r.usd);
                    }
                    if d >= first_day {
                        n += 1;
                    }
                }
            }
            ledger_today = meter_day[6].as_ref().map(|m| m.0);
            let partial = l.covers_from > hist_start;
            let from = rfc3339((l.covers_from.min(now) as i64 + offset_at(l.covers_from.min(now))).max(0) as u64);
            ledger_from = Some(from[..16].to_string());
            sources.push(json!({
                "name": "meter spend.jsonl", "kind": "ledger", "gives": "ledger", "used": true, "rows": n,
                "covers": if partial { json!(format!("from {} (local)", &from[..16])) } else { json!("every day shown") },
                "note": "the meter's own record of every per-token call; the same file `rocco-meter spend` reads",
                "why": if partial {
                    format!("The meter's per-call ledger, read only from {} (local); before that only Muster's own metered turns are counted, so those days are incomplete.", &from[..16])
                } else {
                    "The meter's per-call ledger: every day's charged total, Muster sessions or not. Spend with no Muster session is shown as Outside Muster.".into()
                },
            }));
        }
        None => sources.push(json!({
            "name": "meter spend.jsonl", "kind": "ledger", "gives": "ledger", "used": false,
            "error": tools.ledger_error.as_deref().map(|e| sanitize::clean_trunc(e, 80)),
            "why": match &tools.ledger_error {
                Some(e) => format!("Not read ({}). The days it would cover count only Muster's own metered turns and are marked incomplete; today uses the meter's report when it is current.", sanitize::clean_trunc(e, 80)),
                None => "Not read. The days it would cover count only Muster's own metered turns and are marked incomplete; today uses the meter's report when it is current.".into(),
            },
        })),
    }

    let mut meter_meta = Value::Null;
    // why today is not covered when the ledger does not reach it: no current report stands in
    let mut report_gap: Option<String> = None;
    // The meter's report covers ONE day. It stands in for today's muster rows only when that day is
    // today in muster's own zone (the same offset that places midnight); a report for any other
    // day, or one that names none, would count that day's spend again beside muster's earlier rows.
    let today_day = rfc3339(((first_date + 6) * 86400).max(0) as u64)[..10].to_string();
    let meter = tools
        .meter
        .as_ref()
        .filter(|m| m["day"].as_str() == Some(today_day.as_str()));
    match meter {
        Some(m) => {
            let spent = m["global"]["spent_usd"].as_f64().unwrap_or(0.0);
            let mut prov = BTreeMap::new();
            for p in m["providers"].as_array().into_iter().flatten() {
                if let (Some(id), Some(s)) = (p["id"].as_str(), p["spent_usd"].as_f64()) {
                    if s > 0.0 {
                        add(&mut prov, &providers::canonical_id(id), s);
                    }
                }
            }
            let at = m["generated_at"].as_str().and_then(parse_rfc3339);
            let (why, check) = match ledger_today {
                // one instrument for every day: the ledger; the report is its cross-check
                Some(l) => (
                    if (l - spent).abs() < 1e-6 {
                        "Caps. Its today total matches spend.jsonl.".to_string()
                    } else {
                        format!("Caps. Its today total ${spent:.6} differs from spend.jsonl's ${l:.6} (the report may be older); spend.jsonl is used.")
                    },
                    json!({"report_today_usd": spent, "ledger_today_usd": l}),
                ),
                None => {
                    meter_day[6] = Some((spent, prov));
                    // the report covers today up to the moment it was made; one made long ago
                    // (or that does not say when) can miss spend since
                    let age = at.map(|a| now.saturating_sub(a));
                    let current = age.is_some_and(|a| a <= STALE_S);
                    incomplete[6] = !current;
                    let mut why = if since == "today" { "Ledger of record for metered spend today. Spend with no Muster session is shown as Outside Muster." }
                        else { "Ledger of record for today only; earlier days come from Muster's turn rows." }
                        .to_string();
                    if !current {
                        let gap = match age {
                            Some(a) => format!("The meter's report for today was made {} min ago, so spend since then is not in it.", a / 60),
                            None => "The meter's report for today does not say when it was made, so later spend may not be in it.".to_string(),
                        };
                        why = format!("{why} {gap}");
                        report_gap = Some(gap);
                    }
                    (why, Value::Null)
                }
            };
            sources.push(json!({
                "name": "agent-patcher quota report --json", "kind": "ledger", "gives": "ledger", "used": true,
                "covers": "today (the meter's own day)", "day": m["day"],
                "generated_at": m["generated_at"], "age_s": at.map(|a| now.saturating_sub(a)),
                "note": "today's total and by_provider/by_billing come from the meter; by_agent is attributed from Muster's turn rows",
                "cross_check": check, "why": why,
            }));
            meter_meta = json!({
                "day": m["day"], "spent_usd": spent, "providers": m["providers"],
                "caps_env": m["gateway"]["caps_env"],
            });
        }
        None => {
            let error = match &tools.meter {
                Some(m) => Some(format!(
                    "the report is for {}, not today ({today_day})",
                    m["day"]
                        .as_str()
                        .map(|d| sanitize::clean_trunc(d, 20))
                        .unwrap_or_else(|| "no day".into())
                )),
                None => tools.meter_error.clone(),
            };
            if ledger_today.is_none() {
                report_gap = Some(match &error {
                    Some(e) => format!(
                        "No current meter report covers today: {}.",
                        sanitize::clean_trunc(e, 80)
                    ),
                    None => "No meter report covers today.".to_string(),
                });
            }
            sources.push(json!({
                "name": "agent-patcher quota report --json", "kind": "ledger", "gives": "ledger", "used": false,
                "error": error,
                "why": error.clone().unwrap_or_else(|| "not read".into()),
            }));
        }
    }

    // the period is incomplete when any of its days is; the note says which source is missing
    let incomplete_note = if incomplete[first_day..].contains(&true) {
        let mut n = match (&tools.ledger, &ledger_from) {
            (Some(_), Some(from)) => {
                format!("Incomplete: the meter's ledger was read only from {from} (local).")
            }
            _ => match &tools.ledger_error {
                Some(e) => format!(
                    "Incomplete: the meter's ledger (spend.jsonl) could not be read ({}).",
                    sanitize::clean_trunc(e, 80)
                ),
                None => "Incomplete: the meter's ledger (spend.jsonl) was not read.".to_string(),
            },
        };
        if incomplete[6] {
            if let Some(g) = &report_gap {
                n = format!("{n} {g}");
            }
        }
        n += if tools.ledger.is_some() {
            " Spend outside Muster before then is not known, so this total may be low."
        } else if !incomplete[6] {
            " Today is the meter's own report; the days before count only Muster's own metered turns, so spend outside Muster on them is not known and this total may be low."
        } else {
            " Spend outside Muster that no meter record covers is not known, so this total may be low."
        };
        json!(n)
    } else {
        Value::Null
    };

    // each day: muster's rows, or the meter's total with what muster's rows do not explain as
    // "outside muster" (adding the two would count the same spend twice). On a day the ledger's
    // read starts inside, the two parts are disjoint: muster's rows before the read, plus the
    // meter's total (or muster's rows, when more) from it on.
    let merge = |dst: &mut BTreeMap<String, f64>, src: &BTreeMap<String, f64>| {
        for (k, v) in src {
            add(dst, k, *v);
        }
    };
    let (mut by_agent, mut by_provider, mut by_billing) = Maps::default();
    let (mut total, mut est_total, mut outside_usd) = (0.0, 0.0, 0.0);
    let mut h_charged = [0.0f64; 7];
    for d in 0..7 {
        let [before, after] = &muster[d];
        let [before_sum, after_sum] = muster_sum[d];
        let (mut a, mut p, mut b) = before.clone();
        merge(&mut a, &after.0);
        let t;
        match &meter_day[d] {
            Some((spent, prov)) => {
                let covered = spent.max(after_sum).max(sum(prov));
                t = before_sum + covered;
                merge(&mut p, prov);
                let resid = covered - sum(prov);
                if resid > 1e-9 {
                    add(&mut p, "unattributed", resid);
                }
                b.clear();
                if t > 0.0 {
                    add(&mut b, "metered", t);
                }
                let out = covered - after_sum;
                if out > 1e-9 {
                    add(&mut a, OUTSIDE, out);
                    if d >= first_day {
                        outside_usd += out;
                    }
                }
            }
            None => {
                t = before_sum + after_sum;
                merge(&mut p, &after.1);
                merge(&mut b, &after.2);
            }
        }
        h_charged[d] = t;
        if d < first_day {
            continue;
        }
        total += t;
        est_total += h_est[d];
        for (dst, src) in [
            (&mut by_agent, a),
            (&mut by_provider, p),
            (&mut by_billing, b),
        ] {
            for (k, v) in src {
                add(dst, &k, v);
            }
        }
    }
    let outside = if outside_usd > 1e-9 {
        json!({"usd": outside_usd, "ledger": ledger_note,
               "note": "charged by the meter to calls that belong to no Muster session"})
    } else {
        Value::Null
    };

    // plan windows: one shared collection (live events, the hub, Codex's app-server and files)
    let pw = collect_windows(tools, i.live_windows.clone(), i.disk_home.as_deref(), now);
    sources.extend(pw.sources);
    let (windows, missing) = (pw.windows, pw.missing);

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
                    "error": if failed { json!(v["error"].as_str().map(|e| shown(e, 120))) } else { Value::Null },
                    "source": json!(v["source"].as_str().map(|e| shown(e, 80))),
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

    // history: seven local days, charged (by billing) and the ~API value apart; each day is the
    // same figure its breakdown sums to
    let history_note = match &tools.ledger {
        Some(l) if l.covers_from <= hist_start => "Every day is the meter's ledger (spend.jsonl) total, Muster sessions or not; spend with no Muster session is Outside Muster.",
        Some(_) => "Days the meter's ledger covers use its total. Before its read starts only Muster's own metered turns are counted, so those days are marked incomplete.",
        None if meter_meta.is_null() => "No meter ledger was read: every day counts only Muster's own metered turns, so every day is marked incomplete.",
        None => "No meter ledger was read: the meter's report is used for today; the days before count only Muster's own metered turns and are marked incomplete.",
    };
    let days: Vec<Value> = (0..7)
        .map(|d| {
            let day = rfc3339(((first_date + d as i64) * 86400).max(0) as u64);
            json!({"day": &day[..10], "charged_usd": h_charged[d],
                   "by_billing": {"metered": h_charged[d]}, "api_value_usd": h_est[d],
                   "incomplete": incomplete[d]})
        })
        .collect();

    // every breakdown sums to the total
    let out_note = |k: &str| (k == OUTSIDE).then(|| ledger_note.to_string());
    let agent_rows = rows_of(
        &by_agent,
        |k| {
            if k == OUTSIDE {
                "Outside Muster".into()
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
                    "outside_muster": outside, "reconciled": reconciled,
                    "incomplete": !incomplete_note.is_null(), "incomplete_note": incomplete_note},
        "est": {"api_value_usd": est_total, "estimate": true,
                "note": "API-list value of plan routes and estimated usage; not billed"},
        "plan_windows": windows,
        "plan_windows_missing": missing,
        "balances": balances,
        "balances_note": balances_note,
        "history": {"days": days, "note": history_note},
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
        disk_home: Some(paths::home()),
        since,
        now,
        offset: None,
    })
}

fn collect_windows(
    tools: &Tools,
    live_windows: Vec<Value>,
    disk_home: Option<&Path>,
    now: u64,
) -> plan_windows::Collected {
    plan_windows::collect(&plan_windows::Inputs {
        live: live_windows,
        hub: match &tools.hub {
            Some(h) => Ok(h),
            None => Err(tools.hub_error.as_deref()),
        },
        codex_live: match &tools.codex_live {
            Some(c) => Ok(c),
            None => Err(tools.codex_live_error.as_deref()),
        },
        disk_home,
        now,
    })
}

fn session_windows(st: &AppState, now: u64) -> Vec<Value> {
    let live_sessions: Vec<Arc<live::Live>> = live::lock(&st.sessions).values().cloned().collect();
    let mut live_windows = Vec::new();
    for l in &live_sessions {
        let provider = providers::display_name(&l.meta.agent);
        // a live reading belongs to the account the session launched with, captured when it
        // started; never looked up again for a session that is already running
        let who = l.meta.launch.as_ref().and_then(|x| x.identity.clone());
        for w in live::rate_json(&live::lock(&l.state), &provider, now) {
            let mut j = [window_json(
                &provider,
                w["window"].as_str().unwrap_or("?"),
                w["used_pct"].as_f64().unwrap_or(0.0),
                w["resets_at"].clone(),
                w["age_s"].as_u64(),
                "rate_limit event",
            )];
            plan_windows::tag_account(&mut j, who.as_ref());
            live_windows.extend(j);
        }
    }
    live_windows
}

pub(crate) fn route_windows(st: &Arc<AppState>) -> Vec<Value> {
    let state = st.clone();
    st.cache.route_windows.get(move || {
        let now = now_secs();
        collect_windows(
            &cached_tools(&state),
            session_windows(&state, now),
            state.external_tools.then(paths::home).as_deref(),
            now,
        )
        .windows
    })
}

pub async fn money(State(st): State<Arc<AppState>>, Query(q): Query<MoneyQ>) -> ApiResult {
    let since = q.since.as_deref().unwrap_or("today").to_string();
    if since != "today" && since != "7d" {
        return Err(bad("since must be today or 7d"));
    }
    blocking(move || {
        let now = now_secs();
        let tools = cached_tools(&st);
        let live_windows = session_windows(&st, now);
        compute(&Input {
            rec: &st.records(),
            tools: &tools,
            balances: if st.external_tools {
                load_balances()
            } else {
                None
            },
            live_windows,
            disk_home: st.external_tools.then(paths::home),
            since: &since,
            now,
            offset: None,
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

#[cfg(test)]
mod tests {
    use crate::util::midnight_at;

    #[test]
    fn reporting_days_follow_both_clock_changes() {
        let t = |day| super::parse_rfc3339(day).unwrap();
        for (change, now, before, after, hours) in [
            ("2026-03-08T07:00:00Z", "2026-03-08T17:00:00Z", -5, -4, 23),
            ("2026-11-01T06:00:00Z", "2026-11-01T17:00:00Z", -4, -5, 25),
        ] {
            let (starts, _) = super::day_boundaries(t(now), |ts| {
                3600 * if ts < t(change) { before } else { after }
            });
            assert_eq!(starts[7] - starts[6], hours * 3600);
            assert_eq!(starts[6] % 86400, (-before * 3600) as u64);
        }
    }

    use super::*;
    use muster_core::plan_windows::window_meta;

    #[test]
    fn the_tools_are_read_side_by_side() {
        // five sources of ~250 ms each: read one after another they take over a second
        fn nap() {
            std::thread::sleep(Duration::from_millis(250));
        }
        let r = ToolReaders {
            meter: || {
                nap();
                Ok(json!({"m": 1}))
            },
            hub: || {
                nap();
                Err("hub down".into())
            },
            hub_accounts: || {
                nap();
                Ok(json!({"accounts": []}))
            },
            ledger: || {
                nap();
                Ok(Ledger::default())
            },
            codex: || {
                nap();
                Err("not signed in".into())
            },
        };
        let t = std::time::Instant::now();
        let tools = load_tools_with(&r);
        let took = t.elapsed();
        assert!(took < Duration::from_millis(600), "{took:?}");
        assert_eq!(tools.meter, Some(json!({"m": 1})));
        assert_eq!(tools.hub_error.as_deref(), Some("hub down"));
        assert_eq!(tools.hub_accounts, Some(json!({"accounts": []})));
        assert!(tools.ledger.is_some());
        assert_eq!(tools.codex_live_error.as_deref(), Some("not signed in"));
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
            disk_home: None,
            since,
            now: NOW,
            offset: Some(0),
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
        meter_on(&rfc3339(NOW)[..10], spent)
    }

    fn meter_on(day: &str, spent: f64) -> Tools {
        Tools {
            meter: Some(
                json!({"day": day, "generated_at": rfc3339(NOW - 5), "global": {"spent_usd": spent},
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
    fn meter_spend_with_no_muster_session_is_the_outside_muster_row() {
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
        assert_eq!(d["charged"]["outside_muster"]["usd"], 1.5);
        let outside = d["charged"]["rows"]["agent"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == OUTSIDE)
            .unwrap()
            .clone();
        assert_eq!(outside["label"], "Outside Muster");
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
        // 7 days: the meter stands in for today, muster's turn rows cover the days before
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

    fn at(
        offset: i64,
        now: &str,
        tools: &Tools,
        rec: &BTreeMap<String, Rec>,
        since: &str,
    ) -> Value {
        compute(&Input {
            rec,
            tools,
            balances: None,
            live_windows: vec![],
            disk_home: None,
            since,
            now: parse_rfc3339(now).unwrap(),
            offset: Some(offset),
        })
        .unwrap()
    }

    #[test]
    fn a_meter_report_for_yesterday_is_not_counted_beside_yesterdays_muster_rows() {
        let route = "claude-nearai-qwen3.8-27b-abliterated";
        let t = |s: &str| parse_rfc3339(s).unwrap();
        // 00:30 UTC on Nov 15; a cached report from before midnight says $5 for Nov 14, which is
        // the same $5 muster's own row records at 23:50 on Nov 14
        let rec = rec_of(&[("a", "claude", route, t("2026-11-14T23:50:00Z"), 5.0, false)]);
        let d = at(
            0,
            "2026-11-15T00:30:00Z",
            &meter_on("2026-11-14", 5.0),
            &rec,
            "7d",
        );
        assert_eq!(d["charged"]["total_usd"], 5.0, "counted twice: {d}");
        assert_reconciled(&d);
        let src = d["source_details"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"].as_str().unwrap().contains("quota"))
            .unwrap();
        assert_eq!(src["used"], false);
        assert!(src["error"].as_str().unwrap().contains("not today"));
        // history: yesterday keeps its muster-row value, today takes nothing from the stale report
        assert_eq!(d["history"]["days"][6]["charged_usd"], 0.0);
        assert_eq!(d["history"]["days"][5]["charged_usd"], 5.0);
        // a report with no day cannot be placed, so it is refused too
        let mut nodays = meter_on("x", 5.0);
        nodays
            .meter
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("day");
        let d = at(0, "2026-11-15T00:30:00Z", &nodays, &rec, "7d");
        assert_eq!(d["charged"]["total_usd"], 5.0);
        // today's own report is used
        let d = at(
            0,
            "2026-11-15T00:30:00Z",
            &meter_on("2026-11-15", 0.5),
            &rec,
            "7d",
        );
        assert_eq!(d["charged"]["total_usd"], 5.5);
    }

    #[test]
    fn the_meter_day_is_compared_in_the_zone_muster_uses_for_midnight() {
        let route = "claude-nearai-qwen3.8-27b-abliterated";
        let t = |s: &str| parse_rfc3339(s).unwrap();
        // New York (UTC-5): 20:00 on Nov 14 local is 01:00 on Nov 15 UTC
        let ny = -5 * 3600;
        let now = "2026-11-15T01:00:00Z";
        let rec = rec_of(&[("a", "claude", route, t("2026-11-14T12:00:00Z"), 1.0, false)]);
        let local_day = at(ny, now, &meter_on("2026-11-14", 3.0), &rec, "today");
        assert_eq!(local_day["charged"]["total_usd"], 3.0);
        let utc_day = at(ny, now, &meter_on("2026-11-15", 3.0), &rec, "today");
        assert_eq!(
            utc_day["charged"]["total_usd"], 1.0,
            "UTC date is not today here"
        );
    }

    fn ledger_of(rows: &[(u64, &str, f64)]) -> Tools {
        Tools {
            ledger: Some(Ledger {
                rows: rows
                    .iter()
                    .map(|(ts, p, usd)| LedgerRow {
                        ts: *ts,
                        provider: p.to_string(),
                        usd: *usd,
                    })
                    .collect(),
                covers_from: 0,
            }),
            ..Tools::default()
        }
    }

    #[test]
    fn the_ledger_gives_every_day_of_the_chart_and_the_seven_day_total() {
        // the operator's ledger on 2026-11-15: $5.04 on Nov 9, $193.59 on Nov 13 and $0.95 today,
        // none of it from an muster session; muster's chart showed $0 for every day before today
        let midnight = midnight_at(NOW, 0);
        let route = "claude-nearai-qwen3.8-27b-abliterated";
        let tools = ledger_of(&[
            (midnight - 6 * 86400 + 3600, "nearai", 5.0),
            (midnight - 2 * 86400 + 60, "abliteration", 181.25),
            (midnight - 2 * 86400 + 7200, "nearai", 12.25),
            (midnight + 600, "nearai", 0.5),
            (NOW - 60, "nearai", 0.25),
        ]);
        // one muster metered turn on Nov 13, inside the ledger's own total for that day
        let rec = rec_of(&[(
            "a",
            "claude",
            route,
            midnight - 2 * 86400 + 7300,
            2.0,
            false,
        )]);
        let d = doc(&rec, &tools, "7d");
        assert_reconciled(&d);
        let days: Vec<f64> = d["history"]["days"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["charged_usd"].as_f64().unwrap())
            .collect();
        assert_eq!(days, [5.0, 0.0, 0.0, 0.0, 193.5, 0.0, 0.75]);
        assert_eq!(d["charged"]["total_usd"], 199.25);
        assert_eq!(d["charged"]["by_provider"]["nearai"], 18.0);
        assert_eq!(d["charged"]["by_provider"]["abliteration"], 181.25);
        assert_eq!(d["charged"]["by_agent"]["claude"], 2.0);
        assert_eq!(d["charged"]["by_agent"][OUTSIDE], 197.25);
        assert_eq!(d["charged"]["outside_muster"]["usd"], 197.25);
        assert_eq!(d["charged"]["by_billing"]["metered"], 199.25);
        // today alone is the ledger's today
        let t = doc(&rec, &tools, "today");
        assert_reconciled(&t);
        assert_eq!(t["charged"]["total_usd"], 0.75);
        assert_eq!(t["charged"]["by_agent"][OUTSIDE], 0.75);
        // the ledger is named as the source of every day
        let src = d["source_details"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "meter spend.jsonl")
            .expect("the ledger is a source");
        assert_eq!(src["used"], true);
        assert_eq!(src["rows"], 5);
    }

    #[test]
    fn with_the_ledger_the_meter_report_is_a_cross_check_never_a_second_count() {
        let midnight = midnight_at(NOW, 0);
        for (report, says) in [
            (0.75, "matches spend.jsonl"),
            (1.75, "differs from spend.jsonl"),
        ] {
            let mut tools = ledger_of(&[(midnight + 60, "nearai", 0.5), (NOW - 5, "nearai", 0.25)]);
            tools.meter = meter(report).meter;
            let d = doc(&BTreeMap::new(), &tools, "today");
            assert_reconciled(&d);
            assert_eq!(
                d["charged"]["total_usd"], 0.75,
                "one instrument: the ledger"
            );
            assert_eq!(d["charged"]["by_provider"]["nearai"], 0.75);
            let src = d["source_details"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["name"] == "agent-patcher quota report --json")
                .unwrap();
            assert!(src["why"].as_str().unwrap().contains(says), "{src}");
            assert_eq!(src["cross_check"]["ledger_today_usd"], 0.75);
            // the caps still come from the report
            assert_eq!(d["meter"]["spent_usd"], report);
        }
    }

    #[test]
    fn seven_days_is_the_seven_local_days_the_chart_shows() {
        // a turn 6 days and 21 hours ago is inside a rolling 168 hours but before the first day of
        // the chart: the headline and the chart's own sum must agree
        let route = "claude-nearai-qwen3.8-27b-abliterated";
        let early = midnight_at(NOW, 0) - 6 * 86400 - 3600;
        assert!(early > NOW - 7 * 86400);
        let rec = rec_of(&[
            ("a", "claude", route, early, 0.5, false),
            ("a", "claude", route, early + 1, 0.25, true),
            ("a", "claude", route, NOW - 60, 1.0, false),
        ]);
        for tools in [Tools::default(), ledger_of(&[(early, "nearai", 0.5)])] {
            let d = doc(&rec, &tools, "7d");
            let chart: f64 = d["history"]["days"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x["charged_usd"].as_f64().unwrap())
                .sum();
            assert_eq!(d["charged"]["total_usd"].as_f64().unwrap(), chart, "{d}");
            assert_eq!(d["charged"]["total_usd"], 1.0);
            assert_eq!(d["est"]["api_value_usd"], 0.0);
            assert_reconciled(&d);
        }
    }

    #[test]
    fn a_ledger_tail_that_starts_inside_the_window_is_flagged_and_days_before_it_fall_back() {
        let midnight = midnight_at(NOW, 0);
        let mut tools = ledger_of(&[(midnight - 86400 + 60, "nearai", 3.0)]);
        tools.ledger.as_mut().unwrap().covers_from = midnight - 86400 + 60;
        let route = "claude-nearai-qwen3.8-27b-abliterated";
        let rec = rec_of(&[("a", "claude", route, midnight - 3 * 86400, 1.0, false)]);
        let d = doc(&rec, &tools, "7d");
        assert_reconciled(&d);
        // the day the ledger does not reach keeps muster's own row; the covered days use the ledger
        assert_eq!(d["history"]["days"][3]["charged_usd"], 1.0);
        assert_eq!(d["history"]["days"][5]["charged_usd"], 3.0);
        let src = d["source_details"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "meter spend.jsonl")
            .unwrap();
        assert!(src["why"].as_str().unwrap().contains("only from"), "{src}");
    }

    #[test]
    fn a_day_the_ledger_tail_starts_inside_adds_musters_morning_to_the_ledgers_afternoon() {
        // yesterday: $4 of muster turns in the morning, then the tail of spend.jsonl starts at noon
        // and records $6 of outside spend; the morning is before the ledger, so neither source
        // alone is the day: it is $4 + $6, not max($4, $6)
        let midnight = midnight_at(NOW, 0);
        let (day5, noon5) = (midnight - 86400, midnight - 86400 + 12 * 3600);
        let route = "claude-nearai-qwen3.8-27b-abliterated";
        let mut tools = ledger_of(&[(noon5, "nearai", 6.0), (midnight + 60, "nearai", 0.5)]);
        tools.ledger.as_mut().unwrap().covers_from = noon5;
        let rec = rec_of(&[
            ("a", "claude", route, day5 + 8 * 3600, 3.0, false),
            ("a", "claude", route, day5 + 9 * 3600, 1.0, false),
        ]);
        let d = doc(&rec, &tools, "7d");
        assert_reconciled(&d);
        assert_eq!(d["history"]["days"][5]["charged_usd"], 10.0, "{d}");
        assert_eq!(d["charged"]["total_usd"], 10.5);
        assert_eq!(d["charged"]["by_agent"]["claude"], 4.0);
        assert_eq!(d["charged"]["by_agent"][OUTSIDE], 6.5);
        assert_eq!(d["charged"]["by_provider"]["nearai"], 10.5);
        assert_eq!(d["charged"]["by_billing"]["metered"], 10.5);
        // the total is known to be incomplete: outside spend before noon is not in the read
        assert_eq!(d["charged"]["incomplete"], true);
        assert!(
            d["charged"]["incomplete_note"]
                .as_str()
                .unwrap()
                .contains("not known"),
            "{d}"
        );
        assert_eq!(d["history"]["days"][5]["incomplete"], true);
        assert_eq!(d["history"]["days"][6]["incomplete"], false);
        // today is wholly inside the ledger: complete
        let t = doc(&rec, &tools, "today");
        assert_reconciled(&t);
        assert_eq!(t["charged"]["total_usd"], 0.5);
        assert_eq!(t["charged"]["incomplete"], false);
        assert!(t["charged"]["incomplete_note"].is_null());
        // an muster turn after noon is inside the ledger's own total: not counted twice
        let rec = rec_of(&[
            ("a", "claude", route, day5 + 8 * 3600, 4.0, false),
            ("a", "claude", route, noon5 + 600, 1.0, false),
        ]);
        let d = doc(&rec, &tools, "7d");
        assert_reconciled(&d);
        assert_eq!(d["history"]["days"][5]["charged_usd"], 10.0, "{d}");
        assert_eq!(d["charged"]["by_agent"]["claude"], 5.0);
        assert_eq!(d["charged"]["by_agent"][OUTSIDE], 5.5);
        // a ledger read whole is complete for every day
        let d = doc(&rec, &ledger_of(&[(noon5, "nearai", 6.0)]), "7d");
        assert_eq!(d["charged"]["incomplete"], false);
        assert_eq!(d["history"]["days"][5]["charged_usd"], 6.0);
    }

    /// The tools as `load_other_tools` leaves them when the ledger read failed with `err` and
    /// agent-patcher is absent.
    fn without_ledger(err: &str) -> Tools {
        Tools {
            ledger_error: Some(err.to_string()),
            meter_error: Some("agent-patcher not found".into()),
            ..Tools::default()
        }
    }

    fn days_incomplete(d: &Value) -> Vec<bool> {
        d["history"]["days"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["incomplete"].as_bool().unwrap())
            .collect()
    }

    #[test]
    fn a_ledger_that_cannot_be_read_leaves_the_total_incomplete() {
        // $4 recorded by muster today and $6 spent outside it, which only the meter's ledger
        // records: with the ledger unread the headline is $4, and it must say it may be low
        let dir = tempfile::tempdir().unwrap();
        let route = "claude-nearai-qwen3.8-27b-abliterated";
        let rec = rec_of(&[("a", "claude", route, NOW - 600, 4.0, false)]);
        let missing = load_ledger_from(&dir.path().join("spend.jsonl"), 0).unwrap_err();
        std::fs::create_dir(dir.path().join("folder.jsonl")).unwrap();
        // a file the reader cannot open is added on Unix only
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut errors = vec![
            ("missing", missing),
            (
                "unreadable",
                load_ledger_from(&dir.path().join("folder.jsonl"), 0).unwrap_err(),
            ),
        ];
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let f = dir.path().join("locked.jsonl");
            std::fs::write(&f, "{\"ts\":\"2026-01-15T08:00:00Z\",\"usd\":6.0}\n").unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();
            if let Err(e) = load_ledger_from(&f, 0) {
                errors.push(("unreadable", e));
            }
        }
        for (what, err) in errors {
            let tools = without_ledger(&err);
            for since in ["today", "7d"] {
                let d = doc(&rec, &tools, since);
                assert_reconciled(&d);
                assert_eq!(d["charged"]["total_usd"], 4.0);
                assert_eq!(d["charged"]["incomplete"], true, "{what} {since}: {d}");
                let note = d["charged"]["incomplete_note"].as_str().unwrap();
                for says in ["spend.jsonl", err.as_str(), "not known", "may be low"] {
                    assert!(note.contains(says), "{what} {since}: {note}");
                }
                assert_eq!(days_incomplete(&d), [true; 7], "{what} {since}");
            }
        }
        // the same with nothing read at all (no tools)
        let d = doc(&rec, &Tools::default(), "today");
        assert_eq!(d["charged"]["incomplete"], true, "{d}");
        assert!(d["history"]["note"]
            .as_str()
            .unwrap()
            .contains("incomplete"));
    }

    #[test]
    fn without_the_ledger_only_a_current_meter_report_completes_today() {
        let route = "claude-nearai-qwen3.8-27b-abliterated";
        let rec = rec_of(&[
            ("a", "claude", route, NOW - 600, 4.0, false),
            ("b", "grok", route, NOW - 2 * 86400, 1.0, false),
        ]);
        let with = |m: Tools| Tools {
            ledger_error: Some("entity not found".into()),
            ..m
        };
        // today's report covers the whole of today: $4 of muster plus $6 outside it, complete
        let tools = with(meter(10.0));
        let t = doc(&rec, &tools, "today");
        assert_eq!(t["charged"]["total_usd"], 10.0);
        assert_eq!(t["charged"]["incomplete"], false, "{t}");
        assert!(t["charged"]["incomplete_note"].is_null());
        // the days before today have only muster's rows: not known in full
        let w = doc(&rec, &tools, "7d");
        assert_reconciled(&w);
        assert_eq!(w["charged"]["total_usd"], 11.0);
        assert_eq!(w["charged"]["incomplete"], true, "{w}");
        assert_eq!(
            days_incomplete(&w),
            [true, true, true, true, true, true, false]
        );
        let note = w["charged"]["incomplete_note"].as_str().unwrap();
        assert!(
            note.contains("spend.jsonl") && note.contains("days before"),
            "{note}"
        );
        // today's report is missing: today is muster's $4, and incomplete
        let t = doc(&rec, &without_ledger("entity not found"), "today");
        assert_eq!(t["charged"]["total_usd"], 4.0);
        assert_eq!(t["charged"]["incomplete"], true, "{t}");
        let note = t["charged"]["incomplete_note"].as_str().unwrap();
        assert!(note.contains("agent-patcher not found"), "{note}");
        // a report for yesterday is not today's
        let t = doc(
            &rec,
            &with(meter_on(&rfc3339(NOW - 86400)[..10], 10.0)),
            "today",
        );
        assert_eq!(t["charged"]["total_usd"], 4.0);
        assert_eq!(t["charged"]["incomplete"], true, "{t}");
        assert!(t["charged"]["incomplete_note"]
            .as_str()
            .unwrap()
            .contains("not today"));
        // a report made long ago is used, but spend since it was made is not in it
        let mut old = with(meter(10.0));
        old.meter.as_mut().unwrap()["generated_at"] = json!(rfc3339(NOW - STALE_S - 120));
        let t = doc(&rec, &old, "today");
        assert_eq!(t["charged"]["total_usd"], 10.0);
        assert_eq!(t["charged"]["incomplete"], true, "{t}");
        assert!(days_incomplete(&t)[6]);
        assert!(t["charged"]["incomplete_note"]
            .as_str()
            .unwrap()
            .contains("17 min ago"));
        // with the whole ledger read, a missing report changes nothing: the ledger is the record
        let mut whole = ledger_of(&[(NOW - 60, "nearai", 6.0)]);
        whole.meter_error = Some("agent-patcher not found".into());
        let t = doc(&rec, &whole, "7d");
        assert_eq!(t["charged"]["incomplete"], false, "{t}");
        assert_eq!(days_incomplete(&t), [false; 7]);
    }

    #[test]
    fn the_ledger_reader_reads_a_bounded_tail_regular_files_only() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("spend.jsonl");
        let line = |ts: &str, p: Option<&str>, usd: f64| {
            let mut v = json!({"ts": ts, "model": "m", "input_tokens": 1, "usd": usd});
            if let Some(p) = p {
                v["provider"] = json!(p);
            }
            format!("{v}\n")
        };
        let body = [
            line("2026-11-01T10:00:00.000Z", None, 9.0),
            line("2026-11-15T05:15:19.561Z", Some("nearai"), 0.25),
            "not json\n".to_string(),
            line("2026-11-15T06:00:00Z", None, 0.5),
            r#"{"ts":"2026-11-15T07:00:00Z","usd":"x"}"#.to_string() + "\n",
        ]
        .concat();
        std::fs::write(&f, &body).unwrap();
        let since = parse_rfc3339("2026-11-10T00:00:00Z").unwrap();
        let l = load_ledger_from(&f, since).unwrap();
        assert_eq!(l.covers_from, 0, "the whole file was read");
        assert_eq!(
            l.rows,
            vec![
                LedgerRow {
                    ts: parse_rfc3339("2026-11-15T05:15:19Z").unwrap(),
                    provider: "nearai".into(),
                    usd: 0.25
                },
                // a row with no provider is abliteration, as `rocco-meter spend` counts it
                LedgerRow {
                    ts: parse_rfc3339("2026-11-15T06:00:00Z").unwrap(),
                    provider: "abliteration".into(),
                    usd: 0.5
                },
            ]
        );
        // a tail read drops the cut first line and says where it starts
        let (b, whole) = crate::util::read_plain_tail(&f, 60).unwrap();
        assert!(!whole && b.len() <= 60);
        assert!(std::str::from_utf8(&b)
            .unwrap()
            .lines()
            .all(|l| !l.is_empty()));
        assert!(load_ledger_from(&d.path().join("missing.jsonl"), 0).is_err());
        #[cfg(unix)]
        {
            let link = d.path().join("link.jsonl");
            std::os::unix::fs::symlink(&f, &link).unwrap();
            assert!(
                load_ledger_from(&link, 0).is_err(),
                "a symlink is not followed"
            );
        }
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

    fn hub_with(plan: Value) -> Tools {
        let mut p = plan;
        p["fetchedAt"] = json!((NOW - 10) * 1000);
        Tools {
            hub: Some(json!({ "plan": p })),
            ..Tools::default()
        }
    }

    fn pw(d: &Value) -> Vec<muster_core::routes::PlanWindow> {
        d["plan_windows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| muster_core::routes::PlanWindow {
                window: w["window"].as_str().unwrap().into(),
                used_pct: w["used_pct"].as_f64().unwrap(),
                resets_at: None,
                stale: false,
                reset_passed: false,
            })
            .collect()
    }

    #[test]
    fn a_scoped_window_without_a_label_is_an_unknown_scope_that_applies_to_no_route() {
        let reset = "2026-11-20T03:59:59+00:00";
        for scoped in [
            json!({"percent": 100, "resetsAt": reset}),
            json!({"percent": 100, "resetsAt": reset, "label": ""}),
            json!({"percent": 100, "resetsAt": reset, "label": "  "}),
        ] {
            let hub = hub_with(json!({
                "sevenDay": {"percent": 6, "resetsAt": reset}, "scopedWeekly": scoped}));
            let d = doc(&BTreeMap::new(), &hub, "today");
            let ws = d["plan_windows"].as_array().unwrap();
            // it coexists with the real weekly window instead of replacing or hiding it
            assert_eq!(ws.len(), 2, "{ws:?}");
            let all = ws.iter().find(|w| w["window_id"] == "week").unwrap();
            assert_eq!(all["used_pct"], 6.0);
            let unk = ws
                .iter()
                .find(|w| w["window_id"] == "week:unknown")
                .unwrap();
            assert_eq!(unk["label"], "Week \u{b7} unknown scope");
            // and no model's route is limited by it
            for model in ["Opus 5.5", "Fable 5.2", "Sonnet 5"] {
                let u = muster_core::routes::plan_use(model, &pw(&d)).unwrap();
                assert!(u.limited.is_none(), "{model}: {u:?}");
                assert_eq!(u.text, "week 6%");
            }
        }
        // alone, it gives no route any use text at all
        let hub = hub_with(json!({"scopedWeekly": {"percent": 100, "resetsAt": reset}}));
        let d = doc(&BTreeMap::new(), &hub, "today");
        assert_eq!(muster_core::routes::plan_use("Opus", &pw(&d)), None);
    }

    #[test]
    fn window_labels_with_case_folding_unicode_do_not_panic() {
        // the Kelvin sign lowercases to `k` (shorter); the dotted capital I grows
        assert_eq!(
            window_meta("weekly \u{212A}imi").1,
            "Week \u{b7} \u{212A}imi"
        );
        assert_eq!(window_meta("weekly \u{212A}").0, "week:k");
        assert_eq!(window_meta("5-HOUR \u{130}x").1, "5 hours \u{b7} \u{130}x");
        assert_eq!(window_meta("\u{212A}onthly").1, "\u{212A}onthly");
        for bad in [
            "wee\u{212A}ly",
            "5-hou\u{130}",
            "\u{130}",
            "weekl\u{130}",
            "\u{212A}\u{212A}",
        ] {
            let _ = window_meta(bad);
        }
        let hub = hub_with(json!({"scopedWeekly": {"percent": 50, "label": "\u{212A}imi"}}));
        let d = doc(&BTreeMap::new(), &hub, "today");
        assert_eq!(d["plan_windows"][0]["window"], "weekly \u{212A}imi");
    }

    #[test]
    fn the_balance_reader_is_bounded_regular_file_only_and_masks_credentials() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("balance-live.json");
        let secret = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
        let doc = json!({"nearai": {"left": 1.0, "fetched_at": rfc3339(NOW - 500),
            "error": format!("HTTP 401 Authorization: Bearer {secret} password=hunter2hunter2"),
            "error_at": rfc3339(NOW - 5), "source": format!("api_key={secret}")}});
        std::fs::write(&f, doc.to_string()).unwrap();
        let b = load_balances_from(&f).expect("a normal file reads");
        let out = compute(&Input {
            rec: &BTreeMap::new(),
            tools: &Tools::default(),
            balances: Some(b),
            live_windows: vec![],
            disk_home: None,
            since: "today",
            now: NOW,
            offset: Some(0),
        })
        .unwrap();
        let text = out["balances"].to_string();
        assert!(
            !text.contains(secret) && !text.contains("hunter2"),
            "{text}"
        );
        // oversized: valid JSON padded past the cap is refused, not read whole
        let big = format!("{{\"pad\": \"{}\"}}", "x".repeat(BALANCE_CAP as usize));
        std::fs::write(&f, big).unwrap();
        assert!(load_balances_from(&f).is_none());
        assert!(load_balances_from(&d.path().join("missing.json")).is_none());
        #[cfg(unix)]
        {
            std::fs::write(&f, "{}").unwrap();
            let link = d.path().join("link.json");
            std::os::unix::fs::symlink(&f, &link).unwrap();
            assert!(
                load_balances_from(&link).is_none(),
                "a symlink is not followed"
            );
            assert!(load_balances_from(&f).is_some());
        }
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
            disk_home: None,
            since: "today",
            now: NOW,
            offset: Some(0),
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

    #[test]
    fn money_carries_the_codex_window_from_the_rollout_files_and_lists_the_unsourced_providers() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join(".codex/sessions/2026/11/15");
        std::fs::create_dir_all(&d).unwrap();
        let at = "2026-11-15T16:36:47.353Z";
        std::fs::write(
            d.join("rollout-x.jsonl"),
            format!(r#"{{"timestamp":"{at}","type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"limit_id":"codex","primary":{{"used_percent":5.0,"window_minutes":10080,"resets_at":{}}},"secondary":null,"plan_type":"pro"}}}}}}"#, NOW + 90_000) + "\n",
        )
        .unwrap();
        let rec = BTreeMap::new();
        let d = compute(&Input {
            rec: &rec,
            tools: &Tools::default(),
            balances: None,
            live_windows: vec![],
            disk_home: Some(t.path().to_path_buf()),
            since: "today",
            now: NOW,
            offset: Some(0),
        })
        .unwrap();
        let w = d["plan_windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["provider"] == "OpenAI")
            .expect("an OpenAI window");
        assert_eq!(w["used_pct"], 5.0);
        assert_eq!(w["label"], "Week \u{b7} all models");
        assert_eq!(w["source"], "codex rollout file");
        let miss: Vec<&str> = d["plan_windows_missing"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["provider"].as_str())
            .collect();
        assert!(miss.contains(&"Moonshot") && miss.contains(&"xAI") && !miss.contains(&"OpenAI"));
    }

    #[test]
    fn money_carries_codexs_own_answer_tied_to_the_account_it_names() {
        // the shape of a real `account/rateLimits/read` answer (codex-cli 0.167.2); fake values
        let snap = json!({"limitId": "codex", "limitName": null, "planType": "pro",
            "primary": {"usedPercent": 41, "windowDurationMins": 10080, "resetsAt": NOW + 90_000},
            "secondary": null, "credits": {"balance": "0", "hasCredits": false, "unlimited": false}});
        let tools = Tools {
            codex_live: Some(plan_windows::CodexLive {
                result: json!({"accountId": "FAKE-ACCT-A", "rateLimits": snap, "rateLimitsByLimitId": {"codex": snap}}),
                at: NOW - 20,
            }),
            ..Tools::default()
        };
        let rec = BTreeMap::new();
        let d = compute(&Input {
            rec: &rec,
            tools: &tools,
            balances: None,
            live_windows: vec![],
            disk_home: None,
            since: "today",
            now: NOW,
            offset: Some(0),
        })
        .unwrap();
        let w = d["plan_windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["provider"] == "OpenAI")
            .expect("an OpenAI window");
        assert_eq!(w["used_pct"], 41.0);
        assert_eq!(w["age_s"], 20);
        assert_eq!(w["source"], plan_windows::CODEX_LIVE_SOURCE);
        assert_eq!(w["account"]["key"], "openai:FAKE-ACCT-A");
        let src = d["source_details"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == plan_windows::CODEX_LIVE_SOURCE)
            .unwrap();
        assert_eq!(src["used"], true);
        // a failed read is said, never hidden
        let failed = Tools {
            codex_live_error: Some("account/rateLimits/read: timed out".into()),
            ..Tools::default()
        };
        let d = compute(&Input {
            rec: &rec,
            tools: &failed,
            balances: None,
            live_windows: vec![],
            disk_home: None,
            since: "today",
            now: NOW,
            offset: Some(0),
        })
        .unwrap();
        assert!(d["sources"].as_array().unwrap().iter().any(|s| s
            .as_str()
            .unwrap()
            .contains("not used: account/rateLimits/read: timed out")));
    }
}

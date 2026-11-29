//! `muster doctor`, `muster routes`, `muster fleet` and `muster sessions info|changes|diff`: the documents
//! of the matching `/api/v1` endpoints, built by `muster_server::report` from the same code the
//! endpoints run. `--json` prints the endpoint's document; the plain output stays short.

use anyhow::{bail, Result};
use muster_core::doctor;
use muster_core::probe::{self, ProbeOpts};
use muster_core::registry::Registry;
use muster_core::sanitize;
use muster_server::report;
use serde_json::{json, Value};
use std::process::ExitCode;

fn print_json(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// One `--refresh` row. The reason can come from an agent's own error text, so it is masked here
/// again, at the output boundary.
pub fn refresh_line(n: &str, r: &Result<usize, String>) -> String {
    match r {
        Ok(k) => format!("{n}: {k} models offered"),
        Err(e) => format!(
            "{n}: could not read the model list ({})",
            sanitize::mask_trunc(e, 160)
        ),
    }
}

/// Read each ACP agent's model list again (no prompt) and save the sheets, as Doctor's "Run the
/// check again" does. The rows go to stderr unless the output is JSON.
fn refresh(reg: &Registry, only: Option<&str>, json: bool) {
    let rows = probe::refresh_catalogues(reg, only, &ProbeOpts::default());
    if !json {
        for (n, r) in &rows {
            eprintln!("{}", refresh_line(n, r));
        }
    }
}

/// The account line of a launch document: its label, and its state when it is not signed in.
fn account_line(a: &Value) -> String {
    if !a.is_object() {
        return "-".into();
    }
    let state = s(&a["state"]);
    match state {
        "" | "signed_in" => s(&a["label"]).to_string(),
        other => format!("{} ({})", s(&a["label"]), other.replace('_', " ")),
    }
}

/// `muster doctor [--refresh]`: `GET /api/v1/doctor[?refresh=true]`.
pub fn doctor(reg: &Registry, json: bool, refresh_first: bool) -> Result<ExitCode> {
    if refresh_first {
        refresh(reg, None, json);
    }
    let v = report::doctor_report(reg, &muster_core::paths::muster_home());
    if json {
        print_json(&v);
        return Ok(ExitCode::SUCCESS);
    }
    for a in v["agents"].as_array().into_iter().flatten() {
        println!(
            "{:12} found={:5} version={:10} driver={:17} headless={:5} start={}{}",
            format!("{} ({})", s(&a["display"]), s(&a["name"])),
            a["binary_found"],
            a["version"].as_str().unwrap_or("-"),
            s(&a["driver"]),
            a["headless_resolved"],
            if a["ready"] == true {
                "ready"
            } else {
                a["headline"].as_str().unwrap_or("not ready")
            },
            a["fix"]
                .as_str()
                .map(|f| format!("  [{f}]"))
                .unwrap_or_default(),
        );
    }
    for a in v["agents"].as_array().into_iter().flatten() {
        if a["ready"] != true {
            println!(
                "{}: {}{}",
                s(&a["name"]),
                s(&a["headline"]),
                a["fix"]
                    .as_str()
                    .map(|f| format!(" -> {f}"))
                    .unwrap_or_default()
            );
        }
    }
    // the hub, the meter and agent-patcher are optional companions: each is reported only when
    // its tool is installed
    let sv = &v["services"];
    if let Some(hub) = sv.get("hub") {
        println!(
            "hub {}: {}",
            doctor::HUB_ADDR,
            if hub["reachable"] == true {
                "reachable"
            } else {
                "NOT reachable"
            }
        );
    }
    if let Some(meter) = sv.get("meter_front_door") {
        println!(
            "meter front door {}{}: {}",
            doctor::METER_ADDR,
            doctor::METER_HEALTH_PATH,
            if meter["healthy"] == true {
                "healthy"
            } else {
                "NOT healthy"
            }
        );
    }
    if v["agent_patcher"]["found"] == false {
        println!("agent-patcher: not installed (optional)");
    } else {
        println!("agent-patcher drift: {}", v["agent_patcher"]["drift"]);
    }
    println!(
        "{} of {} agents ready to start; headless command resolved for {}; banned ids in output: {}",
        v["summary"]["ready"],
        v["summary"]["agents_total"],
        v["summary"]["headless_resolved"],
        v["summary"]["banned_ids"]
    );
    let sheets = v["probes"].as_array().cloned().unwrap_or_default();
    if sheets.is_empty() {
        println!("probe sheets: none saved (muster probe --all saves them)");
    } else {
        println!("probe sheets (handshake only, no prompt):");
        for p in &sheets {
            println!(
                "  {}  probed {}",
                probe::summary_line(&p["sheet"]),
                p["at"].as_str().unwrap_or("-")
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `muster routes [agent] [--build b] [--refresh]`: per agent `GET /api/v1/routes?agent=&build=`,
/// with the gateway catalogue and the plan windows above them.
pub fn routes(
    reg: &Registry,
    agent: Option<&str>,
    build: Option<&str>,
    json: bool,
    refresh_first: bool,
) -> Result<ExitCode> {
    if let Some(a) = agent {
        if reg.get(a).is_none() {
            bail!(
                "unknown agent {} (see muster agents)",
                sanitize::clean_trunc(a, 40)
            );
        }
    }
    if build.is_some() && agent.is_none() {
        bail!("--build names a build of one agent; give the agent too");
    }
    if refresh_first {
        refresh(reg, agent, json);
    }
    let r = report::routes_report(reg, agent, build, &muster_core::paths::muster_home());
    let gw = &r.gateway;
    let dropped: usize = r
        .agents
        .iter()
        .map(|a| a["banned_routes_dropped"].as_u64().unwrap_or(0) as usize)
        .sum();
    let mut v = json!({
        "gateway": {
            "source": gw.source.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "models": gw.models.len(), "error": gw.error, "rejected_ids": gw.rejected_ids,
        },
        "agents": r.agents,
        "plan_windows": r.plan_windows.windows,
        "plan_windows_missing": r.plan_windows.missing,
        "banned_routes_dropped": dropped,
        "banned_ids": 0,
    });
    v["banned_ids"] = json!(doctor::count_banned(&v));
    if json {
        print_json(&v);
        return Ok(ExitCode::SUCCESS);
    }
    match &gw.error {
        Some(e) => println!("gateway catalogue: unavailable ({e})"),
        None => println!(
            "gateway catalogue: {} models via rocco-agents",
            gw.models.len()
        ),
    }
    for a in v["agents"].as_array().into_iter().flatten() {
        println!(
            "\n{}: {} routes ({} plan, {} gateway) · account {}{}",
            s(&a["agent"]),
            a["route_count"],
            a["plan_routes"],
            a["gateway_routes"],
            account_line(&a["account"]),
            if a["installed"] == false {
                " · not installed"
            } else {
                ""
            }
        );
        for x in a["routes"].as_array().into_iter().flatten() {
            println!(
                "  {:8} {:11} {}  [{}]",
                s(&x["kind"]),
                s(&x["billing"]),
                s(&x["label"]),
                s(&x["where_note"])
            );
            if let Some(text) = x["plan_use"].as_str() {
                let at = x["limit"]["window"]
                    .as_str()
                    .map(|w| format!("   LIMIT REACHED: {w}"))
                    .unwrap_or_default();
                println!("  {:20} plan use: {text}{at}", "");
            }
            let note = s(&x["note"]);
            match s(&x["health"]) {
                "ok" | "" if note.is_empty() => {}
                "ok" | "" => println!("  {:20} {note}", ""),
                h => println!("  {:20} {h}: {note}", ""),
            }
        }
    }
    if dropped > 0 {
        println!("\n{dropped} banned route(s) dropped");
    }
    Ok(ExitCode::SUCCESS)
}

/// `muster fleet`: `GET /api/v1/fleet`.
pub fn fleet(reg: &Registry, json: bool) -> Result<ExitCode> {
    let v = report::fleet_report(reg, &muster_core::paths::muster_home());
    if json {
        print_json(&v);
        return Ok(ExitCode::SUCCESS);
    }
    println!(
        "{:8} {:13} {:12} {:>3}  {:34} ACCOUNT",
        "AGENT", "HEALTH", "VERSION", "7D", "LAST ROUTE"
    );
    for r in v.as_array().into_iter().flatten() {
        let route = r["last_route_label"]
            .as_str()
            .or(r["last_route"].as_str())
            .unwrap_or("-");
        println!(
            "{:8} {:13} {:12} {:>3}  {:34} {}",
            s(&r["agent"]),
            s(&r["health_label"]),
            r["version"].as_str().unwrap_or("-"),
            r["sessions_7d"],
            sanitize::clean_trunc(route, 34),
            account_line(&r["account"]),
        );
        if let Some(why) = r["health_short"].as_str() {
            println!("  {why}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn usd(v: &Value) -> String {
    let n = v.as_f64().unwrap_or(0.0);
    if n < 0.01 {
        format!("${n:.3}")
    } else {
        format!("${n:.2}")
    }
}

/// A cost document (`{"charged_usd", "est_usd"}`) in a few words; estimates are marked `~`.
pub fn cost_words(c: &Value) -> Option<String> {
    let ch = c["charged_usd"].as_f64()?;
    let es = c["est_usd"].as_f64().unwrap_or(0.0);
    Some(match (ch > 0.0, es > 0.0) {
        (true, true) => format!(
            "{} charged, ~{} est",
            usd(&c["charged_usd"]),
            usd(&c["est_usd"])
        ),
        (true, false) => format!("{} charged", usd(&c["charged_usd"])),
        (false, true) => format!("~{} est", usd(&c["est_usd"])),
        (false, false) => "$0".into(),
    })
}

/// `muster sessions info <id>`: `GET /api/v1/sessions/{id}` of a recorded session.
/// `muster sessions context <id>`: the `/api/v1/sessions/{id}/context` document of a recorded
/// session. `--refresh` asks a LIVE session for a fresh breakdown, which only the process that
/// runs the session can do (the web UI's Refresh button or `POST .../context/refresh`); this
/// command has no live session, so it says so and prints the recorded one.
pub fn session_context(
    reg: &Registry,
    query: &str,
    json: bool,
    refresh: bool,
    watch: bool,
) -> Result<ExitCode> {
    let home = muster_core::paths::muster_home();
    let id = crate::sessions::resolve_session(&home, query)?;
    if watch {
        return watch_context(reg, &home, &id, json);
    }
    let Some(d) = report::session_context(reg, &home, &id) else {
        bail!("session {id} has no launch row in {}", home.display());
    };
    if refresh {
        eprintln!("note: --refresh needs a live session; sessions run inside `muster web` or the desktop app, so use the Refresh button of the Context window. Printing the last recorded breakdown.");
    }
    if json {
        print_json(&d);
        return Ok(ExitCode::SUCCESS);
    }
    print!("{}", context_text(&id, &d));
    Ok(ExitCode::SUCCESS)
}

/// `muster sessions context <id> --watch`: the session's transcript is followed as it grows (any muster
/// process records it: the web UI, the desktop app, `muster run`), so this needs no server and no
/// token. The whole breakdown first, then one line per change (`--json`: one document per change),
/// until the session ends.
fn watch_context(reg: &Registry, home: &std::path::Path, id: &str, json: bool) -> Result<ExitCode> {
    use std::io::Write;
    use std::time::{Duration, Instant};
    let Some(mut w) = report::ContextWatch::open(reg, home, &muster_core::paths::home(), id) else {
        bail!("session {id} has no launch row in {}", home.display());
    };
    let mut prev: Option<Value> = None;
    // a change the line does not show (a tool's output, a breakdown of the same size) prints nothing
    let mut said = String::new();
    let mut checked = Instant::now();
    loop {
        let ended = if checked.elapsed() >= Duration::from_secs(2) || prev.is_none() {
            checked = Instant::now();
            w.ended()
        } else {
            false
        };
        if let Some(v) = w.poll() {
            let mut out = std::io::stdout().lock();
            if json {
                let _ = writeln!(out, "{v}");
            } else {
                match &prev {
                    None => {
                        let _ = write!(out, "{}", context_text(id, &v));
                        if v["live"] == true {
                            let _ = writeln!(out, "watching (one line per change; Ctrl-C stops)");
                        }
                    }
                    Some(p) => {
                        let line = context_line(&v, p, "");
                        if line != said {
                            let _ = writeln!(out, "{}{}", clock(), line);
                            said = line;
                        }
                    }
                }
            }
            let _ = out.flush();
            prev = Some(v);
        }
        if ended || prev.as_ref().is_some_and(|v| v["live"] == false) {
            if !json {
                println!("the session has ended");
            }
            return Ok(ExitCode::SUCCESS);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// `HH:MM:SSZ` (UTC) of now.
fn clock() -> String {
    let now = muster_core::record::now();
    format!("{}Z", now.get(11..19).unwrap_or(""))
}

/// One line of `--watch`: what changed against the view printed before (numbers and fixed words
/// only, so nothing the agent wrote reaches the terminal).
pub fn context_line(v: &Value, prev: &Value, at: &str) -> String {
    let last_total = |d: &Value| {
        d["series"]
            .as_array()
            .and_then(|a| a.last())
            .and_then(|p| p["total"].as_u64())
    };
    let mut parts: Vec<String> = Vec::new();
    let r = &v["running"];
    if r.is_object() {
        let n = r["api_calls"].as_u64().unwrap_or(0);
        parts.push(format!(
            "turn {} running · {n} API call{}",
            r["turn"],
            if n == 1 { "" } else { "s" }
        ));
    } else if v["live"] == false {
        parts.push("ended".into());
    } else if let Some(t) = v["series"].as_array().and_then(|a| a.last()) {
        parts.push(format!("after turn {}", t["turn"]));
    }
    let max = v["latest"]["max"].as_u64().unwrap_or(0);
    if let Some(t) = last_total(v) {
        let delta = match last_total(prev) {
            Some(q) if q != t => {
                let d = t as i64 - q as i64;
                format!(
                    " ({}{})",
                    if d > 0 { "+" } else { "-" },
                    tok(d.unsigned_abs())
                )
            }
            _ => String::new(),
        };
        let of = if max > 0 {
            format!(" of {}", tok(max))
        } else {
            String::new()
        };
        parts.push(format!("context {}{delta}{of}", tok(t)));
    }
    let calls: u64 = v["latest"]["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| c["calls"].as_u64().unwrap_or(0))
        .sum();
    let mcp: u64 = v["latest"]["mcp"]["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| c["calls"].as_u64().unwrap_or(0))
        .sum();
    if calls > 0 {
        parts.push(format!(
            "{calls} tool call{}{}",
            if calls == 1 { "" } else { "s" },
            if mcp > 0 {
                format!(" ({mcp} MCP)")
            } else {
                String::new()
            }
        ));
    }
    let (lt, pt) = (&v["latest"]["total"], &prev["latest"]["total"]);
    if v["origin"] == "agent"
        && lt.is_u64()
        && (lt != pt || v["latest_in_turn"] != prev["latest_in_turn"])
    {
        parts.push(format!(
            "breakdown {} {}",
            tok(lt.as_u64().unwrap_or(0)),
            if v["latest_in_turn"] == true {
                "during the turn"
            } else {
                "after the turn"
            }
        ));
    }
    format!("{at}  {}", parts.join(" · "))
}

fn tok(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

/// The plain output: the stack of categories with their share of the window, the deferred ones,
/// MCP, the tool calls and what the agent does not report.
/// A name from the document, cleaned again at the output boundary (never a raw control sequence).
fn nm(v: &Value) -> String {
    sanitize::mask_trunc(s(v), 80)
}

/// What the agent loads by itself: its instruction files (path and tokens), skills, custom agents
/// and commands, whoever reported them (the agent, or muster from the agent's conventions).
fn loaded_text(o: &mut String, d: &Value) {
    use std::fmt::Write;
    let l = &d["latest"];
    let files = l["memory_files"].as_array().cloned().unwrap_or_default();
    if !files.is_empty() || d["origins"]["memory"] == "muster" {
        let sum: u64 = files
            .iter()
            .map(|f| f["tokens"].as_u64().unwrap_or(0))
            .sum();
        let _ = writeln!(o, "memory files: {} ({})", files.len(), tok(sum));
        for f in files.iter().take(8) {
            let _ = writeln!(
                o,
                "  {:<52}{:>9}",
                sanitize::mask_trunc(s(&f["path"]), 52),
                tok(f["tokens"].as_u64().unwrap_or(0))
            );
        }
        if files.len() > 8 {
            let _ = writeln!(o, "  … {} more", files.len() - 8);
        }
    }
    let count = |k: &str| {
        l[k].as_object().map(|c| {
            format!(
                "{} ({})",
                c["count"].as_u64().unwrap_or(0),
                tok(c["tokens"].as_u64().unwrap_or(0))
            )
        })
    };
    let row: Vec<String> = [
        ("skills", "skills"),
        ("agents", "custom agents"),
        ("slash_commands", "commands"),
    ]
    .iter()
    .filter_map(|(k, label)| count(k).map(|c| format!("{label} {c}")))
    .collect();
    if !row.is_empty() {
        let _ = writeln!(o, "{}", row.join(" · "));
    }
}

pub fn context_text(id: &str, d: &Value) -> String {
    use std::fmt::Write;
    let mut o = String::new();
    let l = &d["latest"];
    let _ = writeln!(
        o,
        "session {id} · {} · {} ({})",
        s(&d["agent"]),
        if d["live"] == true { "live" } else { "ended" },
        if d["origin"] == "agent" {
            "the agent's own breakdown"
        } else {
            "built by Muster"
        }
    );
    if l.is_null() {
        let _ = writeln!(o, "no breakdown yet: it arrives after the first turn");
    } else {
        let (total, max) = (
            l["total"].as_u64().unwrap_or(0),
            l["max"].as_u64().unwrap_or(0),
        );
        let pct = |n: u64| {
            if max > 0 {
                format!("{:5.1}%", n as f64 * 100.0 / max as f64)
            } else {
                "     -".into()
            }
        };
        let _ = writeln!(
            o,
            "{} of {} tokens in context ({}) · turn {} · {}",
            tok(total),
            if max > 0 { tok(max) } else { "?".into() },
            pct(total).trim(),
            l["turn"],
            l["model"].as_str().unwrap_or("model not named")
        );
        for k in l["categories"].as_array().into_iter().flatten() {
            let kind = s(&k["kind"]);
            let t = k["tokens"].as_u64().unwrap_or(0);
            let tag = if kind == "used" {
                String::new()
            } else {
                format!("  [{kind}]")
            };
            let _ = writeln!(o, "  {:<28}{:>9}  {}{tag}", nm(&k["name"]), tok(t), pct(t));
        }
        if let Some(t) = l["autocompact_threshold"].as_u64() {
            let _ = writeln!(o, "compacts at {} ({})", tok(t), pct(t).trim());
        }
        let m = &l["mcp"];
        let servers = m["servers"].as_array().cloned().unwrap_or_default();
        if !servers.is_empty() {
            let mut by: std::collections::BTreeMap<String, usize> = Default::default();
            for sv in &servers {
                *by.entry(s(&sv["status"]).to_string()).or_default() += 1;
            }
            let counts: Vec<String> = by.iter().map(|(k, v)| format!("{v} {k}")).collect();
            let _ = writeln!(o, "MCP: {} servers ({})", servers.len(), counts.join(", "));
            let mut top: Vec<&Value> = servers.iter().collect();
            top.sort_by_key(|x| std::cmp::Reverse(x["tokens"].as_u64().unwrap_or(0)));
            for sv in top.into_iter().take(5) {
                let calls = sv["calls"].as_u64().unwrap_or(0);
                let _ = writeln!(
                    o,
                    "  {:<28}{:>9}  {} · {} tools{}",
                    nm(&sv["name"]),
                    tok(sv["tokens"].as_u64().unwrap_or(0)),
                    s(&sv["status"]),
                    sv["tools"],
                    if calls > 0 {
                        format!(" · {calls} calls")
                    } else {
                        String::new()
                    }
                );
            }
            let (ld, df) = (
                m["tokens_loaded"].as_u64().unwrap_or(0),
                m["tokens_deferred"].as_u64().unwrap_or(0),
            );
            if ld + df > 0 {
                let _ = writeln!(o, "  in context {} · deferred {}", tok(ld), tok(df));
            }
        }
        let calls = l["tool_calls"].as_array().cloned().unwrap_or_default();
        let n: u64 = calls.iter().map(|c| c["calls"].as_u64().unwrap_or(0)).sum();
        let _ = writeln!(o, "tool calls: {n}");
        for c in calls.iter().take(8) {
            let est = if c["est"] == true {
                let t = c["call_tokens"].as_u64().unwrap_or(0)
                    + c["result_tokens"].as_u64().unwrap_or(0);
                format!("  ~{} tokens (Muster estimate)", tok(t))
            } else {
                String::new()
            };
            let _ = writeln!(o, "  {:<36}{:>6}{est}", nm(&c["name"]), c["calls"]);
        }
        loaded_text(&mut o, d);
    }
    // where each section came from: the agent, muster (derived or estimated), or nobody
    let order = [
        "total",
        "window",
        "compaction",
        "categories",
        "memory",
        "mcp",
        "skills",
        "agents",
        "commands",
        "tools",
        "messages",
    ];
    let parts: Vec<String> = order
        .iter()
        .filter(|k| d["origins"][**k].is_string())
        .map(|k| format!("{k} {}", nm(&d["origins"][*k])))
        .collect();
    if !parts.is_empty() {
        let _ = writeln!(o, "sources: {}", parts.join(" · "));
    }
    let series = d["series"].as_array().cloned().unwrap_or_default();
    if !series.is_empty() {
        let trims = series.iter().filter(|p| p["trimmed"] == true).count();
        let last = series
            .last()
            .map(|p| p["total"].as_u64().unwrap_or(0))
            .unwrap_or(0);
        let turns = series
            .iter()
            .filter_map(|p| p["turn"].as_u64())
            .filter(|t| *t > 0)
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        let _ = writeln!(
            o,
            "grew over {turns} turn{} ({} point{}, one per API call) to {}{}",
            if turns == 1 { "" } else { "s" },
            series.len(),
            if series.len() == 1 { "" } else { "s" },
            tok(last),
            if trims > 0 {
                format!(" ({trims} trimmed)")
            } else {
                String::new()
            }
        );
    }
    let nr: Vec<&str> = d["not_reported"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !nr.is_empty() {
        let _ = writeln!(o, "not reported by {}: {}", s(&d["agent"]), nr.join(", "));
    }
    o
}

pub fn session_info(query: &str, json: bool) -> Result<ExitCode> {
    let home = muster_core::paths::muster_home();
    let id = crate::sessions::resolve_session(&home, query)?;
    let Some(d) = report::session_detail(&home, &id) else {
        bail!("session {id} has no launch row in {}", home.display());
    };
    if json {
        print_json(&d);
        return Ok(ExitCode::SUCCESS);
    }
    println!("session {id}");
    println!(
        "{} · {} · {} · started {} · ended {}",
        s(&d["label"]),
        s(&d["billing"]),
        s(&d["status"]),
        d["started_at"].as_str().unwrap_or("-"),
        d["ended_at"].as_str().unwrap_or("-")
    );
    if let Some(c) = d["cwd"].as_str() {
        let branch = d["branch"]
            .as_str()
            .map(|b| format!(" (branch {b})"))
            .unwrap_or_default();
        println!("in {c}{branch}");
    }
    if let Some(t) = d["title"].as_str() {
        println!("title: {t}");
    }
    if let Some(c) = cost_words(&d["cost"]) {
        println!("cost: {c}");
    }
    if d["context"]["size"].is_u64() {
        println!(
            "context: {} of {} tokens{}",
            d["context"]["used"],
            d["context"]["size"],
            compact_words(&d["context"])
        );
    }
    for t in d["turns"].as_array().into_iter().flatten() {
        let u = &t["usage"];
        println!(
            "  turn {:>2}  in {} out {}{}  {}",
            t["n"],
            u["input"],
            u["output"],
            cost_words(&t["cost"])
                .map(|c| format!("  {c}"))
                .unwrap_or_default(),
            s(&t["title"])
        );
    }
    if d["recorded"] == false {
        println!("no transcript was recorded (it ran before Muster kept transcripts)");
    }
    Ok(ExitCode::SUCCESS)
}

/// " · compacts at N (the agent's report)" / "(Muster: the agent's documented rule)"; empty when no
/// compaction point is known (never a guess).
fn compact_words(c: &Value) -> String {
    match (c["compact_at"].as_u64(), c["compact_origin"].as_str()) {
        (Some(n), Some("agent")) => format!(" · compacts at {n} (the agent's report)"),
        (Some(n), _) => format!(" · compacts at {n} (Muster: the agent's documented rule)"),
        _ => String::new(),
    }
}

/// `muster sessions changes <id>`: `GET /api/v1/sessions/{id}/changes`.
pub fn session_changes(query: &str, json: bool) -> Result<ExitCode> {
    let home = muster_core::paths::muster_home();
    let id = crate::sessions::resolve_session(&home, query)?;
    let d = report::session_changes(&home, &id).map_err(|e| anyhow::anyhow!(e))?;
    if json {
        print_json(&d);
        return Ok(ExitCode::SUCCESS);
    }
    let turns = d["turns"].as_array().cloned().unwrap_or_default();
    if turns.is_empty() {
        println!(
            "no finished turn has a snapshot (the folder is not a git work tree, or no turn ended)"
        );
        return Ok(ExitCode::SUCCESS);
    }
    for t in &turns {
        let files = t["files"].as_array().cloned().unwrap_or_default();
        println!(
            "turn {}: {} file(s)  {}",
            t["n"],
            files.len(),
            s(&t["snapshot"])
        );
        for f in &files {
            println!(
                "  +{:<5} -{:<5} {}",
                f["added"],
                f["removed"],
                s(&f["path"])
            );
        }
        for x in t["shared"].as_array().into_iter().flatten() {
            println!("  undoing it also reverts {}", s(&x["text"]));
        }
    }
    let ss = &d["session"];
    println!(
        "session: {} file(s), +{} -{}",
        ss["files"], ss["added"], ss["removed"]
    );
    Ok(ExitCode::SUCCESS)
}

/// `muster sessions diff <id> <turn> <path>`: `GET /api/v1/sessions/{id}/diff?turn=&path=`.
pub fn session_diff(query: &str, turn: u32, path: &str, json: bool) -> Result<ExitCode> {
    let home = muster_core::paths::muster_home();
    let id = crate::sessions::resolve_session(&home, query)?;
    let d = report::session_diff(&home, &id, turn, path).map_err(|e| anyhow::anyhow!(e))?;
    if json {
        print_json(&d);
    } else {
        print!("{}", s(&d["unified"]));
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {

    #[test]
    fn info_prints_where_the_session_compacts_and_who_says_so() {
        let c = |at: serde_json::Value, o: serde_json::Value| {
            super::compact_words(
                &serde_json::json!({"used": 1, "size": 2, "compact_at": at, "compact_origin": o}),
            )
        };
        assert_eq!(
            c(serde_json::json!(967_000), serde_json::json!("agent")),
            " · compacts at 967000 (the agent's report)"
        );
        assert_eq!(
            c(serde_json::json!(244_800), serde_json::json!("muster")),
            " · compacts at 244800 (Muster: the agent's documented rule)"
        );
        assert_eq!(
            c(serde_json::Value::Null, serde_json::Value::Null),
            "",
            "unknown: nothing, never a guess"
        );
        // an older server without the field
        assert_eq!(
            super::compact_words(&serde_json::json!({"used": 1, "size": 2})),
            ""
        );
    }
    use super::*;

    #[test]
    fn the_refresh_row_masks_a_credential_in_the_reason() {
        let line = refresh_line(
            "k",
            &Err("session/new: refresh_token=00000000-1111-2222-3333-444444444444".into()),
        );
        assert!(!line.contains("00000000-1111"), "{line}");
        assert!(line.contains("[redacted]"), "{line}");
    }

    #[test]
    fn costs_read_as_charged_or_estimated() {
        assert_eq!(cost_words(&Value::Null), None);
        assert_eq!(
            cost_words(&json!({"charged_usd": 0.5, "est_usd": 0.0})).unwrap(),
            "$0.50 charged"
        );
        assert_eq!(
            cost_words(&json!({"charged_usd": 0.0, "est_usd": 0.004})).unwrap(),
            "~$0.004 est"
        );
    }

    #[test]
    fn a_not_signed_in_account_says_so() {
        let a = json!({"label": "Zed (Max)", "state": "not_signed_in"});
        assert_eq!(account_line(&a), "Zed (Max) (not signed in)");
        assert_eq!(
            account_line(&json!({"label": "Zed", "state": "signed_in"})),
            "Zed"
        );
        assert_eq!(account_line(&Value::Null), "-");
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;

    /// A name that reached the document with terminal controls still prints without them.
    #[test]
    fn context_text_prints_no_control_sequence() {
        let d = serde_json::json!({"agent": "grok", "live": false, "origin": "muster", "not_reported": [], "series": [],
            "latest": {"total": 5, "max": 10, "turn": 1, "model": "m", "categories": [{"id": "x", "name": "a\u{1b}[31mb", "tokens": 1, "kind": "used"}],
                "mcp": {"servers": [{"name": "s\u{1b}]0;t\u{7}u", "status": "used", "tools": 1, "tokens": 0}], "tokens_loaded": 0, "tokens_deferred": 0},
                "tool_calls": [{"name": "t\u{1b}[2Jz", "calls": 1}]}});
        let out = context_text("id", &d);
        assert!(!out.contains('\u{1b}') && !out.contains('\u{7}'), "{out:?}");
        assert!(out.contains("tool calls: 1"));
    }

    /// The CLI prints what muster filled in (instruction files, skills, commands) and where every
    /// section came from, cleaned like the rest.
    #[test]
    fn context_text_prints_the_fill_in_and_its_sources() {
        let d = serde_json::json!({"agent": "codex", "live": false, "origin": "muster", "not_reported": ["system_prompt"], "series": [],
            "origins": {"total": "agent", "memory": "muster", "agents": "none"},
            "latest": {"total": 25_000, "max": 258_400, "turn": 1, "model": "m", "categories": [],
                "memory_files": [{"path": "~/.codex/AGENTS.md", "kind": "User", "tokens": 1_200}, {"path": "/r/a\u{1b}[2Jb.md", "kind": "Project", "tokens": 10}],
                "skills": {"count": 42, "tokens": 3_100}, "agents": null, "slash_commands": {"count": 0, "tokens": 0},
                "mcp": {"servers": [], "tokens_loaded": 0, "tokens_deferred": 0}, "tool_calls": []}});
        let out = context_text("id", &d);
        assert!(out.contains("memory files: 2 (1.2k)"), "{out}");
        assert!(out.contains("~/.codex/AGENTS.md"), "{out}");
        assert!(out.contains("skills 42 (3.1k) · commands 0 (0)"), "{out}");
        assert!(
            out.contains("sources: total agent · memory muster · agents none"),
            "{out}"
        );
        assert!(!out.contains('\u{1b}'), "{out:?}");
    }

    /// `--watch` prints one line per change: the running turn and its API calls, the context of
    /// the newest point with its growth, the tool and MCP calls, and a new breakdown with when it
    /// was taken.
    #[test]
    fn a_watch_line_says_what_grew() {
        let prev = serde_json::json!({"origin": "agent", "live": true,
            "series": [{"n": 1, "turn": 1, "call": 1, "total": 16_000}],
            "latest": {"total": 17_000, "max": 1_000_000, "tool_calls": [], "mcp": {"servers": []}}, "latest_in_turn": true});
        let v = serde_json::json!({"origin": "agent", "live": true,
            "running": {"turn": 1, "api_calls": 2, "tool_calls": 2, "mcp_calls": 1},
            "series": [{"n": 1, "turn": 1, "call": 1, "total": 16_000}, {"n": 2, "turn": 1, "call": 2, "total": 16_300}],
            "latest": {"total": 17_300, "max": 1_000_000, "tool_calls": [{"name": "Bash", "calls": 1}, {"name": "mcp__x__y", "calls": 1}],
                "mcp": {"servers": [{"name": "x", "calls": 1}]}}, "latest_in_turn": true});
        assert_eq!(
            context_line(&v, &prev, "12:00:01"),
            "12:00:01  turn 1 running · 2 API calls · context 16.3k (+300) of 1.0M · 2 tool calls (1 MCP) · breakdown 17.3k during the turn"
        );
        let mut done = v.clone();
        done["running"] = Value::Null;
        done["latest_in_turn"] = json!(false);
        assert_eq!(
            context_line(&done, &v, "12:00:02"),
            "12:00:02  after turn 1 · context 16.3k of 1.0M · 2 tool calls (1 MCP) · breakdown 17.3k after the turn"
        );
    }
}

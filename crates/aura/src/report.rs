//! `aura doctor`, `aura routes`, `aura fleet` and `aura sessions info|changes|diff`: the documents
//! of the matching `/api/v1` endpoints, built by `aura_server::report` from the same code the
//! endpoints run. `--json` prints the endpoint's document; the plain output stays short.

use anyhow::{bail, Result};
use aura_core::doctor;
use aura_core::probe::{self, ProbeOpts};
use aura_core::registry::Registry;
use aura_core::sanitize;
use aura_server::report;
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

/// `aura doctor [--refresh]`: `GET /api/v1/doctor[?refresh=true]`.
pub fn doctor(reg: &Registry, json: bool, refresh_first: bool) -> Result<ExitCode> {
    if refresh_first {
        refresh(reg, None, json);
    }
    let v = report::doctor_report(reg, &aura_core::paths::aura_home());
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
    let sv = &v["services"];
    println!(
        "hub {}: {}",
        doctor::HUB_ADDR,
        if sv["hub"]["reachable"] == true {
            "reachable"
        } else {
            "NOT reachable"
        }
    );
    println!(
        "meter front door {}{}: {}",
        doctor::METER_ADDR,
        doctor::METER_HEALTH_PATH,
        if sv["meter_front_door"]["healthy"] == true {
            "healthy"
        } else {
            "NOT healthy"
        }
    );
    println!("agent-patcher drift: {}", v["agent_patcher"]["drift"]);
    println!(
        "{} of {} agents ready to start; headless command resolved for {}; banned ids in output: {}",
        v["summary"]["ready"],
        v["summary"]["agents_total"],
        v["summary"]["headless_resolved"],
        v["summary"]["banned_ids"]
    );
    let sheets = v["probes"].as_array().cloned().unwrap_or_default();
    if sheets.is_empty() {
        println!("probe sheets: none saved (aura probe --all saves them)");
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

/// `aura routes [agent] [--build b] [--refresh]`: per agent `GET /api/v1/routes?agent=&build=`,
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
                "unknown agent {} (see aura agents)",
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
    let r = report::routes_report(reg, agent, build, &aura_core::paths::aura_home());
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

/// `aura fleet`: `GET /api/v1/fleet`.
pub fn fleet(reg: &Registry, json: bool) -> Result<ExitCode> {
    let v = report::fleet_report(reg, &aura_core::paths::aura_home());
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

/// `aura sessions info <id>`: `GET /api/v1/sessions/{id}` of a recorded session.
pub fn session_info(query: &str, json: bool) -> Result<ExitCode> {
    let home = aura_core::paths::aura_home();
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
            "context: {} of {} tokens",
            d["context"]["used"], d["context"]["size"]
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
        println!("no transcript was recorded (it ran before aura kept transcripts)");
    }
    Ok(ExitCode::SUCCESS)
}

/// `aura sessions changes <id>`: `GET /api/v1/sessions/{id}/changes`.
pub fn session_changes(query: &str, json: bool) -> Result<ExitCode> {
    let home = aura_core::paths::aura_home();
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
    }
    let ss = &d["session"];
    println!(
        "session: {} file(s), +{} -{}",
        ss["files"], ss["added"], ss["removed"]
    );
    Ok(ExitCode::SUCCESS)
}

/// `aura sessions diff <id> <turn> <path>`: `GET /api/v1/sessions/{id}/diff?turn=&path=`.
pub fn session_diff(query: &str, turn: u32, path: &str, json: bool) -> Result<ExitCode> {
    let home = aura_core::paths::aura_home();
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

//! `muster accounts`: which account a launch of each agent build would use, the hub's accounts and
//! the plan windows with the account each was read for. Read only; identity fields only.

use anyhow::Result;
use muster_core::accounts::{self, mask_email, Env};
use muster_core::plan_windows;
use muster_core::registry::Registry;
use serde_json::{json, Value};
use std::process::ExitCode;

/// `Label <email>`; the document already holds the email masked, or full under `--reveal`.
fn who(a: &Value) -> String {
    let label = a["label"].as_str().unwrap_or("?");
    match a["email"].as_str() {
        Some(e) if label == mask_email(e) || label == e => label.to_string(),
        Some(e) => format!("{label} <{e}>"),
        None => label.to_string(),
    }
}

pub fn accounts(reg: &Registry, json: bool, reveal: bool) -> Result<ExitCode> {
    let home = muster_core::paths::home();
    let hub = plan_windows::load_hub();
    let list = accounts::load_hub_accounts();
    // emails are masked unless --reveal (the JSON output too); keys never hold one
    let mut doc = accounts::document_with(
        &reg.agents,
        &home,
        &muster_core::paths::muster_home(),
        &Env::from_process(),
        hub.as_ref().map_err(String::as_str),
        list.as_ref().map_err(String::as_str),
        reveal,
    );
    let pw = plan_windows::collect_local(plan_windows::unix_now());
    doc["plan_windows"] = Value::Array(
        pw.windows
            .iter()
            .map(|w| {
                json!({"provider": w["provider_label"], "window": w["label"], "used_pct": w["used_pct"],
                       "stale": w["stale"], "source": w["source"], "account": w["account"]})
            })
            .collect(),
    );
    if json {
        println!("{}", serde_json::to_string_pretty(&doc)?);
        return Ok(ExitCode::SUCCESS);
    }
    println!("Account each agent build would launch with (read from local identity fields only):");
    for a in doc["agents"].as_array().into_iter().flatten() {
        println!(
            "\n{} ({})",
            a["display"].as_str().unwrap_or(""),
            a["agent"].as_str().unwrap_or("")
        );
        for b in a["builds"].as_array().into_iter().flatten() {
            let acct = &b["account"];
            let line = if acct.is_object() {
                who(acct)
            } else {
                b["label"].as_str().unwrap_or("").to_string()
            };
            println!(
                "  {:10} {:12} {}",
                b["build"].as_str().unwrap_or(""),
                b["kind"].as_str().unwrap_or(""),
                line
            );
            println!(
                "  {:10} {:12} state: {}{}",
                "",
                "",
                b["state"].as_str().unwrap_or("").replace('_', " "),
                b["fix"]
                    .as_str()
                    .map(|f| format!(" . {f}"))
                    .unwrap_or_default()
            );
            println!(
                "  {:10} {:12} source: {}",
                "",
                "",
                b["source"].as_str().unwrap_or("")
            );
        }
    }
    println!("\nModel hub:");
    match &doc["hub"]["active"] {
        a if a.is_object() => println!("  active account  {}", who(a)),
        _ => println!(
            "  active account  none ({})",
            doc["hub"]["error"].as_str().unwrap_or("not signed in")
        ),
    }
    for h in doc["hub"]["accounts"].as_array().into_iter().flatten() {
        let acct = if h["account"].is_object() {
            who(&h["account"])
        } else {
            "no identity".to_string()
        };
        println!(
            "  {:16} {:10} {}{}",
            h["provider"].as_str().unwrap_or(""),
            if h["signed_in"] == true {
                "signed in"
            } else {
                "not signed in"
            },
            acct,
            if h["active"] == true {
                "  [active]"
            } else {
                ""
            }
        );
    }
    println!("  accounts-state.json keeps refresh state per provider; it lists no accounts");
    println!("\nPlan windows and the account each was read for:");
    for w in doc["plan_windows"].as_array().into_iter().flatten() {
        let acct = w["account"]["label"].as_str().unwrap_or("no account named");
        println!(
            "  {:10} {:24} {:>5.0}%  for {}{}",
            w["provider"].as_str().unwrap_or(""),
            w["window"].as_str().unwrap_or(""),
            w["used_pct"].as_f64().unwrap_or(0.0),
            acct,
            if w["stale"] == true { "  (stale)" } else { "" }
        );
    }
    Ok(ExitCode::SUCCESS)
}

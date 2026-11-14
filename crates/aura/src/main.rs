//! `aura`: one terminal app for every coding agent. This is the CLI foundation (steps 0 and 1):
//! `agents`, `routes`, `doctor` and `probe`. The TUI comes later.

use anyhow::Result;
use aura_core::doctor;
use aura_core::probe::{self, ProbeOpts};
use aura_core::registry::Registry;
use aura_core::routes;
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "aura",
    version,
    about = "One terminal app for every coding agent"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// List the agents: installed, path, version, driver, builds, patch state
    Agents {
        #[arg(long)]
        json: bool,
    },
    /// List routes per agent: plan routes plus the rocco gateway catalogue
    Routes {
        #[arg(long)]
        json: bool,
        /// Only this agent
        agent: Option<String>,
    },
    /// Check each agent, the hub, the meter front door, agent-patcher drift and the DSH guard
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// Handshake only: no prompt, no session. Saves a sheet to ~/.aura-ai/probe/<agent>.json
    Probe {
        /// An agent name; omit with --all
        agent: Option<String>,
        #[arg(long)]
        all: bool,
        /// A build of that agent (default: its first build)
        #[arg(long)]
        build: Option<String>,
        #[arg(long)]
        json: bool,
        /// Do not write sheets to disk
        #[arg(long)]
        no_save: bool,
        /// Hard timeout per agent, in seconds
        #[arg(long, default_value_t = 20)]
        timeout: u64,
    },
}

fn print_json(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("aura: {}", aura_core::sanitize::clean(&format!("{e:#}")));
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    use clap::CommandFactory;
    let cli = Cli::parse();
    let reg = Registry::builtin()?;
    match cli.command {
        None => {
            Cli::command().print_help()?;
            println!();
        }
        Some(Cmd::Agents { json }) => {
            let inv = doctor::inventory(&reg);
            let v = doctor::agents_json(&inv);
            if json {
                print_json(&v);
            } else {
                println!(
                    "{:8} {:5} {:10} {:17} {:6} PATCH",
                    "AGENT", "FOUND", "VERSION", "DRIVER", "BUILDS"
                );
                for a in v["agents"].as_array().into_iter().flatten() {
                    println!(
                        "{:8} {:5} {:10} {:17} {:6} {}",
                        a["name"].as_str().unwrap_or(""),
                        if a["installed"] == true { "yes" } else { "no" },
                        a["version"].as_str().unwrap_or("-"),
                        a["driver"].as_str().unwrap_or(""),
                        a["builds"].as_array().map(Vec::len).unwrap_or(0),
                        a["patch"]["state"]
                            .as_str()
                            .map(|s| format!(
                                "{s}{}",
                                a["patch"]["drift"]
                                    .as_str()
                                    .map(|d| format!(" (drift: {d})"))
                                    .unwrap_or_default()
                            ))
                            .unwrap_or_else(|| "-".into()),
                    );
                }
                println!("{} of {} installed", v["installed"], v["total"]);
            }
        }
        Some(Cmd::Routes { json, agent }) => {
            let gw = routes::load_gateway();
            let mut out = Vec::new();
            let mut dropped = 0;
            for m in reg
                .agents
                .iter()
                .filter(|m| agent.as_deref().is_none_or(|a| a == m.name))
            {
                let r = routes::routes_for(m, &gw.models);
                dropped += r.banned_dropped;
                out.push((m.name.clone(), r));
            }
            let v = json!({
                "gateway": {
                    "source": gw.source.as_ref().map(|p| p.to_string_lossy().into_owned()),
                    "models": gw.models.len(), "error": gw.error, "rejected_ids": gw.rejected_ids,
                },
                "agents": out.iter().map(|(n, r)| json!({
                    "agent": n, "route_count": r.routes.len(),
                    "plan_routes": r.routes.iter().filter(|x| x.kind == "plan").count(),
                    "gateway_routes": r.routes.iter().filter(|x| x.kind == "gateway").count(),
                    "banned_routes_dropped": r.banned_dropped,
                    "routes": r.routes.iter().map(routes::Route::to_json).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "banned_routes_dropped": dropped,
                "banned_ids": 0,
            });
            let mut v = v;
            v["banned_ids"] = json!(doctor::count_banned(&v));
            if json {
                print_json(&v);
            } else {
                match &gw.error {
                    Some(e) => println!("gateway catalogue: unavailable ({e})"),
                    None => println!(
                        "gateway catalogue: {} models via rocco-agents",
                        gw.models.len()
                    ),
                }
                for (n, r) in &out {
                    println!(
                        "\n{n}: {} routes ({} plan, {} gateway)",
                        r.routes.len(),
                        r.routes.iter().filter(|x| x.kind == "plan").count(),
                        r.routes.iter().filter(|x| x.kind == "gateway").count()
                    );
                    for x in &r.routes {
                        println!("  {:8} {:11} {}", x.kind, x.billing, x.label);
                    }
                }
                if dropped > 0 {
                    println!("\n{dropped} banned route(s) dropped");
                }
            }
        }
        Some(Cmd::Doctor { json }) => {
            let inv = doctor::inventory(&reg);
            let v = doctor::doctor_json(&reg, &inv);
            if json {
                print_json(&v);
            } else {
                for a in v["agents"].as_array().into_iter().flatten() {
                    println!(
                        "{:8} found={:5} version={:10} driver={:17} headless={:5} start={}{}",
                        a["name"].as_str().unwrap_or(""),
                        a["binary_found"],
                        a["version"].as_str().unwrap_or("-"),
                        a["driver"].as_str().unwrap_or(""),
                        a["headless_resolved"],
                        if a["start_allowed"] == true {
                            "allowed"
                        } else {
                            "REFUSED"
                        },
                        a["guard"]["reasons"]
                            .as_array()
                            .filter(|r| !r.is_empty())
                            .map(|r| format!(
                                "  [{}]",
                                r.iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join("; ")
                            ))
                            .unwrap_or_default(),
                    );
                }
                let s = &v["services"];
                println!(
                    "hub {}: {}",
                    doctor::HUB_ADDR,
                    if s["hub"]["reachable"] == true {
                        "reachable"
                    } else {
                        "NOT reachable"
                    }
                );
                println!(
                    "meter front door {}{}: {}",
                    doctor::METER_ADDR,
                    doctor::METER_HEALTH_PATH,
                    if s["meter_front_door"]["healthy"] == true {
                        "healthy"
                    } else {
                        "NOT healthy"
                    }
                );
                println!("agent-patcher drift: {}", v["agent_patcher"]["drift"]);
                println!(
                    "headless command resolved for {} of {} agents; banned ids in output: {}",
                    v["summary"]["headless_resolved"],
                    v["summary"]["agents_total"],
                    v["summary"]["banned_ids"]
                );
            }
        }
        Some(Cmd::Probe {
            agent,
            all,
            build,
            json,
            no_save,
            timeout,
        }) => {
            let names: Vec<String> = match (&agent, all) {
                (Some(a), false) => vec![a.clone()],
                (None, true) => reg.agents.iter().map(|m| m.name.clone()).collect(),
                _ => anyhow::bail!("give an agent name, or --all"),
            };
            let opts = ProbeOpts {
                timeout: Duration::from_secs(timeout),
                ..ProbeOpts::default()
            };
            // Different agents are independent children; probe them side by side.
            let sheets: Vec<Value> = std::thread::scope(|s| {
                let hs: Vec<_> = names
                    .iter()
                    .map(|n| {
                        let (reg, opts, build) = (&reg, &opts, build.as_deref());
                        s.spawn(move || probe::probe_agent(reg, n, build, opts))
                    })
                    .collect();
                hs.into_iter()
                    .map(|h| {
                        h.join()
                            .unwrap_or_else(|_| json!({"status": "internal_error"}))
                    })
                    .collect()
            });
            let mut saved = Vec::new();
            if !no_save {
                for (n, sh) in names.iter().zip(&sheets) {
                    if sh["status"] == "unknown_agent" || sh["status"] == "unknown_build" {
                        continue;
                    }
                    let name = match sh["build"].as_str() {
                        Some(b) if b != "default" && build.is_some() => format!("{n}-{b}"),
                        _ => n.clone(),
                    };
                    saved.push(probe::save_sheet(&name, sh)?.to_string_lossy().into_owned());
                }
            }
            if json {
                print_json(
                    &json!({"sheets": sheets, "saved": saved, "banned_ids": doctor::count_banned(&Value::Array(sheets.clone()))}),
                );
            } else {
                for sh in &sheets {
                    println!("{}", probe::summary_line(sh));
                }
                for p in &saved {
                    println!("saved {p}");
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

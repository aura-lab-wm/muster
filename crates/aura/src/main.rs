//! `aura`: one terminal app for every coding agent. This is the CLI foundation (steps 0 and 1):
//! `agents`, `routes`, `doctor` and `probe`. The TUI comes later.

use anyhow::Result;
use aura_core::doctor;
use aura_core::probe::{self, ProbeOpts};
use aura_core::registry::Registry;
use aura_core::routes;
mod accounts;
mod money;
mod sessions;
mod web;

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
        /// Ask each ACP agent for the models it offers first (no prompt) and save them
        #[arg(long)]
        refresh: bool,
    },
    /// Which account a launch of each agent build would use (identity fields only), the hub's accounts, and each plan window's account
    Accounts {
        #[arg(long)]
        json: bool,
        /// Show full emails (masked to the first letter and the domain by default)
        #[arg(long)]
        reveal: bool,
    },
    /// Check each agent, the hub, the meter front door and agent-patcher drift
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// What it costs: charged by agent, provider and billing, plan windows, balances, 7-day history
    Money {
        /// today or 7d
        #[arg(long, default_value = "today")]
        since: String,
        #[arg(long)]
        json: bool,
    },
    /// Run one turn headless: events as JSON lines (or a plain transcript)
    Run {
        agent: String,
        #[arg(long)]
        build: Option<String>,
        /// A plan route id or a gateway route id (see `aura routes`)
        #[arg(long)]
        route: Option<String>,
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
        /// Wait for a permission decision on stdin instead of auto-allowing
        #[arg(long)]
        ask: bool,
        #[arg(long)]
        prompt: String,
        #[arg(long)]
        json: bool,
        /// Emit payloads aura has no mapping for as `raw` events
        #[arg(long)]
        raw: bool,
        /// Give up after this many seconds without a turn end
        #[arg(long, default_value_t = 300)]
        timeout: u64,
        /// Test hook: spawn this JSON argv instead of the agent's command
        #[arg(long, hide = true)]
        test_argv: Option<String>,
    },
    /// A live session: JSON commands on stdin, JSON events on stdout
    Chat {
        agent: String,
        #[arg(long)]
        build: Option<String>,
        #[arg(long)]
        route: Option<String>,
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
        #[arg(long)]
        ask: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        raw: bool,
        #[arg(long, hide = true)]
        test_argv: Option<String>,
    },
    /// Restore the work tree to the snapshot taken before a turn (itself undoable)
    Undo {
        session: String,
        /// A turn number, `<n>-end`, or `undo-<k>` (to redo an undo)
        target: String,
        /// Undo even though the work tree holds changes no snapshot contains
        #[arg(long)]
        force: bool,
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// List recorded sessions, their turns and snapshot refs; `show <id>` prints one transcript
    Sessions {
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: Option<SessionsCmd>,
    },
    /// Serve the web UI and API on 127.0.0.1 and print the one link that opens it
    Web {
        /// Port (default: $AURA_WEB_PORT, then 3108; 0 picks a free port)
        #[arg(long)]
        port: Option<u16>,
        /// The folder new sessions start in (default: the current one)
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
        /// Test hook: `<agent>=<JSON argv>` spawns that command for the agent instead of its own
        #[arg(long, hide = true)]
        test_argv: Vec<String>,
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

#[derive(Subcommand)]
enum SessionsCmd {
    /// Print a session's transcript: prompts, agent text, tool steps and usage per turn
    Show {
        /// A session id, or a prefix of one that matches a single session
        session: String,
    },
}

fn parse_test_argv(a: Option<String>) -> Result<Option<Vec<String>>> {
    match a {
        None => Ok(None),
        Some(t) => Ok(Some(serde_json::from_str(&t)?)),
    }
}

fn print_json(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

/// One `aura routes --refresh` row. The reason can come from an agent's own error text, so it is
/// masked here again, at the output boundary.
fn refresh_line(n: &str, r: &Result<usize, String>) -> String {
    match r {
        Ok(k) => format!("{n}: {k} models offered"),
        Err(e) => format!(
            "{n}: could not read the model list ({})",
            aura_core::sanitize::mask_trunc(e, 160)
        ),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!(
                "aura: {}",
                aura_core::sanitize::mask_secrets(&aura_core::sanitize::clean(&format!("{e:#}")))
            );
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
                for a in v["agents"].as_array().into_iter().flatten() {
                    let ver = a["version"].as_str().unwrap_or("");
                    println!(
                        "\n{} ({})",
                        a["display"].as_str().unwrap_or(""),
                        a["name"].as_str().unwrap_or("")
                    );
                    for b in a["builds"].as_array().into_iter().flatten() {
                        println!(
                            "  {:10} {}",
                            b["name"].as_str().unwrap_or(""),
                            b["description"]
                                .as_str()
                                .unwrap_or("")
                                .replace("{version}", ver)
                        );
                    }
                }
            }
        }
        Some(Cmd::Accounts { json, reveal }) => return accounts::accounts(&reg, json, reveal),
        Some(Cmd::Routes {
            json,
            agent,
            refresh,
        }) => {
            if refresh {
                // read each ACP agent's model list again (no prompt), then list from the fresh sheets
                let rows = probe::refresh_catalogues(&reg, agent.as_deref(), &ProbeOpts::default());
                if !json {
                    for (n, r) in &rows {
                        eprintln!("{}", refresh_line(n, r));
                    }
                }
            }
            let gw = routes::load_gateway();
            // the account a launch of each agent's first build would use: plan use is read for it
            let hub_who = aura_core::plan_windows::load_hub()
                .ok()
                .and_then(|h| aura_core::accounts::hub_identity(&h));
            let home = aura_core::paths::home();
            let acct_env = aura_core::accounts::Env::from_process();
            let launch_of = |m: &aura_core::manifest::Manifest| {
                aura_core::accounts::resolve_named(m, None, &home, &acct_env, hub_who.as_ref())
            };
            // the same plan windows `aura money` and the web app show, from the shared code
            let pw = aura_core::plan_windows::collect_local(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            );
            let mut out = Vec::new();
            let mut dropped = 0;
            for m in reg
                .agents
                .iter()
                .filter(|m| agent.as_deref().is_none_or(|a| a == m.name))
            {
                let r = routes::routes_live(m, &gw.models, &aura_core::paths::aura_home());
                dropped += r.banned_dropped;
                out.push((m.name.clone(), r));
            }
            let v = json!({
                "gateway": {
                    "source": gw.source.as_ref().map(|p| p.to_string_lossy().into_owned()),
                    "models": gw.models.len(), "error": gw.error, "rejected_ids": gw.rejected_ids,
                },
                "agents": out.iter().map(|(n, r)| {
                    let launch = reg.get(n).map(&launch_of);
                    let sel = launch.as_ref().map(|l| l.sel());
                    json!({
                    "account": launch.as_ref().map(|l| l.to_json()),
                    "agent": n, "route_count": r.routes.len(),
                    "plan_routes": r.routes.iter().filter(|x| x.kind == "plan").count(),
                    "gateway_routes": r.routes.iter().filter(|x| x.kind == "gateway").count(),
                    "banned_routes_dropped": r.banned_dropped,
                    "routes": r.routes.iter().map(|x| {
                        let mut j = x.to_json();
                        if let Some((text, limit)) = aura_core::plan_windows::route_plan_use(x, &pw.windows, aura_core::plan_windows::unix_now(), sel.as_ref()) {
                            j["plan_use"] = json!(text);
                            j["limit"] = limit.unwrap_or(serde_json::Value::Null);
                        }
                        j
                    }).collect::<Vec<_>>(),
                })}).collect::<Vec<_>>(),
                "plan_windows": pw.windows,
                "plan_windows_missing": pw.missing,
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
                    let sel = reg.get(n).map(|m| launch_of(m).sel());
                    println!(
                        "\n{n}: {} routes ({} plan, {} gateway)",
                        r.routes.len(),
                        r.routes.iter().filter(|x| x.kind == "plan").count(),
                        r.routes.iter().filter(|x| x.kind == "gateway").count()
                    );
                    for x in &r.routes {
                        println!(
                            "  {:8} {:11} {}  [{}]",
                            x.kind,
                            x.billing_class(),
                            x.label,
                            x.where_note
                        );
                        if let Some((text, limit)) = aura_core::plan_windows::route_plan_use(
                            x,
                            &pw.windows,
                            aura_core::plan_windows::unix_now(),
                            sel.as_ref(),
                        ) {
                            let at = limit
                                .as_ref()
                                .map(|l| {
                                    format!(
                                        "   LIMIT REACHED: {}",
                                        l["window"].as_str().unwrap_or("?")
                                    )
                                })
                                .unwrap_or_default();
                            println!("  {:20} plan use: {text}{at}", "");
                        }
                        if let Some(n) = x.price_note() {
                            println!("  {:20} {n}", "");
                        }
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
                        "{:12} found={:5} version={:10} driver={:17} headless={:5} start={}{}",
                        format!(
                            "{} ({})",
                            a["display"].as_str().unwrap_or(""),
                            a["name"].as_str().unwrap_or("")
                        ),
                        a["binary_found"],
                        a["version"].as_str().unwrap_or("-"),
                        a["driver"].as_str().unwrap_or(""),
                        a["headless_resolved"],
                        if a["start_allowed"] == true {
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
                            a["name"].as_str().unwrap_or(""),
                            a["headline"].as_str().unwrap_or(""),
                            a["fix"]
                                .as_str()
                                .map(|f| format!(" -> {f}"))
                                .unwrap_or_default()
                        );
                    }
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
                    "{} of {} agents ready to start; headless command resolved for {}; banned ids in output: {}",
                    v["summary"]["ready"],
                    v["summary"]["agents_total"],
                    v["summary"]["headless_resolved"],
                    v["summary"]["banned_ids"]
                );
            }
        }
        Some(Cmd::Run {
            agent,
            build,
            route,
            cwd,
            ask,
            prompt,
            json,
            raw,
            timeout,
            test_argv,
        }) => {
            let args = sessions::HostArgs {
                agent,
                build,
                route,
                cwd,
                ask,
                json,
                raw,
                timeout,
                test_argv: parse_test_argv(test_argv)?,
            };
            return sessions::run(&reg, &args, &prompt);
        }
        Some(Cmd::Chat {
            agent,
            build,
            route,
            cwd,
            ask,
            json,
            raw,
            test_argv,
        }) => {
            let args = sessions::HostArgs {
                agent,
                build,
                route,
                cwd,
                ask,
                json,
                raw,
                timeout: 300,
                test_argv: parse_test_argv(test_argv)?,
            };
            return sessions::chat(&reg, &args);
        }
        Some(Cmd::Undo {
            session,
            target,
            force,
            cwd,
            json,
        }) => return sessions::undo(&session, &target, force, cwd, json),
        Some(Cmd::Sessions {
            json,
            action: Some(SessionsCmd::Show { session }),
        }) => return sessions::show(&session, json),
        Some(Cmd::Sessions { json, action: None }) => return sessions::sessions(json),
        Some(Cmd::Money { since, json }) => return money::money(&since, json),
        Some(Cmd::Web {
            port,
            cwd,
            test_argv,
        }) => return web::run(port, cwd, test_argv),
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
                        // masked again at the output boundary: a sheet carries an agent's own text
                        probe::sanitize_sheet(
                            &h.join()
                                .unwrap_or_else(|_| json!({"status": "internal_error"})),
                        )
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

#[cfg(test)]
mod tests {
    use super::refresh_line;

    #[test]
    fn the_refresh_row_masks_a_credential_in_the_reason() {
        let line = refresh_line(
            "k",
            &Err("session/new: refresh_token=00000000-1111-2222-3333-444444444444".into()),
        );
        assert!(!line.contains("00000000-1111"), "{line}");
        assert!(line.contains("[redacted]"), "{line}");
    }
}

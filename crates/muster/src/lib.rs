//! `muster` (also installed as `muster`): one terminal app for every coding agent. Every `/api/v1`
//! read the web app makes has a command here that prints the same document (`--json`) from the
//! same code: `agents`, `routes`, `doctor`, `fleet`, `accounts`, `money`, `sessions` (`info`,
//! `changes`, `diff`, `show`). `run`, `chat` and `undo` drive sessions headless. The TUI comes later.

use anyhow::Result;
use muster_core::doctor;
use muster_core::probe::{self, ProbeOpts};
use muster_core::registry::Registry;
mod accounts;
mod cache_cmd;
mod ctxedit;
mod live;
mod money;
mod projects;
mod report;
mod sessions;
mod snapshots;
mod statusline;
mod web;

use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use std::process::ExitCode;
use std::time::Duration;

/// The version `--version` prints: `MUSTER_APP_VERSION` when the build sets it (a release build
/// passes the release's version, as it does for the desktop app), else the crate version.
pub const VERSION: &str = match option_env!("MUSTER_APP_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Parser)]
#[command(
    name = "muster",
    // the usage line says `muster` however it was started (`muster` is the same program)
    bin_name = "muster",
    version = VERSION,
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
    /// List routes per agent with their health, price and plan use (the web app's Routes)
    Routes {
        #[arg(long)]
        json: bool,
        /// Only this agent
        agent: Option<String>,
        /// The build whose account plan use is read for (default: the agent's first build)
        #[arg(long)]
        build: Option<String>,
        /// Ask each ACP agent and Codex for the models it offers first (no prompt) and save them
        #[arg(long)]
        refresh: bool,
    },
    /// One row per agent: health, version, account, sessions this week, last route (the web app's Fleet)
    Fleet {
        #[arg(long)]
        json: bool,
    },
    /// Which account a launch of each agent build would use (identity fields only), the hub's accounts, and each plan window's account
    Accounts {
        #[arg(long)]
        json: bool,
        /// Show full emails (masked to the first letter and the domain by default)
        #[arg(long)]
        reveal: bool,
    },
    /// Check each agent and its sign-in, the hub, the meter front door, agent-patcher drift and the saved probe sheets
    Doctor {
        #[arg(long)]
        json: bool,
        /// Run the check again: read each ACP agent's and Codex's model list first (no prompt) and save it
        #[arg(long)]
        refresh: bool,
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
        /// A plan route id or a gateway route id (see `muster routes`)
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
        /// Emit payloads Muster has no mapping for as `raw` events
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
        /// Undo even though the work tree holds changes no snapshot contains, or other sessions'
        /// turns ran while or after the snapshot was taken (undo puts the whole tree back, so it
        /// reverts their changes too); the current tree is saved first either way
        #[arg(long)]
        force: bool,
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// The work tree snapshots Muster keeps in a repository (`refs/muster/<session>/...`)
    Snapshots {
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: SnapshotsCmd,
    },
    /// List recorded sessions (title, status, cost, turns, snapshot refs); `show`, `info`, `changes`, `diff` look into one
    Sessions {
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: Option<SessionsCmd>,
    },
    /// Manage saved project folders (`list`, `add`, `remove`)
    Projects {
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: Option<projects::ProjectsCmd>,
    },
    /// Serve the web UI and API on 127.0.0.1 and print the one link that opens it
    Web {
        /// Port (default: $MUSTER_WEB_PORT, then 3108; 0 picks a free port)
        #[arg(long)]
        port: Option<u16>,
        /// The folder new sessions start in (default: the current one)
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
        /// Test hook: `<agent>=<JSON argv>` spawns that command for the agent instead of its own
        #[arg(long, hide = true)]
        test_argv: Vec<String>,
    },
    /// Inspect the agent and its available models without sending a prompt. Saves a probe sheet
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
    /// Inspect prompt-cache efficiency and simulate prefix mutations
    Cache {
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: cache_cmd::CacheCmd,
    },
    /// Inspect agent-patcher status, prompt blocks, diffs, audits, and snapshots across agents
    Patcher {
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: cache_cmd::PatcherCmd,
    },
    /// Run or inspect agent-patcher performance benchmarks (p50/p95/speedup)
    Bench(cache_cmd::BenchArgs),
}

#[derive(Subcommand)]
enum SnapshotsCmd {
    /// Delete the snapshot refs of sessions that are over and ended at least --older-than days
    /// ago. A session whose process still holds it, or one this Muster home has no record of, is never
    /// touched. Git removes the snapshots' objects at its next garbage collection.
    Prune {
        /// Only sessions that ended at least this many days ago
        #[arg(long, value_name = "DAYS", default_value_t = 30)]
        older_than: u64,
        /// Only this session (its id, or a prefix of one)
        #[arg(long)]
        session: Option<String>,
        /// Say what would be deleted, and delete nothing
        #[arg(long)]
        dry_run: bool,
        /// A folder in the repository (default: the current folder)
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
    },
}

#[derive(Subcommand)]
enum SessionsCmd {
    /// Print a session's transcript: prompts, agent text, tool steps and usage per turn
    Show {
        /// A session id, or a prefix of one that matches a single session
        session: String,
    },
    /// A session's record: route, status, cost, context and usage per turn
    Info {
        /// A session id, or a prefix of one that matches a single session
        session: String,
    },
    /// The files each finished turn changed, from its snapshots
    Changes {
        /// A session id, or a prefix of one that matches a single session
        session: String,
    },
    /// What fills a session's context window: categories, MCP, tool calls (every agent); with
    /// `versions`, `apply`, `restore`: its context versions
    #[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
    Context {
        /// A session id, or a prefix of one that matches a single session
        #[arg(required = true)]
        session: Option<String>,
        #[command(subcommand)]
        edit: Option<ContextCmd>,
        /// Ask a live session for a fresh breakdown (needs the running web UI; see the note)
        #[arg(long)]
        refresh: bool,
        /// Follow the session live: one line per change (per API call, tool call, breakdown)
        /// until it ends or Ctrl-C; with --json one JSON document per change
        #[arg(long)]
        watch: bool,
    },
    /// The rows of your Claude status line command for a Claude session (colours kept)
    Statusline {
        /// A session id, or a prefix of one that matches a single session
        session: String,
        /// The width the command sees as $COLUMNS (40 to 400)
        #[arg(long, default_value_t = 120)]
        cols: u32,
    },
    /// One file's diff in one finished turn
    Diff {
        /// A session id, or a prefix of one that matches a single session
        session: String,
        /// The turn number (see `muster sessions changes`)
        turn: u32,
        /// The file's path, as `muster sessions changes` lists it
        path: String,
    },
}

#[derive(Subcommand)]
enum ContextCmd {
    /// The session's context versions: v1 (how it started), then each change and restore
    Versions {
        /// A session id, or a prefix of one that matches a single session
        session: String,
    },
    /// Change a live session's context between turns (a new version); needs its `muster web`
    Apply {
        /// A session id, or a prefix of one that matches a single session
        session: String,
        /// The `muster web` link (default: $MUSTER_WEB_URL)
        #[arg(long)]
        server: Option<String>,
        /// Switch an MCP server off (its name as the Context window lists it); repeatable
        #[arg(long = "mcp-off")]
        mcp_off: Vec<String>,
        /// Switch an MCP server back on; repeatable
        #[arg(long = "mcp-on")]
        mcp_on: Vec<String>,
        /// Add this text after the agent's own system prompt
        #[arg(long = "append-prompt")]
        append_prompt: Option<String>,
        /// Use this text instead of the agent's own system prompt
        #[arg(long = "replace-prompt")]
        replace_prompt: Option<String>,
        /// Back to the agent's own system prompt
        #[arg(long = "clear-prompt")]
        clear_prompt: bool,
        /// Every skill and command off
        #[arg(long = "no-skills", conflicts_with = "skills")]
        no_skills: bool,
        /// Skills and commands back on
        #[arg(long)]
        skills: bool,
    },
    /// After a change whose outcome is not known: bring the last version back, checked (the
    /// agent is restarted on its conversation); needs its `muster web`
    Reconcile {
        /// A session id, or a prefix of one that matches a single session
        session: String,
        /// The `muster web` link (default: $MUSTER_WEB_URL)
        #[arg(long)]
        server: Option<String>,
    },
    /// Bring version N back (a new version with N's settings); needs its `muster web`
    Restore {
        /// A session id, or a prefix of one that matches a single session
        session: String,
        /// The version to bring back
        n: u32,
        /// The `muster web` link (default: $MUSTER_WEB_URL)
        #[arg(long)]
        server: Option<String>,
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

/// The whole CLI, for both binaries (`muster` and its alias `muster`): parse, run, exit code.
pub fn main() -> ExitCode {
    // Before anything opens files: room for the snapshots' batched cold hashing (macOS starts
    // processes at 256 descriptors).
    muster_core::proc::raise_open_file_limit();
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!(
                "muster: {}",
                muster_core::sanitize::mask_secrets(&muster_core::sanitize::clean(&format!(
                    "{e:#}"
                )))
            );
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    use clap::CommandFactory;
    let cli = Cli::parse();
    // the built-in manifests plus the user's overlay (<muster home>/agents.local.toml)
    let reg = Registry::load()?;
    match cli.command {
        None => {
            Cli::command().print_help()?;
            println!();
        }
        Some(Cmd::Agents { json }) => {
            let inv = doctor::inventory_saved(&reg, &muster_core::paths::muster_home());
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
            build,
            refresh,
        }) => return report::routes(&reg, agent.as_deref(), build.as_deref(), json, refresh),
        Some(Cmd::Fleet { json }) => return report::fleet(&reg, json),
        Some(Cmd::Doctor { json, refresh }) => return report::doctor(&reg, json, refresh),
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
        Some(Cmd::Sessions {
            json,
            action: Some(SessionsCmd::Info { session }),
        }) => return report::session_info(&session, json),
        Some(Cmd::Sessions {
            json,
            action:
                Some(SessionsCmd::Context {
                    session,
                    edit,
                    refresh,
                    watch,
                }),
        }) => {
            return match edit {
                Some(ContextCmd::Versions { session }) => ctxedit::versions(&session, json),
                Some(ContextCmd::Apply {
                    session,
                    server,
                    mcp_off,
                    mcp_on,
                    append_prompt,
                    replace_prompt,
                    clear_prompt,
                    no_skills,
                    skills,
                }) => ctxedit::apply(
                    &session,
                    server,
                    mcp_off,
                    mcp_on,
                    append_prompt,
                    replace_prompt,
                    clear_prompt,
                    no_skills,
                    skills,
                    json,
                ),
                Some(ContextCmd::Restore { session, n, server }) => {
                    ctxedit::restore(&session, n, server, json)
                }
                Some(ContextCmd::Reconcile { session, server }) => {
                    ctxedit::reconcile(&session, server, json)
                }
                None => report::session_context(
                    &reg,
                    session.as_deref().unwrap_or_default(),
                    json,
                    refresh,
                    watch,
                ),
            }
        }
        Some(Cmd::Sessions {
            json,
            action: Some(SessionsCmd::Changes { session }),
        }) => return report::session_changes(&session, json),
        Some(Cmd::Sessions {
            json,
            action: Some(SessionsCmd::Statusline { session, cols }),
        }) => return statusline::session_statusline(&session, cols, json),
        Some(Cmd::Sessions {
            json,
            action:
                Some(SessionsCmd::Diff {
                    session,
                    turn,
                    path,
                }),
        }) => return report::session_diff(&session, turn, &path, json),
        Some(Cmd::Sessions { json, action: None }) => return sessions::sessions(json),
        Some(Cmd::Projects { json, action }) => return projects::run(action, json),
        Some(Cmd::Snapshots {
            json,
            action:
                SnapshotsCmd::Prune {
                    older_than,
                    session,
                    dry_run,
                    cwd,
                },
        }) => return snapshots::prune(older_than, session, dry_run, cwd, json),
        Some(Cmd::Money { since, json }) => return money::money(&since, json),
        Some(Cmd::Cache { json, action }) => return cache_cmd::run_cache(&reg, action, json),
        Some(Cmd::Patcher { json, action }) => return cache_cmd::run_patcher(action, json),
        Some(Cmd::Bench(args)) => return cache_cmd::run_bench(args),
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

//! `aura cache`, `aura patcher`, and `aura bench`: headless CLI parity for the Cache Inspector,
//! agent-patcher Bridge, and Performance Benchmark harness (`aura_core::cache_analysis` and
//! `aura_core::patcher_bridge`).

use anyhow::{anyhow, bail, Result};
use aura_core::cache_analysis::{self, CacheInspectorDoc, CacheSimDoc, CacheSimRequest};
use aura_core::ctxversion::{self, ContextVersion};
use aura_core::patcher_bridge::{
    self, PatcherAgentSummary, PatcherAuditDoc, PatcherDiffDoc, PatcherOverviewDoc,
    PatcherPromptBlock, PatcherPromptsDoc, PatcherSnapshotsDoc, PerfBenchDoc, PerfBenchRun,
};
use aura_core::registry::Registry;
use aura_core::sanitize;
use aura_server::report;
use clap::{Args, Subcommand};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::process::ExitCode;

#[derive(Subcommand, Debug, Clone)]
pub enum CacheCmd {
    /// Inspect prompt-cache hit ratio, breakpoints, busts, and timeline for a recorded session
    Inspect {
        /// A session id, or a prefix of one that matches a single session
        session: String,
        /// Override input price in USD per 1M tokens (default: inferred from session model)
        #[arg(long)]
        price: Option<f64>,
    },
    /// Simulate the bust cost, steady-state savings, and break-even turn of a prefix token delta
    Simulate {
        /// Current cached prefix size in tokens
        #[arg(long)]
        prefix: u64,
        /// Signed token delta to apply to the prefix (e.g. -8000 or 4000)
        #[arg(long, allow_hyphen_values = true)]
        delta: i64,
        /// Number of future turns to project
        #[arg(long, default_value_t = 10)]
        turns: u32,
        /// Input price in USD per 1M tokens
        #[arg(long, default_value_t = 3.0)]
        price: f64,
        /// Optional description for the simulated edit
        #[arg(long)]
        label: Option<String>,
    },
}

#[derive(Subcommand, Debug, Clone)]
pub enum PatcherCmd {
    /// Show agent-patcher status, block counts, live vs stock tokens, savings, and drift per agent
    Status,
    /// Show prompt blocks for an agent, sorted by absolute token savings
    Prompts {
        /// Agent name (e.g. claude, codex, qwen, kimi, agy, grok)
        agent: String,
        /// Maximum number of prompt blocks to display
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Execute an allowlisted agent-patcher action (toggle, suppress, enable, apply, depatch, macro, snapshot, restore)
    Action {
        /// Agent name (e.g. claude, codex, qwen, kimi, agy, grok)
        agent: String,
        /// Action to run (toggle, suppress, enable, apply, depatch, macro, snapshot, restore)
        action: String,
        /// Target prompt block id or snapshot id (required for toggle/suppress/enable/restore; optional for macro; omitted for apply/depatch/snapshot)
        #[arg(long)]
        target: Option<String>,
        /// Allowlisted prompt macro (required for action=macro: strip-caps, strip-hedging, compact-whitespace)
        #[arg(long = "macro")]
        macro_name: Option<String>,
    },
    /// Show the 3-way prompt diff (stock/base vs live) and placeholder checks for a prompt block
    Diff {
        /// Agent name (e.g. claude, codex, qwen, kimi, agy, grok)
        agent: String,
        /// Prompt block id to diff
        block_id: String,
        /// Compare against the lobotomized baseline instead of pristine stock
        #[arg(long)]
        lobotomized: bool,
    },
    /// Run a prompt-workbench safety audit (byte cap, poison score, and syntax issues)
    Audit {
        /// Agent name (e.g. claude, codex, qwen, kimi, agy, grok)
        agent: String,
    },
    /// List available time-machine prompt snapshots for an agent
    Snapshots {
        /// Agent name (e.g. claude, codex, qwen, kimi, agy, grok)
        agent: String,
    },
}

#[derive(Args, Debug, Clone)]
pub struct BenchArgs {
    /// Number of measured iterations per benchmark case (1..=5)
    #[arg(long, default_value_t = 3)]
    pub runs: u8,
    /// Optional short label for this benchmark run ([A-Za-z0-9._-]{1,40})
    #[arg(long)]
    pub label: Option<String>,
    /// Show stored benchmark history instead of running a new benchmark
    #[arg(long)]
    pub history: bool,
    /// Emit raw JSON output
    #[arg(long)]
    pub json: bool,
}

const DEFAULT_BENCH_HISTORY_LIMIT: usize = 50;

fn print_json<T: Serialize>(v: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

pub fn run_cache(reg: &Registry, action: CacheCmd, json_out: bool) -> Result<ExitCode> {
    match action {
        CacheCmd::Inspect { session, price } => inspect(reg, &session, price, json_out),
        CacheCmd::Simulate {
            prefix,
            delta,
            turns,
            price,
            label,
        } => simulate(prefix, delta, turns, price, label, json_out),
    }
}

pub fn run_patcher(action: PatcherCmd, json_out: bool) -> Result<ExitCode> {
    match action {
        PatcherCmd::Status => patcher_status(json_out),
        PatcherCmd::Prompts { agent, limit } => patcher_prompts(&agent, limit, json_out),
        PatcherCmd::Action {
            agent,
            action,
            target,
            macro_name,
        } => patcher_action(
            &agent,
            &action,
            target.as_deref(),
            macro_name.as_deref(),
            json_out,
        ),
        PatcherCmd::Diff {
            agent,
            block_id,
            lobotomized,
        } => patcher_diff(&agent, &block_id, lobotomized, json_out),
        PatcherCmd::Audit { agent } => patcher_audit(&agent, json_out),
        PatcherCmd::Snapshots { agent } => patcher_snapshots(&agent, json_out),
    }
}

#[derive(Debug, Serialize)]
struct BenchRunResult {
    ok: bool,
    run: PerfBenchRun,
}

pub fn run_bench(args: BenchArgs) -> Result<ExitCode> {
    if args.history {
        let doc = patcher_bridge::read_bench_history(DEFAULT_BENCH_HISTORY_LIMIT);
        if args.json {
            print_json(&doc)?;
        } else {
            print!("{}", format_bench_history(&doc));
        }
        return Ok(ExitCode::SUCCESS);
    }

    if args.runs == 0 {
        bail!("--runs must be at least 1");
    }

    let run =
        patcher_bridge::run_bench(args.runs, args.label.as_deref()).map_err(|e| anyhow!(e))?;
    if args.json {
        let ok = run.cases.iter().all(|c| c.ok);
        print_json(&BenchRunResult { ok, run })?;
    } else {
        let hist = patcher_bridge::read_bench_history(1);
        print!("{}", format_bench_run(&run, hist.baseline.as_ref()));
    }
    Ok(ExitCode::SUCCESS)
}

/// Infer a reasonable USD / 1M input token price from the session's reported model when `--price`
/// is not supplied.
fn infer_input_price_per_m(model: Option<&str>) -> f64 {
    let m = model.unwrap_or("").to_ascii_lowercase();
    if m.contains("opus") {
        15.0
    } else if m.contains("haiku") {
        0.80
    } else if m.contains("sonnet") {
        3.0
    } else if m.contains("gpt-5") || m.contains("o3") || m.contains("o1") || m.contains("codex") {
        2.50
    } else if m.contains("gpt-4o-mini") || m.contains("flash") {
        0.15
    } else if m.contains("gemini") {
        1.25
    } else {
        3.0
    }
}

fn validate_price(price: f64) -> Result<f64> {
    if !price.is_finite() || price <= 0.0 {
        bail!("--price must be a finite positive USD/1M number");
    }
    Ok(price)
}

/// Convert stored `ContextVersion` records into sanitized JSON enriched with `at_point`/`turn`
/// from the context view's event log, stripping any on-disk prompt filename.
fn merge_versions(disk_versions: &[ContextVersion], view: &Value) -> Vec<Value> {
    let view_versions = view
        .get("versions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if disk_versions.is_empty() {
        return view_versions;
    }

    let by_n: HashMap<u64, &Value> = view_versions
        .iter()
        .filter_map(|v| {
            let n = v
                .get("n")
                .or_else(|| v.get("version"))
                .and_then(Value::as_u64)?;
            Some((n, v))
        })
        .collect();

    disk_versions
        .iter()
        .map(|v| {
            let mut j = serde_json::to_value(v).unwrap_or(Value::Null);
            j["summary"] = json!(v.changes.summary());
            if let Some(p) = j.pointer_mut("/changes/system_prompt") {
                if let Some(o) = p.as_object_mut() {
                    o.remove("file");
                }
            }
            if let Some(ev) = by_n.get(&(v.n as u64)) {
                if let Some(at_point) = ev.get("at_point").and_then(Value::as_u64) {
                    j["at_point"] = json!(at_point);
                }
                if let Some(turn) = ev.get("turn").and_then(Value::as_u64) {
                    j["turn"] = json!(turn);
                }
            }
            j
        })
        .collect()
}

fn inspect(
    reg: &Registry,
    query: &str,
    price_override: Option<f64>,
    json_out: bool,
) -> Result<ExitCode> {
    let home = aura_core::paths::aura_home();
    let id = crate::sessions::resolve_session(&home, query)?;
    let Some(view) = report::session_context(reg, &home, &id) else {
        bail!("session {id} has no launch row in {}", home.display());
    };
    let agent = view["agent"].as_str().unwrap_or("unknown");
    let model = view["latest"]["model"]
        .as_str()
        .or_else(|| view["model"].as_str());
    let price = match price_override {
        Some(p) => validate_price(p)?,
        None => infer_input_price_per_m(model),
    };
    let disk_versions = ctxversion::load(&home, &id);
    let versions = merge_versions(&disk_versions, &view);
    let doc = cache_analysis::analyze_context_view(&id, agent, model, &view, &versions, price);
    if json_out {
        print_json(&doc)?;
    } else {
        print!("{}", format_inspect(&doc));
    }
    Ok(ExitCode::SUCCESS)
}

fn simulate(
    prefix: u64,
    delta: i64,
    turns: u32,
    price: f64,
    label: Option<String>,
    json_out: bool,
) -> Result<ExitCode> {
    let price = validate_price(price)?;
    if turns == 0 {
        bail!("--turns must be at least 1");
    }
    let req = CacheSimRequest {
        delta_prefix_tokens: delta,
        turns_ahead: Some(turns),
        label,
    };
    let doc = cache_analysis::simulate_manipulation(prefix, price, &req);
    if json_out {
        print_json(&doc)?;
    } else {
        print!("{}", format_simulate(&doc, price));
    }
    Ok(ExitCode::SUCCESS)
}

fn patcher_status(json_out: bool) -> Result<ExitCode> {
    let doc = patcher_bridge::read_overview();
    if json_out {
        print_json(&doc)?;
    } else {
        print!("{}", format_patcher_status(&doc));
    }
    Ok(ExitCode::SUCCESS)
}

fn patcher_prompts(agent: &str, limit: Option<usize>, json_out: bool) -> Result<ExitCode> {
    let mut doc = patcher_bridge::read_prompts(agent).map_err(|e| anyhow!(e))?;
    let total_blocks = doc.blocks.len();
    sort_and_limit_blocks(&mut doc.blocks, limit);
    if json_out {
        print_json(&doc)?;
    } else {
        print!("{}", format_patcher_prompts(&doc, total_blocks));
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Serialize)]
struct PatcherActionResult<'a> {
    ok: bool,
    agent: &'a str,
    action: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "macro")]
    macro_name: Option<&'a str>,
    output: String,
}

fn patcher_action(
    agent: &str,
    action: &str,
    target: Option<&str>,
    macro_name: Option<&str>,
    json_out: bool,
) -> Result<ExitCode> {
    let output = patcher_bridge::run_action_ext(agent, action, target, macro_name)
        .map_err(|e| anyhow!(e))?;
    if json_out {
        print_json(&PatcherActionResult {
            ok: true,
            agent,
            action,
            target,
            macro_name,
            output,
        })?;
    } else if output.is_empty() {
        match (macro_name, target) {
            (Some(m), Some(t)) => println!(
                "patcher action ok: {} {} {} {}",
                clean_cell(agent, 24),
                clean_cell(action, 16),
                clean_cell(m, 32),
                clean_cell(t, 128)
            ),
            (Some(m), None) => println!(
                "patcher action ok: {} {} {}",
                clean_cell(agent, 24),
                clean_cell(action, 16),
                clean_cell(m, 32)
            ),
            (None, Some(t)) => println!(
                "patcher action ok: {} {} {}",
                clean_cell(agent, 24),
                clean_cell(action, 16),
                clean_cell(t, 128)
            ),
            (None, None) => println!(
                "patcher action ok: {} {}",
                clean_cell(agent, 24),
                clean_cell(action, 16)
            ),
        }
    } else {
        println!("{output}");
    }
    Ok(ExitCode::SUCCESS)
}

fn patcher_diff(
    agent: &str,
    block_id: &str,
    lobotomized: bool,
    json_out: bool,
) -> Result<ExitCode> {
    let base = if lobotomized {
        Some("lobotomized")
    } else {
        None
    };
    let doc = patcher_bridge::read_diff(agent, block_id, base).map_err(|e| anyhow!(e))?;
    if json_out {
        print_json(&doc)?;
    } else {
        print!("{}", format_patcher_diff(&doc, lobotomized));
    }
    Ok(ExitCode::SUCCESS)
}

fn patcher_audit(agent: &str, json_out: bool) -> Result<ExitCode> {
    let doc = patcher_bridge::read_audit(agent).map_err(|e| anyhow!(e))?;
    if json_out {
        print_json(&doc)?;
    } else {
        print!("{}", format_patcher_audit(&doc));
    }
    Ok(ExitCode::SUCCESS)
}

fn patcher_snapshots(agent: &str, json_out: bool) -> Result<ExitCode> {
    let doc = patcher_bridge::read_snapshots(agent).map_err(|e| anyhow!(e))?;
    if json_out {
        print_json(&doc)?;
    } else {
        print!("{}", format_patcher_snapshots(&doc));
    }
    Ok(ExitCode::SUCCESS)
}

fn sort_and_limit_blocks(blocks: &mut Vec<PatcherPromptBlock>, limit: Option<usize>) {
    blocks.sort_by(|a, b| {
        b.delta_tokens
            .unsigned_abs()
            .cmp(&a.delta_tokens.unsigned_abs())
            .then_with(|| b.tokens.cmp(&a.tokens))
            .then_with(|| a.id.cmp(&b.id))
    });
    if let Some(n) = limit {
        blocks.truncate(n);
    }
}

fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

fn fmt_signed_tokens(n: i64) -> String {
    if n == 0 {
        "0".into()
    } else if n > 0 {
        format!("+{}", fmt_tokens(n as u64))
    } else {
        format!("-{}", fmt_tokens(n.unsigned_abs()))
    }
}

fn fmt_usd(v: f64) -> String {
    let a = v.abs();
    let sign = if v < 0.0 { "-" } else { "" };
    if a == 0.0 {
        "$0.00".into()
    } else if a < 0.01 {
        format!("{sign}${a:.4}")
    } else {
        format!("{sign}${a:.2}")
    }
}

fn fmt_signed_usd(v: f64) -> String {
    if v == 0.0 {
        "$0.00".into()
    } else if v > 0.0 {
        format!("+{}", fmt_usd(v))
    } else {
        fmt_usd(v)
    }
}

fn fmt_ratio_pct(r: f64) -> String {
    let pct = if (0.0..=1.0).contains(&r) {
        r * 100.0
    } else {
        r
    };
    format!("{pct:.1}%")
}

fn clean_cell(s: &str, max: usize) -> String {
    sanitize::mask_trunc(s, max)
}

fn fmt_bytes(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2} MB", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.1} KB", n as f64 / 1e3)
    } else {
        format!("{n} B")
    }
}

fn fmt_ms(ms: f64) -> String {
    if !ms.is_finite() || ms < 0.0 {
        "-".into()
    } else {
        format!("{ms:.1}ms")
    }
}

fn fmt_speedup(baseline_ms: f64, current_ms: f64) -> String {
    if !baseline_ms.is_finite()
        || !current_ms.is_finite()
        || baseline_ms <= 0.0
        || current_ms <= 0.0
    {
        return "-".into();
    }
    format!("{:.2}x", baseline_ms / current_ms)
}

pub fn format_inspect(doc: &CacheInspectorDoc) -> String {
    let mut o = String::new();
    let s = &doc.summary;
    let _ = writeln!(
        o,
        "session {} · {} · {}",
        clean_cell(&doc.session_id, 64),
        clean_cell(&doc.agent, 24),
        doc.model
            .as_deref()
            .map(|m| clean_cell(m, 48))
            .unwrap_or_else(|| "model not named".into())
    );
    let _ = writeln!(
        o,
        "hit ratio: {} avg ({} latest) · {} API call{}",
        fmt_ratio_pct(s.avg_hit_ratio),
        fmt_ratio_pct(s.latest_hit_ratio),
        s.total_calls,
        if s.total_calls == 1 { "" } else { "s" }
    );
    let _ = writeln!(
        o,
        "tokens:    {} cached read · {} cache write",
        fmt_tokens(s.total_cache_read),
        fmt_tokens(s.total_cache_write)
    );
    let _ = writeln!(
        o,
        "events:    {} bust{} · {} TTL expir{} (TTL {}s) · {} edit horizon{}",
        s.bust_count,
        if s.bust_count == 1 { "" } else { "s" },
        s.ttl_expiry_count,
        if s.ttl_expiry_count == 1 { "y" } else { "ies" },
        s.ttl_seconds,
        s.edit_horizon_count,
        if s.edit_horizon_count == 1 { "" } else { "s" }
    );
    let _ = writeln!(
        o,
        "cost est:  ~{} saved · ~{} bust cost",
        fmt_usd(s.estimated_saved_usd),
        fmt_usd(s.estimated_bust_cost_usd)
    );

    if !doc.breakpoints.is_empty() {
        let _ = writeln!(o, "\nBreakpoints");
        let _ = writeln!(
            o,
            "  {:<24} {:>9} {:>7} {:<7} {:<12} SOURCE",
            "LAYER", "TOKENS", "SHARE", "MUTABLE", "STATUS"
        );
        for bp in &doc.breakpoints {
            let _ = writeln!(
                o,
                "  {:<24} {:>9} {:>6.1}% {:<7} {:<12} {}",
                clean_cell(&bp.label, 24),
                fmt_tokens(bp.tokens),
                bp.share_pct,
                if bp.mutable { "yes" } else { "no" },
                clean_cell(&bp.status, 12),
                clean_cell(&bp.source, 24),
            );
        }
    }

    let _ = writeln!(o, "\nTimeline");
    if doc.events.is_empty() {
        let _ = writeln!(o, "  no cache timeline events recorded");
    } else {
        let _ = writeln!(
            o,
            "  {:>4} {:>4} {:<14} {:>8} {:>8} {:>8} {:>6} {:>9} {:>8} LABEL",
            "SEQ", "TURN", "KIND", "TOTAL", "READ", "WRITE", "HIT%", "DELTA", "BUST$"
        );
        for ev in &doc.events {
            let bust = ev.bust_cost_usd.map(fmt_usd).unwrap_or_else(|| "-".into());
            let mut note = clean_cell(&ev.label, 40);
            if !ev.detail.is_empty() {
                let d = clean_cell(&ev.detail, 48);
                if note.is_empty() {
                    note = d;
                } else {
                    note = format!("{note} — {d}");
                }
            }
            if let Some(v) = ev.version {
                let _ = write!(note, " [v{v}]");
            }
            if !ev.shifted_layers.is_empty() {
                let layers: Vec<String> = ev
                    .shifted_layers
                    .iter()
                    .map(|l| clean_cell(l, 20))
                    .collect();
                let _ = write!(note, " (shifted: {})", layers.join(", "));
            }
            let _ = writeln!(
                o,
                "  {:>4} {:>4} {:<14} {:>8} {:>8} {:>8} {:>6} {:>9} {:>8} {}",
                ev.seq,
                ev.turn,
                clean_cell(&ev.kind, 14),
                fmt_tokens(ev.total_tokens),
                fmt_tokens(ev.cache_read),
                fmt_tokens(ev.cache_write),
                fmt_ratio_pct(ev.hit_ratio),
                fmt_signed_tokens(ev.delta_cached),
                bust,
                note
            );
        }
    }
    o
}

pub fn format_simulate(doc: &CacheSimDoc, price_per_m: f64) -> String {
    let mut o = String::new();
    let _ = writeln!(
        o,
        "cache simulate · {} · prefix {} -> {} ({}) @ ${price_per_m:.2}/1M input",
        clean_cell(&doc.label, 48),
        fmt_tokens(doc.current_prefix_tokens),
        fmt_tokens(doc.new_prefix_tokens),
        fmt_signed_tokens(doc.delta_prefix_tokens),
    );
    let _ = writeln!(
        o,
        "1-turn bust cost:           {}",
        fmt_usd(doc.one_turn_bust_cost_usd)
    );
    let _ = writeln!(
        o,
        "steady-state savings/turn:  {}",
        fmt_signed_usd(doc.per_turn_steady_savings_usd)
    );
    let _ = writeln!(
        o,
        "break-even turn:            {}",
        doc.break_even_turns
            .map(|t| format!("turn {t}"))
            .unwrap_or_else(|| "none".into())
    );
    let _ = writeln!(
        o,
        "net savings ({} turn{}):     {}",
        doc.turns.len(),
        if doc.turns.len() == 1 { "" } else { "s" },
        fmt_signed_usd(doc.net_savings_over_horizon_usd)
    );
    if !doc.turns.is_empty() {
        let _ = writeln!(o, "\nTurn projection");
        let _ = writeln!(
            o,
            "  {:>4} {:>10} {:>10} {:>11} {:>10} {:>11}",
            "TURN", "BASELINE", "MODIFIED", "CUM DELTA", "CACHE READ", "CACHE WRITE"
        );
        for t in &doc.turns {
            let _ = writeln!(
                o,
                "  {:>4} {:>10} {:>10} {:>11} {:>10} {:>11}",
                t.turn,
                fmt_usd(t.baseline_cost_usd),
                fmt_usd(t.modified_cost_usd),
                fmt_signed_usd(t.cumulative_delta_usd),
                fmt_tokens(t.cache_read),
                fmt_tokens(t.cache_write),
            );
        }
    }
    o
}

fn fmt_blocks(a: &PatcherAgentSummary) -> String {
    if a.blocks_active.is_none() && a.blocks_suppressed.is_none() && a.blocks_edited.is_none() {
        return "-".into();
    }
    let opt = |v: Option<u64>| v.map(|n| n.to_string()).unwrap_or_else(|| "-".into());
    format!(
        "{}/{}/{}",
        opt(a.blocks_active),
        opt(a.blocks_suppressed),
        opt(a.blocks_edited)
    )
}

fn fmt_live_stock(a: &PatcherAgentSummary) -> String {
    match (a.tokens_live, a.tokens_stock) {
        (Some(l), Some(s)) => format!("{} / {}", fmt_tokens(l), fmt_tokens(s)),
        (Some(l), None) => format!("{} / -", fmt_tokens(l)),
        (None, Some(s)) => format!("- / {}", fmt_tokens(s)),
        (None, None) => "-".into(),
    }
}

pub fn format_patcher_status(doc: &PatcherOverviewDoc) -> String {
    let mut o = String::new();
    if !doc.installed {
        let _ = writeln!(o, "agent-patcher: not installed");
        if let Some(e) = &doc.error {
            let _ = writeln!(o, "error: {}", clean_cell(e, 160));
        }
        return o;
    }
    if let Some(bin) = &doc.binary {
        let _ = writeln!(o, "agent-patcher: {}", clean_cell(bin, 120));
    }
    if let Some(e) = &doc.error {
        let _ = writeln!(o, "warning: {}", clean_cell(e, 160));
    }
    if doc.agents.is_empty() {
        let _ = writeln!(o, "no agents reported");
        return o;
    }
    let _ = writeln!(
        o,
        "{:<8} {:<10} {:<14} {:<17} {:>8} DRIFT",
        "AGENT", "STATE", "BLOCKS A/S/E", "TOKENS LIVE/STK", "SAVED%"
    );
    for a in &doc.agents {
        let saved = a
            .saved_pct
            .map(|p| format!("{p:.1}%"))
            .unwrap_or_else(|| "-".into());
        let mut drift = a
            .drift
            .as_deref()
            .map(|d| clean_cell(d, 48))
            .unwrap_or_else(|| "ok".into());
        if a.cap_ok == Some(false) {
            drift.push_str(" (over byte cap)");
        }
        let _ = writeln!(
            o,
            "{:<8} {:<10} {:<14} {:<17} {:>8} {}",
            clean_cell(&a.agent, 8),
            clean_cell(&a.state, 10),
            fmt_blocks(a),
            fmt_live_stock(a),
            saved,
            drift
        );
    }
    o
}

pub fn format_patcher_prompts(doc: &PatcherPromptsDoc, total_blocks: usize) -> String {
    let mut o = String::new();
    let _ = write!(o, "patcher prompts · {}", clean_cell(&doc.agent, 24));
    if let Some(s) = &doc.summary {
        let saved = s
            .saved_pct
            .map(|p| format!(" · saved {p:.1}%"))
            .unwrap_or_default();
        let _ = write!(
            o,
            " · {} · blocks A/S/E {} · tokens {}{}",
            clean_cell(&s.state, 16),
            fmt_blocks(s),
            fmt_live_stock(s),
            saved
        );
    }
    let _ = writeln!(o);
    if let Some(e) = &doc.error {
        let _ = writeln!(o, "warning: {}", clean_cell(e, 160));
    }
    if doc.blocks.is_empty() {
        let _ = writeln!(o, "no prompt blocks reported");
        return o;
    }
    let _ = writeln!(
        o,
        "{:<24} {:<14} {:<12} {:>8} {:>9} TITLE",
        "ID", "CATEGORY", "STATUS", "TOKENS", "DELTA"
    );
    for b in &doc.blocks {
        let _ = writeln!(
            o,
            "{:<24} {:<14} {:<12} {:>8} {:>9} {}",
            clean_cell(&b.id, 24),
            clean_cell(&b.category, 14),
            clean_cell(&b.status, 12),
            fmt_tokens(b.tokens),
            fmt_signed_tokens(b.delta_tokens),
            clean_cell(&b.title, 48),
        );
    }
    if total_blocks > doc.blocks.len() {
        let _ = writeln!(
            o,
            "showing {} of {} prompt blocks (sorted by absolute savings)",
            doc.blocks.len(),
            total_blocks
        );
    }
    o
}

pub fn format_patcher_diff(doc: &PatcherDiffDoc, lobotomized: bool) -> String {
    let mut o = String::new();
    let base_label = if lobotomized {
        "lobotomized"
    } else {
        "pristine"
    };
    let status = if doc.status.is_empty() {
        "unknown"
    } else {
        doc.status.as_str()
    };
    let _ = writeln!(
        o,
        "patcher diff · {} · {} · {} · base {}",
        clean_cell(&doc.agent, 24),
        clean_cell(&doc.id, 64),
        clean_cell(status, 16),
        base_label,
    );
    if !doc.title.is_empty() {
        let _ = writeln!(o, "title:        {}", clean_cell(&doc.title, 96));
    }
    if !doc.placeholders.is_empty() {
        let vars: Vec<String> = doc.placeholders.iter().map(|v| clean_cell(v, 48)).collect();
        let _ = writeln!(o, "placeholders: {}", vars.join(", "));
    }
    if !doc.missing_vars.is_empty() {
        let missing: Vec<String> = doc.missing_vars.iter().map(|v| clean_cell(v, 48)).collect();
        let _ = writeln!(o, "missing vars: {} (WARNING)", missing.join(", "));
    }
    let diff = sanitize::mask_secrets(&sanitize::clean_text(&doc.unified_diff));
    if !diff.trim().is_empty() {
        let _ = writeln!(o);
        o.push_str(&diff);
        if !o.ends_with('\n') {
            o.push('\n');
        }
    } else if doc.base == doc.live {
        let _ = writeln!(o, "no differences (live matches {base_label})");
    } else {
        let _ = writeln!(
            o,
            "diff unavailable (base {} · live {})",
            fmt_bytes(doc.base.len() as u64),
            fmt_bytes(doc.live.len() as u64),
        );
    }
    o
}

pub fn format_patcher_audit(doc: &PatcherAuditDoc) -> String {
    let mut o = String::new();
    let verdict = if doc.ok { "PASS" } else { "FAIL" };
    let _ = writeln!(
        o,
        "patcher audit · {} · {}",
        clean_cell(&doc.agent, 24),
        verdict
    );
    let cap_status = if doc.over_cap { "OVER CAP" } else { "ok" };
    let pct = if doc.byte_cap > 0 {
        format!(
            " ({:.1}%)",
            (doc.bytes_live as f64 / doc.byte_cap as f64) * 100.0
        )
    } else {
        String::new()
    };
    let _ = writeln!(
        o,
        "bytes:   {} / {}{} [{}]",
        fmt_bytes(doc.bytes_live),
        fmt_bytes(doc.byte_cap),
        pct,
        cap_status,
    );
    let _ = writeln!(o, "poison:  {}", doc.poison_count);
    let _ = writeln!(o, "issues:  {}", doc.issues.len());
    if !doc.issues.is_empty() {
        let _ = writeln!(o, "\nIssues");
        let _ = writeln!(o, "  {:<8} {:<16} {:<24} MESSAGE", "SEV", "CODE", "BLOCK");
        for issue in &doc.issues {
            let block = issue
                .block_id
                .as_deref()
                .map(|b| clean_cell(b, 24))
                .unwrap_or_else(|| "-".into());
            let _ = writeln!(
                o,
                "  {:<8} {:<16} {:<24} {}",
                clean_cell(&issue.severity, 8),
                clean_cell(&issue.code, 16),
                block,
                clean_cell(&issue.message, 120),
            );
        }
    }
    o
}

pub fn format_patcher_snapshots(doc: &PatcherSnapshotsDoc) -> String {
    let mut o = String::new();
    let _ = writeln!(
        o,
        "patcher snapshots · {} · {} snapshot{}",
        clean_cell(&doc.agent, 24),
        doc.snapshots.len(),
        if doc.snapshots.len() == 1 { "" } else { "s" }
    );
    if doc.snapshots.is_empty() {
        let _ = writeln!(o, "no snapshots recorded");
        return o;
    }
    let _ = writeln!(o, "{:<24} {:<24} {:>10} NOTE", "ID", "CREATED", "BYTES");
    for s in &doc.snapshots {
        let created = if s.created_at.is_empty() {
            "-".into()
        } else {
            clean_cell(&s.created_at, 24)
        };
        let note = if s.note.is_empty() {
            "-".into()
        } else {
            clean_cell(&s.note, 64)
        };
        let _ = writeln!(
            o,
            "{:<24} {:<24} {:>10} {}",
            clean_cell(&s.id, 24),
            created,
            fmt_bytes(s.bytes),
            note,
        );
    }
    o
}

fn write_bench_cases_table(
    o: &mut String,
    indent: &str,
    run: &PerfBenchRun,
    baseline: Option<&PerfBenchRun>,
) {
    let base_by_case: HashMap<&str, f64> = baseline
        .map(|b| {
            b.cases
                .iter()
                .map(|c| (c.name.as_str(), c.p50_ms))
                .collect()
        })
        .unwrap_or_default();

    let _ = writeln!(
        o,
        "{indent}{:<28} {:<6} {:>9} {:>9} {:>9} {:>9}",
        "CASE", "STATUS", "P50", "P95", "MIN", "SPEEDUP"
    );
    for c in &run.cases {
        let speedup = base_by_case
            .get(c.name.as_str())
            .map(|&b_ms| fmt_speedup(b_ms, c.p50_ms))
            .unwrap_or_else(|| "-".into());
        let _ = writeln!(
            o,
            "{indent}{:<28} {:<6} {:>9} {:>9} {:>9} {:>9}",
            clean_cell(&c.name, 28),
            if c.ok { "ok" } else { "FAIL" },
            fmt_ms(c.p50_ms),
            fmt_ms(c.p95_ms),
            fmt_ms(c.min_ms),
            speedup,
        );
    }
}

pub fn format_bench_run(run: &PerfBenchRun, baseline: Option<&PerfBenchRun>) -> String {
    let mut o = String::new();
    let tag = if run.label.is_empty() {
        clean_cell(&run.id, 32)
    } else {
        clean_cell(&run.label, 32)
    };
    let time = if run.iso_time.is_empty() {
        "-".into()
    } else {
        clean_cell(&run.iso_time, 24)
    };
    let _ = writeln!(
        o,
        "bench run · {} · sha {} · {}",
        tag,
        clean_cell(&run.git_sha, 12),
        time
    );
    let speedup_note = match baseline {
        Some(base) => format!(
            " · speedup {} vs baseline ({})",
            fmt_speedup(base.p50_ms, run.p50_ms),
            fmt_ms(base.p50_ms)
        ),
        None => String::new(),
    };
    let _ = writeln!(
        o,
        "summary: p50 {} · p95 {} · mean {}{}",
        fmt_ms(run.p50_ms),
        fmt_ms(run.p95_ms),
        fmt_ms(run.mean_ms),
        speedup_note
    );
    if run.cases.is_empty() {
        let _ = writeln!(o, "no benchmark cases reported");
    } else {
        let _ = writeln!(o);
        write_bench_cases_table(&mut o, "", run, baseline);
    }
    o
}

pub fn format_bench_history(doc: &PerfBenchDoc) -> String {
    let mut o = String::new();
    if doc.history.is_empty() {
        let _ = writeln!(o, "bench history: no benchmark runs recorded");
        return o;
    }
    let count = doc.history.len();
    let _ = write!(
        o,
        "bench history · {} run{}",
        count,
        if count == 1 { "" } else { "s" }
    );
    if let Some(latest) = &doc.latest {
        let _ = write!(
            o,
            " · latest p50 {} (p95 {})",
            fmt_ms(latest.p50_ms),
            fmt_ms(latest.p95_ms)
        );
        if let Some(base) = &doc.baseline {
            let _ = write!(
                o,
                " · baseline {} · speedup {}",
                fmt_ms(base.p50_ms),
                fmt_speedup(base.p50_ms, latest.p50_ms)
            );
        }
    }
    let _ = writeln!(o);

    let baseline_p50 = doc.baseline.as_ref().map(|b| b.p50_ms);
    let _ = writeln!(
        o,
        "{:<20} {:<9} {:<20} {:>9} {:>9} {:>9} {:>9}",
        "TIME", "SHA", "LABEL", "P50", "P95", "MEAN", "SPEEDUP"
    );
    for run in &doc.history {
        let time = if run.iso_time.is_empty() {
            clean_cell(&run.id, 20)
        } else {
            clean_cell(&run.iso_time, 20)
        };
        let label = if run.label.is_empty() {
            "-".into()
        } else {
            clean_cell(&run.label, 20)
        };
        let speedup = baseline_p50
            .map(|b_ms| fmt_speedup(b_ms, run.p50_ms))
            .unwrap_or_else(|| "-".into());
        let _ = writeln!(
            o,
            "{:<20} {:<9} {:<20} {:>9} {:>9} {:>9} {:>9}",
            time,
            clean_cell(&run.git_sha, 9),
            label,
            fmt_ms(run.p50_ms),
            fmt_ms(run.p95_ms),
            fmt_ms(run.mean_ms),
            speedup,
        );
    }

    if let Some(latest) = doc.latest.as_ref().filter(|l| !l.cases.is_empty()) {
        let tag = if latest.label.is_empty() {
            clean_cell(&latest.id, 32)
        } else {
            clean_cell(&latest.label, 32)
        };
        let _ = writeln!(o, "\nLatest cases ({tag})");
        write_bench_cases_table(&mut o, "  ", latest, doc.baseline.as_ref());
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use aura_core::cache_analysis::{
        CacheLayerBreakpoint, CacheSimTurn, CacheSummary, CacheTimelineEvent,
    };
    use clap::Parser;

    #[derive(Parser)]
    struct TestCli {
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        cmd: TestRoot,
    }

    #[derive(Subcommand)]
    enum TestRoot {
        Cache {
            #[command(subcommand)]
            action: CacheCmd,
        },
        Patcher {
            #[command(subcommand)]
            action: PatcherCmd,
        },
        Bench(BenchArgs),
    }

    #[test]
    fn parses_cache_simulate_with_negative_delta_and_json() {
        let cli = TestCli::try_parse_from([
            "aura", "cache", "simulate", "--prefix", "50000", "--delta", "-8000", "--turns", "12",
            "--price", "15.0", "--json",
        ])
        .unwrap();
        assert!(cli.json);
        match cli.cmd {
            TestRoot::Cache {
                action:
                    CacheCmd::Simulate {
                        prefix,
                        delta,
                        turns,
                        price,
                        label,
                    },
            } => {
                assert_eq!(prefix, 50_000);
                assert_eq!(delta, -8_000);
                assert_eq!(turns, 12);
                assert!((price - 15.0).abs() < 1e-9);
                assert!(label.is_none());
            }
            _ => panic!("expected CacheCmd::Simulate"),
        }
    }

    #[test]
    fn parses_patcher_prompts_with_limit() {
        let cli = TestCli::try_parse_from([
            "aura", "patcher", "prompts", "claude", "--limit", "5", "--json",
        ])
        .unwrap();
        assert!(cli.json);
        match cli.cmd {
            TestRoot::Patcher {
                action: PatcherCmd::Prompts { agent, limit },
            } => {
                assert_eq!(agent, "claude");
                assert_eq!(limit, Some(5));
            }
            _ => panic!("expected PatcherCmd::Prompts"),
        }
    }

    #[test]
    fn formats_inspect_summary_breakpoints_and_timeline() {
        let doc = CacheInspectorDoc {
            session_id: "sess-123".into(),
            agent: "claude".into(),
            model: Some("claude-sonnet-4-5".into()),
            summary: CacheSummary {
                total_calls: 4,
                avg_hit_ratio: 0.78,
                latest_hit_ratio: 0.91,
                total_cache_read: 120_000,
                total_cache_write: 28_000,
                bust_count: 1,
                ttl_expiry_count: 1,
                edit_horizon_count: 1,
                estimated_saved_usd: 0.32,
                estimated_bust_cost_usd: 0.08,
                ttl_seconds: 300,
            },
            breakpoints: vec![CacheLayerBreakpoint {
                id: "system".into(),
                label: "System prompt".into(),
                tokens: 14_000,
                share_pct: 42.5,
                mutable: true,
                status: "stable".into(),
                source: "agent".into(),
            }],
            events: vec![CacheTimelineEvent {
                seq: 2,
                turn: 2,
                ts_ms: Some(1_700_000_000_000),
                kind: "bust".into(),
                label: "Prefix invalidated".into(),
                detail: "MCP server toggled".into(),
                total_tokens: 32_000,
                cache_read: 0,
                cache_write: 32_000,
                uncached_input: 500,
                hit_ratio: 0.0,
                delta_cached: -24_000,
                version: Some(2),
                shifted_layers: vec!["mcp".into()],
                bust_cost_usd: Some(0.12),
            }],
        };
        let out = format_inspect(&doc);
        assert!(out.contains("78.0% avg (91.0% latest)"), "{out}");
        assert!(
            out.contains("120.0k cached read · 28.0k cache write"),
            "{out}"
        );
        assert!(out.contains("1 bust · 1 TTL expiry (TTL 300s)"), "{out}");
        assert!(out.contains("System prompt"), "{out}");
        assert!(out.contains("Prefix invalidated"), "{out}");
        assert!(out.contains("[v2]"), "{out}");
        assert!(out.contains("(shifted: mcp)"), "{out}");
    }

    #[test]
    fn formats_simulate_output_with_break_even_and_turns() {
        let doc = CacheSimDoc {
            label: "Drop 2 MCPs".into(),
            current_prefix_tokens: 50_000,
            new_prefix_tokens: 42_000,
            delta_prefix_tokens: -8_000,
            one_turn_bust_cost_usd: 0.1575,
            per_turn_steady_savings_usd: 0.0024,
            break_even_turns: Some(66),
            net_savings_over_horizon_usd: -0.1335,
            turns: vec![CacheSimTurn {
                turn: 1,
                baseline_cost_usd: 0.015,
                modified_cost_usd: 0.1725,
                cumulative_delta_usd: -0.1575,
                cache_read: 0,
                cache_write: 42_000,
            }],
        };
        let out = format_simulate(&doc, 3.0);
        assert!(out.contains("50.0k -> 42.0k (-8.0k)"), "{out}");
        assert!(out.contains("1-turn bust cost:"), "{out}");
        assert!(out.contains("break-even turn:            turn 66"), "{out}");
        assert!(out.contains("Turn projection"), "{out}");
    }

    #[test]
    fn sorts_patcher_prompts_by_absolute_savings_and_limits() {
        let mut blocks = vec![
            PatcherPromptBlock {
                id: "small".into(),
                title: "Small".into(),
                category: "core".into(),
                status: "edited".into(),
                tokens: 500,
                delta_tokens: -200,
            },
            PatcherPromptBlock {
                id: "big_cut".into(),
                title: "Big cut".into(),
                category: "tools".into(),
                status: "suppressed".into(),
                tokens: 0,
                delta_tokens: -4_500,
            },
            PatcherPromptBlock {
                id: "big_add".into(),
                title: "Big add".into(),
                category: "custom".into(),
                status: "edited".into(),
                tokens: 2_000,
                delta_tokens: 1_800,
            },
        ];
        sort_and_limit_blocks(&mut blocks, Some(2));
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].id, "big_cut");
        assert_eq!(blocks[1].id, "big_add");
    }

    #[test]
    fn formats_patcher_status_table() {
        let doc = PatcherOverviewDoc {
            installed: true,
            binary: Some("/Users/test/.local/bin/agent-patcher".into()),
            error: None,
            agents: vec![PatcherAgentSummary {
                agent: "claude".into(),
                state: "patched".into(),
                detail: "ok".into(),
                drift: None,
                blocks_total: Some(18),
                blocks_active: Some(10),
                blocks_suppressed: Some(6),
                blocks_edited: Some(2),
                tokens_live: Some(14_200),
                tokens_stock: Some(22_000),
                tokens_saved: Some(7_800),
                saved_pct: Some(35.5),
                bytes_live: None,
                bytes_cap: None,
                cap_ok: Some(true),
            }],
        };
        let out = format_patcher_status(&doc);
        assert!(out.contains("claude"), "{out}");
        assert!(out.contains("10/6/2"), "{out}");
        assert!(out.contains("14.2k / 22.0k"), "{out}");
        assert!(out.contains("35.5%"), "{out}");
    }

    #[test]
    fn validates_price_strictly_positive_and_finite() {
        assert!(validate_price(0.0).is_err());
        assert!(validate_price(-0.0).is_err());
        assert!(validate_price(-3.0).is_err());
        assert!(validate_price(f64::NAN).is_err());
        assert!(validate_price(f64::INFINITY).is_err());
        assert!(validate_price(f64::NEG_INFINITY).is_err());
        assert!((validate_price(3.0).unwrap() - 3.0).abs() < 1e-9);
        assert!((validate_price(0.15).unwrap() - 0.15).abs() < 1e-9);
    }

    #[test]
    fn merges_versions_with_at_point_turn_and_strips_prompt_file() {
        use aura_core::ctxversion::{Changes, PromptEdit};

        let disk = vec![ContextVersion {
            n: 2,
            at_turn: 3,
            created_at: "2026-11-23T00:00:00Z".into(),
            reason: "apply".into(),
            restored_from: None,
            changes: Changes {
                mcp_off: vec!["github".into()],
                skills_off: false,
                system_prompt: Some(PromptEdit {
                    mode: "append".into(),
                    file: "prompt-v2.txt".into(),
                    chars: 42,
                    lines: 2,
                }),
            },
            applied_via: "live+resume".into(),
            claude_folder_key: None,
            key_error: None,
            total_before: Some(40_000),
            total_after: Some(32_000),
        }];
        let view = json!({
            "versions": [{"n": 2, "turn": 3, "at_point": 7}]
        });
        let merged = merge_versions(&disk, &view);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0]["at_point"], 7);
        assert_eq!(merged[0]["turn"], 3);
        assert!(merged[0].pointer("/changes/system_prompt/file").is_none());
        assert_eq!(merged[0]["changes"]["system_prompt"]["chars"], 42);

        // Falls back to view["versions"] when disk_versions is empty.
        let fallback = merge_versions(&[], &view);
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0]["at_point"], 7);
    }

    #[test]
    fn parses_patcher_action_subcommand_and_rejects_bad_args() {
        let cli = TestCli::try_parse_from([
            "aura",
            "patcher",
            "action",
            "claude",
            "toggle",
            "--target",
            "skill-model-migration-guide",
            "--json",
        ])
        .unwrap();
        assert!(cli.json);
        match cli.cmd {
            TestRoot::Patcher {
                action:
                    PatcherCmd::Action {
                        agent,
                        action,
                        target,
                        macro_name,
                    },
            } => {
                assert_eq!(agent, "claude");
                assert_eq!(action, "toggle");
                assert_eq!(target.as_deref(), Some("skill-model-migration-guide"));
                assert!(macro_name.is_none());
            }
            _ => panic!("expected PatcherCmd::Action"),
        }

        let apply_cli =
            TestCli::try_parse_from(["aura", "patcher", "action", "claude", "apply"]).unwrap();
        assert!(!apply_cli.json);
        match apply_cli.cmd {
            TestRoot::Patcher {
                action:
                    PatcherCmd::Action {
                        agent,
                        action,
                        target,
                        macro_name,
                    },
            } => {
                assert_eq!(agent, "claude");
                assert_eq!(action, "apply");
                assert!(target.is_none());
                assert!(macro_name.is_none());
            }
            _ => panic!("expected PatcherCmd::Action"),
        }

        let macro_cli = TestCli::try_parse_from([
            "aura",
            "patcher",
            "action",
            "claude",
            "macro",
            "--macro",
            "strip-caps",
            "--target",
            "skill-foo",
            "--json",
        ])
        .unwrap();
        assert!(macro_cli.json);
        match macro_cli.cmd {
            TestRoot::Patcher {
                action:
                    PatcherCmd::Action {
                        agent,
                        action,
                        target,
                        macro_name,
                    },
            } => {
                assert_eq!(agent, "claude");
                assert_eq!(action, "macro");
                assert_eq!(target.as_deref(), Some("skill-foo"));
                assert_eq!(macro_name.as_deref(), Some("strip-caps"));
            }
            _ => panic!("expected PatcherCmd::Action"),
        }

        // Validation errors propagate cleanly before executing any subprocess.
        assert!(patcher_action("claude", "toggle", Some("foo & calc"), None, false).is_err());
        assert!(patcher_action("claude", "toggle", None, None, false).is_err());
        assert!(patcher_action("unknown", "apply", None, None, false).is_err());
        assert!(patcher_action("claude", "macro", None, Some("bad-macro"), false).is_err());
        assert!(patcher_action("claude", "restore", Some("../snap"), None, false).is_err());
    }

    #[test]
    fn parses_patcher_diff_audit_and_snapshots_subcommands() {
        let diff_cli = TestCli::try_parse_from([
            "aura",
            "patcher",
            "diff",
            "claude",
            "skill-model-migration-guide",
            "--lobotomized",
            "--json",
        ])
        .unwrap();
        assert!(diff_cli.json);
        match diff_cli.cmd {
            TestRoot::Patcher {
                action:
                    PatcherCmd::Diff {
                        agent,
                        block_id,
                        lobotomized,
                    },
            } => {
                assert_eq!(agent, "claude");
                assert_eq!(block_id, "skill-model-migration-guide");
                assert!(lobotomized);
            }
            _ => panic!("expected PatcherCmd::Diff"),
        }

        let diff_pristine =
            TestCli::try_parse_from(["aura", "patcher", "diff", "codex", "core-rules"]).unwrap();
        assert!(!diff_pristine.json);
        match diff_pristine.cmd {
            TestRoot::Patcher {
                action:
                    PatcherCmd::Diff {
                        agent,
                        block_id,
                        lobotomized,
                    },
            } => {
                assert_eq!(agent, "codex");
                assert_eq!(block_id, "core-rules");
                assert!(!lobotomized);
            }
            _ => panic!("expected PatcherCmd::Diff"),
        }

        let audit_cli =
            TestCli::try_parse_from(["aura", "patcher", "audit", "claude", "--json"]).unwrap();
        assert!(audit_cli.json);
        match audit_cli.cmd {
            TestRoot::Patcher {
                action: PatcherCmd::Audit { agent },
            } => assert_eq!(agent, "claude"),
            _ => panic!("expected PatcherCmd::Audit"),
        }

        let snaps_cli =
            TestCli::try_parse_from(["aura", "patcher", "snapshots", "qwen", "--json"]).unwrap();
        assert!(snaps_cli.json);
        match snaps_cli.cmd {
            TestRoot::Patcher {
                action: PatcherCmd::Snapshots { agent },
            } => assert_eq!(agent, "qwen"),
            _ => panic!("expected PatcherCmd::Snapshots"),
        }

        // Validation rejects unknown agent / malicious block_id before spawning subprocesses.
        assert!(patcher_diff("unknown", "block-1", false, false).is_err());
        assert!(patcher_diff("claude", "--flag-inject", false, false).is_err());
        assert!(patcher_audit("unknown", false).is_err());
        assert!(patcher_snapshots("unknown", false).is_err());
    }

    #[test]
    fn parses_top_level_bench_subcommand_and_validates() {
        let default_cli = TestCli::try_parse_from(["aura", "bench"]).unwrap();
        match default_cli.cmd {
            TestRoot::Bench(args) => {
                assert_eq!(args.runs, 3);
                assert!(args.label.is_none());
                assert!(!args.history);
                assert!(!args.json);
            }
            _ => panic!("expected TestRoot::Bench"),
        }

        let run_cli = TestCli::try_parse_from([
            "aura",
            "bench",
            "--runs",
            "5",
            "--label",
            "after-json",
            "--json",
        ])
        .unwrap();
        match run_cli.cmd {
            TestRoot::Bench(args) => {
                assert_eq!(args.runs, 5);
                assert_eq!(args.label.as_deref(), Some("after-json"));
                assert!(!args.history);
                assert!(args.json);
            }
            _ => panic!("expected TestRoot::Bench"),
        }

        let hist_cli = TestCli::try_parse_from(["aura", "bench", "--history", "--json"]).unwrap();
        match hist_cli.cmd {
            TestRoot::Bench(args) => {
                assert!(args.history);
                assert!(args.json);
            }
            _ => panic!("expected TestRoot::Bench"),
        }

        // Zero runs and malformed labels are rejected before spawning any subprocess.
        assert!(run_bench(BenchArgs {
            runs: 0,
            label: None,
            history: false,
            json: false,
        })
        .is_err());
        assert!(run_bench(BenchArgs {
            runs: 1,
            label: Some("--evil".into()),
            history: false,
            json: false,
        })
        .is_err());
    }

    #[test]
    fn formats_patcher_diff_with_placeholders_and_no_diff_state() {
        let doc = PatcherDiffDoc {
            agent: "claude".into(),
            id: "skill-auto-mode".into(),
            title: "Skill: Auto mode setup".into(),
            status: "edited".into(),
            stock: "hello ${USER}".into(),
            base: "hello ${USER}".into(),
            live: "hi".into(),
            unified_diff: "--- base\n+++ live\n@@ -1 +1 @@\n-hello ${USER}\n+hi\n".into(),
            placeholders: vec!["${USER}".into()],
            missing_vars: vec!["${USER}".into()],
        };
        let out = format_patcher_diff(&doc, true);
        assert!(
            out.contains("patcher diff · claude · skill-auto-mode · edited · base lobotomized"),
            "{out}"
        );
        assert!(out.contains("placeholders: ${USER}"), "{out}");
        assert!(out.contains("missing vars: ${USER} (WARNING)"), "{out}");
        assert!(out.contains("-hello ${USER}"), "{out}");

        let clean_doc = PatcherDiffDoc {
            agent: "claude".into(),
            id: "core-rules".into(),
            title: String::new(),
            status: "active".into(),
            stock: "same".into(),
            base: "same".into(),
            live: "same".into(),
            unified_diff: String::new(),
            placeholders: Vec::new(),
            missing_vars: Vec::new(),
        };
        let clean_out = format_patcher_diff(&clean_doc, false);
        assert!(clean_out.contains("base pristine"), "{clean_out}");
        assert!(
            clean_out.contains("no differences (live matches pristine)"),
            "{clean_out}"
        );
    }

    #[test]
    fn formats_patcher_audit_pass_and_fail_with_issues() {
        use aura_core::patcher_bridge::PatcherAuditIssue;

        let fail_doc = PatcherAuditDoc {
            agent: "claude".into(),
            ok: false,
            bytes_live: 275_000,
            byte_cap: 250_000,
            over_cap: true,
            poison_count: 2,
            issues: vec![PatcherAuditIssue {
                severity: "error".into(),
                code: "missing_var".into(),
                block_id: Some("skill-auto".into()),
                message: "Placeholder ${TOOL_NAME} removed".into(),
            }],
        };
        let out = format_patcher_audit(&fail_doc);
        assert!(out.contains("patcher audit · claude · FAIL"), "{out}");
        assert!(
            out.contains("275.0 KB / 250.0 KB (110.0%) [OVER CAP]"),
            "{out}"
        );
        assert!(out.contains("poison:  2"), "{out}");
        assert!(out.contains("missing_var"), "{out}");
        assert!(out.contains("skill-auto"), "{out}");

        let pass_doc = PatcherAuditDoc {
            agent: "codex".into(),
            ok: true,
            bytes_live: 666,
            byte_cap: 128_000,
            over_cap: false,
            poison_count: 0,
            issues: Vec::new(),
        };
        let pass_out = format_patcher_audit(&pass_doc);
        assert!(
            pass_out.contains("patcher audit · codex · PASS"),
            "{pass_out}"
        );
        assert!(
            pass_out.contains("666 B / 128.0 KB (0.5%) [ok]"),
            "{pass_out}"
        );
        assert!(!pass_out.contains("Issues"), "{pass_out}");
    }

    #[test]
    fn formats_patcher_snapshots_table_and_empty_state() {
        use aura_core::patcher_bridge::PatcherSnapshotRow;

        let doc = PatcherSnapshotsDoc {
            agent: "claude".into(),
            snapshots: vec![PatcherSnapshotRow {
                id: "20261124-010000".into(),
                created_at: "2026-11-24T01:00:00Z".into(),
                note: "before macro strip".into(),
                bytes: 142_700,
            }],
        };
        let out = format_patcher_snapshots(&doc);
        assert!(
            out.contains("patcher snapshots · claude · 1 snapshot"),
            "{out}"
        );
        assert!(out.contains("20261124-010000"), "{out}");
        assert!(out.contains("142.7 KB"), "{out}");
        assert!(out.contains("before macro strip"), "{out}");

        let empty = PatcherSnapshotsDoc {
            agent: "codex".into(),
            snapshots: Vec::new(),
        };
        let empty_out = format_patcher_snapshots(&empty);
        assert!(empty_out.contains("0 snapshots"), "{empty_out}");
        assert!(empty_out.contains("no snapshots recorded"), "{empty_out}");
    }

    #[test]
    fn formats_bench_run_and_history_with_p50_p95_and_speedup() {
        use aura_core::patcher_bridge::PerfBenchCase;

        let baseline = PerfBenchRun {
            id: "run-1".into(),
            ts_ms: 1_700_000_000_000,
            iso_time: "2026-11-24T00:10:00Z".into(),
            git_sha: "f0db30a".into(),
            label: "baseline".into(),
            source: "agent-patcher".into(),
            p50_ms: 100.0,
            p95_ms: 130.0,
            mean_ms: 104.5,
            cases: vec![
                PerfBenchCase {
                    name: "cli_status".into(),
                    p50_ms: 80.0,
                    p95_ms: 100.0,
                    min_ms: 75.0,
                    ok: true,
                },
                PerfBenchCase {
                    name: "cli_prompts_claude_list".into(),
                    p50_ms: 120.0,
                    p95_ms: 160.0,
                    min_ms: 110.0,
                    ok: true,
                },
            ],
        };
        let latest = PerfBenchRun {
            id: "run-2".into(),
            ts_ms: 1_700_000_060_000,
            iso_time: "2026-11-24T01:15:00Z".into(),
            git_sha: "a1b2c3d".into(),
            label: "after-json".into(),
            source: "agent-patcher".into(),
            p50_ms: 50.0,
            p95_ms: 65.0,
            mean_ms: 52.0,
            cases: vec![
                PerfBenchCase {
                    name: "cli_status".into(),
                    p50_ms: 40.0,
                    p95_ms: 50.0,
                    min_ms: 38.0,
                    ok: true,
                },
                PerfBenchCase {
                    name: "cli_prompts_claude_list".into(),
                    p50_ms: 60.0,
                    p95_ms: 80.0,
                    min_ms: 55.0,
                    ok: false,
                },
            ],
        };

        let run_out = format_bench_run(&latest, Some(&baseline));
        assert!(
            run_out.contains("bench run · after-json · sha a1b2c3d"),
            "{run_out}"
        );
        assert!(
            run_out.contains(
                "p50 50.0ms · p95 65.0ms · mean 52.0ms · speedup 2.00x vs baseline (100.0ms)"
            ),
            "{run_out}"
        );
        assert!(run_out.contains("cli_status"), "{run_out}");
        assert!(run_out.contains("2.00x"), "{run_out}");
        assert!(run_out.contains("FAIL"), "{run_out}");

        let doc = PerfBenchDoc {
            history: vec![baseline.clone(), latest.clone()],
            latest: Some(latest),
            baseline: Some(baseline),
        };
        let hist_out = format_bench_history(&doc);
        assert!(
            hist_out.contains("bench history · 2 runs · latest p50 50.0ms (p95 65.0ms) · baseline 100.0ms · speedup 2.00x"),
            "{hist_out}"
        );
        assert!(hist_out.contains("1.00x"), "{hist_out}");
        assert!(hist_out.contains("2.00x"), "{hist_out}");
        assert!(hist_out.contains("Latest cases (after-json)"), "{hist_out}");

        let empty_hist = format_bench_history(&PerfBenchDoc {
            history: Vec::new(),
            latest: None,
            baseline: None,
        });
        assert!(
            empty_hist.contains("bench history: no benchmark runs recorded"),
            "{empty_hist}"
        );
    }
}

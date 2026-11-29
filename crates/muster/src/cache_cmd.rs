//! `muster cache`, `muster patcher`, and `muster bench`: headless CLI parity for the Cache Inspector,
//! agent-patcher Bridge, and Performance Benchmark harness (`muster_core::cache_analysis` and
//! `muster_core::patcher_bridge`).

use anyhow::{anyhow, bail, Result};
use clap::{Args, Subcommand};
use muster_core::cache_analysis::{
    self, CacheInspectorDoc, CacheSimDoc, CacheSimRequest, Pricing, SimPrefix,
};
use muster_core::cache_prices;
use muster_core::ctxversion::{self, ContextVersion};
use muster_core::patcher_bridge::{
    self, PatcherAgentSummary, PatcherAuditDoc, PatcherDiffDoc, PatcherOverviewDoc,
    PatcherPromptBlock, PatcherPromptsDoc, PatcherSnapshotsDoc, PerfBenchDoc, PerfBenchRun,
};
use muster_core::registry::Registry;
use muster_core::sanitize;
use muster_server::report;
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
        /// Price the session as this model (default: the model it reported); prices come from
        /// muster's one table (Anthropic and OpenAI models), never from a guess
        #[arg(long)]
        model: Option<String>,
    },
    /// Simulate the bust cost, steady-state savings, and break-even turn of a prefix token delta
    /// made at the start of the request (all of it written again)
    Simulate {
        /// Current cached prefix size in tokens
        #[arg(long)]
        prefix: u64,
        /// Signed token delta to apply to the prefix (e.g. -8000 or 4000)
        #[arg(long, allow_hyphen_values = true)]
        delta: i64,
        /// Number of future turns to project (at most 50)
        #[arg(long, default_value_t = 10)]
        turns: u32,
        /// The model whose prices to use (e.g. claude-sonnet-5, gpt-6.2-astra)
        #[arg(long)]
        model: String,
        /// Tokens of conversation after the prefix (written again with it)
        #[arg(long, default_value_t = 0)]
        conversation: u64,
        /// Price the rewrite at the long cache lifetime (Anthropic 1 hour) instead of the short
        #[arg(long)]
        long_ttl: bool,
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
        CacheCmd::Inspect { session, model } => inspect(reg, &session, model, json_out),
        CacheCmd::Simulate {
            prefix,
            delta,
            turns,
            model,
            conversation,
            long_ttl,
            label,
        } => simulate(
            SimArgs {
                prefix,
                delta,
                turns,
                model,
                conversation,
                long_ttl,
                label,
            },
            json_out,
        ),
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

/// `muster cache simulate`'s arguments.
struct SimArgs {
    prefix: u64,
    delta: i64,
    turns: u32,
    model: String,
    conversation: u64,
    long_ttl: bool,
    label: Option<String>,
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
    model_override: Option<String>,
    json_out: bool,
) -> Result<ExitCode> {
    let home = muster_core::paths::muster_home();
    let id = crate::sessions::resolve_session(&home, query)?;
    let Some(view) = report::session_context(reg, &home, &id) else {
        bail!("session {id} has no launch row in {}", home.display());
    };
    let agent = view["agent"].as_str().unwrap_or("unknown");
    let model = model_override.as_deref().or_else(|| {
        view["latest"]["model"]
            .as_str()
            .or_else(|| view["model"].as_str())
    });
    let disk_versions = ctxversion::load(&home, &id);
    let versions = merge_versions(&disk_versions, &view);
    let doc = cache_analysis::analyze_context_view(
        &id,
        agent,
        model,
        &view,
        &versions,
        &Pricing::of(model),
    );
    if json_out {
        print_json(&doc)?;
    } else {
        print!("{}", format_inspect(&doc));
    }
    Ok(ExitCode::SUCCESS)
}

fn simulate(a: SimArgs, json_out: bool) -> Result<ExitCode> {
    if a.turns == 0 {
        bail!("--turns must be at least 1");
    }
    let Some(row) = cache_prices::lookup(&a.model) else {
        let mut known: Vec<&str> = Vec::new();
        for r in cache_prices::TABLE {
            if !known.contains(&r.model) {
                known.push(r.model);
            }
        }
        bail!(
            "{} is not in muster's price table (it prices {}); the simulator never prices with another model's rates",
            sanitize::clean_trunc(&a.model, 64),
            known.join(", ")
        );
    };
    let prefix = SimPrefix {
        layers: vec![("prefix".to_string(), a.prefix)],
        conversation: a.conversation,
        deferred: 0,
        basis: format!(
            "{} tokens given with --prefix, {} with --conversation",
            a.prefix, a.conversation
        ),
    };
    let req = CacheSimRequest {
        delta_prefix_tokens: a.delta,
        turns_ahead: Some(a.turns),
        label: a.label,
        layer: None,
    };
    let doc = cache_analysis::simulate_manipulation(&prefix, row, Some(a.long_ttl), &req);
    if json_out {
        print_json(&doc)?;
    } else {
        print!("{}", format_simulate(&doc));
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

/// A count, or "not reported" (an agent's unreported count is never shown as 0).
fn opt_tokens(n: Option<u64>) -> String {
    n.map(fmt_tokens).unwrap_or_else(|| "not reported".into())
}

/// A table cell of a count: "-" when not reported.
fn opt_cell(n: Option<u64>) -> String {
    n.map(fmt_tokens).unwrap_or_else(|| "-".into())
}

/// A cost, "~" marking an estimate, or "not known" when a count or a price it needs is unknown.
fn opt_usd(v: Option<f64>, estimated: bool) -> String {
    match v {
        Some(v) => format!("{}{}", if estimated { "~" } else { "" }, fmt_usd(v)),
        None => "not known".into(),
    }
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
    let ratio = |r: Option<f64>| {
        r.map(fmt_ratio_pct)
            .unwrap_or_else(|| "not reported".into())
    };
    let _ = writeln!(
        o,
        "hit ratio: {} token-weighted ({} latest) · {} API call{}, {} with a reported cache read",
        ratio(s.hit_ratio),
        ratio(s.latest_hit_ratio),
        s.total_calls,
        if s.total_calls == 1 { "" } else { "s" },
        s.calls_with_reads
    );
    let _ = writeln!(
        o,
        "tokens:    {} cached read · {} cache write{}",
        opt_tokens(s.total_cache_read),
        opt_tokens(s.total_cache_write),
        s.total_cache_write_1h
            .map(|h| format!(" ({} of it with the 1-hour TTL)", fmt_tokens(h)))
            .unwrap_or_default()
    );
    let _ = writeln!(
        o,
        "events:    {} bust{} · {} TTL expir{} (TTL {}) · {} edit horizon{}",
        s.bust_count,
        if s.bust_count == 1 { "" } else { "s" },
        s.ttl_expiry_count,
        if s.ttl_expiry_count == 1 { "y" } else { "ies" },
        s.ttl_seconds
            .map(|t| format!("{t}s"))
            .unwrap_or_else(|| "not reported".into()),
        s.edit_horizon_count,
        if s.edit_horizon_count == 1 { "" } else { "s" }
    );
    let est = s.costs_estimated;
    let _ = writeln!(
        o,
        "cost:      {} read savings · {} write premium · {} net cache benefit · {} rewrite cost{}",
        opt_usd(s.read_savings_usd, est),
        opt_usd(s.write_premium_usd, est),
        opt_usd(s.net_benefit_usd, est),
        opt_usd(s.rewrite_cost_usd, est),
        if est { " (~ estimate)" } else { "" }
    );
    let p = &s.pricing;
    let _ = writeln!(
        o,
        "prices:    {}",
        match &p.priced_as {
            Some(m) => format!(
                "{} (read {}: {})",
                clean_cell(m, 48),
                p.accessed.as_deref().unwrap_or("-"),
                p.sources.join(", ")
            ),
            None => clean_cell(p.note.as_deref().unwrap_or("not priced"), 120),
        }
    );
    if s.deferred_tokens > 0 {
        let _ = writeln!(
            o,
            "prefix:    {} (and {} of deferred tools, no part of it)",
            fmt_tokens(s.prefix_tokens),
            fmt_tokens(s.deferred_tokens)
        );
    }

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
            "  {:>4} {:>4} {:<15} {:>8} {:>8} {:>8} {:>8} {:>6} {:>9} {:>9} LABEL",
            "SEQ", "TURN", "KIND", "TOTAL", "READ", "WRITE", "UNCACHED", "HIT%", "DELTA", "WRITE$"
        );
        for ev in &doc.events {
            let wcost = ev
                .write_cost_usd
                .map(|c| format!("{}{}", if ev.cost_estimated { "~" } else { "" }, fmt_usd(c)))
                .unwrap_or_else(|| "-".into());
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
                "  {:>4} {:>4} {:<15} {:>8} {:>8} {:>8} {:>8} {:>6} {:>9} {:>9} {}",
                ev.seq,
                ev.turn,
                clean_cell(&ev.kind, 15),
                fmt_tokens(ev.total_tokens),
                opt_cell(ev.cache_read),
                opt_cell(ev.cache_write),
                opt_cell(ev.uncached_input),
                ev.hit_ratio
                    .map(fmt_ratio_pct)
                    .unwrap_or_else(|| "-".into()),
                ev.delta_cached
                    .map(fmt_signed_tokens)
                    .unwrap_or_else(|| "-".into()),
                wcost,
                note
            );
        }
    }
    o
}

pub fn format_simulate(doc: &CacheSimDoc) -> String {
    let mut o = String::new();
    let _ = writeln!(
        o,
        "cache simulate · {} · prefix {} -> {} ({}) · change at the {} · priced as {}",
        clean_cell(&doc.label, 48),
        fmt_tokens(doc.current_prefix_tokens),
        fmt_tokens(doc.new_prefix_tokens),
        fmt_signed_tokens(doc.delta_prefix_tokens),
        match &doc.layer {
            Some(l) => format!("{} ({})", clean_cell(&doc.group, 12), clean_cell(l, 32)),
            None => clean_cell(&doc.group, 12),
        },
        clean_cell(&doc.priced_as, 48)
    );
    let _ = writeln!(
        o,
        "turn 1 reads {} from the cache and writes {} again ({} of conversation included)",
        fmt_tokens(doc.kept_cached_tokens),
        fmt_tokens(doc.rewritten_tokens),
        fmt_tokens(doc.conversation_tokens)
    );
    let est = if doc.estimated { " (estimate)" } else { "" };
    let _ = writeln!(
        o,
        "1-turn bust cost:           {}{est}",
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
    if !doc.assumptions.is_empty() {
        let _ = writeln!(o, "\nAssumptions");
        for a in &doc.assumptions {
            let _ = writeln!(o, "  - {}", sanitize::clean(a));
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
    use clap::Parser;
    use muster_core::cache_analysis::{
        CacheLayerBreakpoint, CacheSimTurn, CacheSummary, CacheTimelineEvent,
    };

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
            "muster",
            "cache",
            "simulate",
            "--prefix",
            "50000",
            "--delta",
            "-8000",
            "--turns",
            "12",
            "--model",
            "claude-sonnet-5",
            "--long-ttl",
            "--json",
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
                        model,
                        conversation,
                        long_ttl,
                        label,
                    },
            } => {
                assert_eq!((prefix, delta, turns), (50_000, -8_000, 12));
                assert_eq!(
                    (model.as_str(), conversation, long_ttl),
                    ("claude-sonnet-5", 0, true)
                );
                assert!(label.is_none());
            }
            _ => panic!("expected CacheCmd::Simulate"),
        }
        // the old guessed price is gone: a model names the prices
        assert!(TestCli::try_parse_from([
            "muster", "cache", "simulate", "--prefix", "1", "--delta", "-1", "--price", "15.0",
        ])
        .is_err());
    }

    /// The simulator prices from the one table and refuses a model it does not hold.
    #[test]
    fn simulate_refuses_a_model_the_price_table_does_not_hold() {
        let a = |model: &str| SimArgs {
            prefix: 50_000,
            delta: -8_000,
            turns: 5,
            model: model.into(),
            conversation: 0,
            long_ttl: false,
            label: None,
        };
        let err = simulate(a("glm-5.2"), true).unwrap_err().to_string();
        assert!(err.contains("not in muster's price table"), "{err}");
        assert!(err.contains("claude-sonnet-5"), "{err}");
        assert!(simulate(a("claude-sonnet-5"), true).is_ok());
    }

    fn summary() -> CacheSummary {
        CacheSummary {
            total_calls: 4,
            calls_with_reads: 3,
            calls_with_writes: 3,
            hit_ratio: Some(0.78),
            latest_hit_ratio: Some(0.91),
            total_cache_read: Some(120_000),
            total_cache_write: Some(28_000),
            total_cache_write_1h: Some(28_000),
            bust_count: 1,
            ttl_expiry_count: 1,
            edit_horizon_count: 1,
            read_savings_usd: Some(0.32),
            write_premium_usd: Some(0.06),
            net_benefit_usd: Some(0.26),
            rewrite_cost_usd: Some(0.08),
            costs_estimated: false,
            ttl_seconds: Some(3_600),
            prefix_tokens: 20_000,
            deferred_tokens: 6_900,
            pricing: muster_core::cache_prices::PriceInfo::of(Some("claude-sonnet-5")),
            definitions: vec![],
        }
    }

    #[test]
    fn formats_inspect_summary_breakpoints_and_timeline() {
        let doc = CacheInspectorDoc {
            session_id: "sess-123".into(),
            agent: "claude".into(),
            model: Some("claude-sonnet-5".into()),
            summary: summary(),
            breakpoints: vec![CacheLayerBreakpoint {
                id: "system_prompt".into(),
                label: "System prompt".into(),
                tokens: 14_000,
                share_pct: 42.5,
                mutable: true,
                status: "cached".into(),
                source: "measured".into(),
                in_prefix: true,
            }],
            events: vec![CacheTimelineEvent {
                seq: 2,
                turn: 2,
                ts_ms: Some(1_700_000_000_000),
                kind: "prefix_bust".into(),
                label: "Prefix Bust".into(),
                detail: "MCP server toggled".into(),
                total_tokens: 32_000,
                cache_read: Some(0),
                cache_write: Some(31_500),
                cache_write_1h: Some(31_500),
                uncached_input: Some(500),
                hit_ratio: Some(0.0),
                delta_cached: Some(-24_000),
                ttl_seconds: Some(3_600),
                version: Some(2),
                shifted_layers: vec!["mcp".into()],
                prefix_kept: None,
                write_cost_usd: Some(0.126),
                cost_estimated: false,
            }],
        };
        let out = format_inspect(&doc);
        assert!(out.contains("78.0% token-weighted (91.0% latest)"), "{out}");
        assert!(
            out.contains(
                "120.0k cached read · 28.0k cache write (28.0k of it with the 1-hour TTL)"
            ),
            "{out}"
        );
        assert!(out.contains("1 bust · 1 TTL expiry (TTL 3600s)"), "{out}");
        assert!(
            out.contains("$0.32 read savings · $0.06 write premium · $0.26 net cache benefit"),
            "{out}"
        );
        assert!(
            out.contains("prices:    claude-sonnet-5 (read 2026-11-29"),
            "{out}"
        );
        assert!(
            out.contains("6.9k of deferred tools, no part of it"),
            "{out}"
        );
        assert!(out.contains("System prompt"), "{out}");
        assert!(out.contains("Prefix Bust"), "{out}");
        assert!(out.contains("[v2]"), "{out}");
        assert!(out.contains("(shifted: mcp)"), "{out}");
    }

    /// What the agent did not report reads "not reported", and a cost that needs it "not known".
    #[test]
    fn formats_unreported_counts_and_unknown_costs_as_such() {
        let mut s = summary();
        s.total_cache_write = None;
        s.total_cache_write_1h = None;
        s.write_premium_usd = None;
        s.net_benefit_usd = None;
        s.ttl_seconds = None;
        s.pricing = muster_core::cache_prices::PriceInfo::of(Some("glm-5.2"));
        let doc = CacheInspectorDoc {
            session_id: "s".into(),
            agent: "agy".into(),
            model: Some("glm-5.2".into()),
            summary: s,
            breakpoints: vec![],
            events: vec![],
        };
        let out = format_inspect(&doc);
        assert!(
            out.contains("120.0k cached read · not reported cache write"),
            "{out}"
        );
        assert!(
            out.contains("not known write premium · not known net cache benefit"),
            "{out}"
        );
        assert!(out.contains("(TTL not reported)"), "{out}");
        assert!(out.contains("not in muster's price table"), "{out}");
    }

    #[test]
    fn formats_simulate_output_with_break_even_and_turns() {
        let doc = CacheSimDoc {
            label: "Drop 2 MCPs".into(),
            layer: Some("mcp_tools".into()),
            group: "tools".into(),
            current_prefix_tokens: 50_000,
            new_prefix_tokens: 42_000,
            delta_prefix_tokens: -8_000,
            conversation_tokens: 10_000,
            kept_cached_tokens: 0,
            rewritten_tokens: 52_000,
            priced_as: "claude-sonnet-5".into(),
            input_price_per_m: 2.0,
            read_price_per_m: 0.2,
            write_price_per_m: 2.5,
            write_ttl_seconds: 300,
            one_turn_bust_cost_usd: 0.118,
            per_turn_steady_savings_usd: 0.0016,
            break_even_turns: Some(75),
            net_savings_over_horizon_usd: -0.1036,
            turns: vec![CacheSimTurn {
                turn: 1,
                baseline_cost_usd: 0.012,
                modified_cost_usd: 0.13,
                cumulative_delta_usd: 0.118,
                cache_read: 0,
                cache_write: 52_000,
            }],
            assumptions: vec!["One API call per turn reads the whole prefix.".into()],
            estimated: false,
        };
        let out = format_simulate(&doc);
        assert!(
            out.contains("50.0k -> 42.0k (-8.0k) · change at the tools (mcp_tools)"),
            "{out}"
        );
        assert!(
            out.contains("turn 1 reads 0 from the cache and writes 52.0k again"),
            "{out}"
        );
        assert!(out.contains("1-turn bust cost:"), "{out}");
        assert!(out.contains("break-even turn:            turn 75"), "{out}");
        assert!(out.contains("Turn projection"), "{out}");
        assert!(
            out.contains("Assumptions\n  - One API call per turn"),
            "{out}"
        );
    }

    #[test]
    fn parses_patcher_prompts_with_limit() {
        let cli = TestCli::try_parse_from([
            "muster", "patcher", "prompts", "claude", "--limit", "5", "--json",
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
    fn merges_versions_with_at_point_turn_and_strips_prompt_file() {
        use muster_core::ctxversion::{Changes, PromptEdit};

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
            "muster",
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
            TestCli::try_parse_from(["muster", "patcher", "action", "claude", "apply"]).unwrap();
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
            "muster",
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
            "muster",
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
            TestCli::try_parse_from(["muster", "patcher", "diff", "codex", "core-rules"]).unwrap();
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
            TestCli::try_parse_from(["muster", "patcher", "audit", "claude", "--json"]).unwrap();
        assert!(audit_cli.json);
        match audit_cli.cmd {
            TestRoot::Patcher {
                action: PatcherCmd::Audit { agent },
            } => assert_eq!(agent, "claude"),
            _ => panic!("expected PatcherCmd::Audit"),
        }

        let snaps_cli =
            TestCli::try_parse_from(["muster", "patcher", "snapshots", "qwen", "--json"]).unwrap();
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
        let default_cli = TestCli::try_parse_from(["muster", "bench"]).unwrap();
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
            "muster",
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

        let hist_cli = TestCli::try_parse_from(["muster", "bench", "--history", "--json"]).unwrap();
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
        use muster_core::patcher_bridge::PatcherAuditIssue;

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
        use muster_core::patcher_bridge::PatcherSnapshotRow;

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
        use muster_core::patcher_bridge::PerfBenchCase;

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

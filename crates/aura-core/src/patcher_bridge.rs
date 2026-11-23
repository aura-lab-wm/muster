//! Bridge to the `agent-patcher` System-Prompt Workbench CLI.
//!
//! Parses live `agent-patcher status`, `agent-patcher prompts <agent> status`, and
//! `agent-patcher prompts <agent> list` outputs into typed documents and executes allowlisted
//! prompt-workbench actions directly via [`crate::proc`] (never through a shell).

use crate::patcher::{self, PatchState};
use crate::{paths, proc, sanitize};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

/// Agents supported by the `agent-patcher` prompt workbench.
pub const PATCHER_AGENTS: &[&str] = &["claude", "codex", "qwen", "kimi", "agy", "grok"];

/// Actions permitted through [`run_action`].
const ALLOWED_ACTIONS: &[&str] = &["toggle", "suppress", "enable", "apply", "depatch"];

const OVERVIEW_TIMEOUT: Duration = Duration::from_secs(4);
const PROMPTS_TIMEOUT: Duration = Duration::from_secs(8);
const MUTATE_BLOCK_TIMEOUT: Duration = Duration::from_secs(15);
const APPLY_DEPATCH_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_TARGET_LEN: usize = 128;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PatcherAgentSummary {
    pub agent: String,
    pub state: String,
    pub detail: String,
    pub drift: Option<String>,
    pub blocks_total: Option<u64>,
    pub blocks_active: Option<u64>,
    pub blocks_suppressed: Option<u64>,
    pub blocks_edited: Option<u64>,
    pub tokens_live: Option<u64>,
    pub tokens_stock: Option<u64>,
    pub tokens_saved: Option<i64>,
    pub saved_pct: Option<f64>,
    pub bytes_live: Option<u64>,
    pub bytes_cap: Option<u64>,
    pub cap_ok: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PatcherOverviewDoc {
    pub installed: bool,
    pub binary: Option<String>,
    pub error: Option<String>,
    pub agents: Vec<PatcherAgentSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PatcherPromptBlock {
    pub id: String,
    pub title: String,
    pub category: String,
    pub status: String,
    pub tokens: u64,
    pub delta_tokens: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PatcherPromptsDoc {
    pub agent: String,
    pub summary: Option<PatcherAgentSummary>,
    pub blocks: Vec<PatcherPromptBlock>,
    pub error: Option<String>,
}

/// Remove ANSI CSI (`ESC [ ... final`) and OSC (`ESC ] ... BEL/ST`) escape sequences before
/// passing text through [`sanitize::clean`].
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for ch in chars.by_ref() {
                    if ('@'..='~').contains(&ch) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(ch) = chars.next() {
                    if ch == '\u{7}' {
                        break;
                    }
                    if ch == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn clean_line(line: &str) -> String {
    sanitize::clean(&strip_ansi(line))
}

fn clean_multiline(text: &str) -> String {
    sanitize::mask_secrets(&sanitize::clean_text(&strip_ansi(text)))
}

/// Parse a parenthesized percentage such as `(-34.2%)`, `(- 0.0%)`, or `(+2.5%)` into `saved_pct`
/// where positive values represent tokens saved (a reduction) and negative values represent growth.
fn extract_saved_pct(line: &str) -> Option<f64> {
    let mut rest = line;
    while let Some(open) = rest.find('(') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(')') else {
            break;
        };
        let inside = &after_open[..close];
        if inside.contains('%') {
            let compact: String = inside.chars().filter(|c| !c.is_whitespace()).collect();
            if let Some(num) = compact.strip_suffix('%') {
                let parsed = if let Some(neg) = num.strip_prefix('-') {
                    neg.parse::<f64>().ok()
                } else if let Some(pos) = num.strip_prefix('+') {
                    pos.parse::<f64>().ok().map(|v| -v)
                } else {
                    num.parse::<f64>().ok()
                };
                if let Some(v) = parsed.filter(|v| v.is_finite()) {
                    return Some(if v == 0.0 { 0.0 } else { v });
                }
            }
        }
        rest = &after_open[close + 1..];
    }
    None
}

fn parse_u64_pair(v: &str) -> Option<(u64, u64)> {
    let (a, b) = v.split_once('/')?;
    Some((a.trim().parse::<u64>().ok()?, b.trim().parse::<u64>().ok()?))
}

/// Parse one line of `agent-patcher prompts <agent> status`, e.g.:
/// `claude blocks=1415 (active=1162 suppressed=52 edited=201) tokens=363569/552454 saved=188885 (-34.2%) bytes=1427383/250000 [ok]`
pub fn parse_prompt_status_line(line: &str) -> Option<PatcherAgentSummary> {
    let cleaned = clean_line(line);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut parts = trimmed.split_whitespace();
    let agent = parts.next()?;
    if agent.is_empty()
        || !agent
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }

    let mut blocks_total = None;
    let mut blocks_active = None;
    let mut blocks_suppressed = None;
    let mut blocks_edited = None;
    let mut tokens_live = None;
    let mut tokens_stock = None;
    let mut tokens_saved = None;
    let mut bytes_live = None;
    let mut bytes_cap = None;
    let mut cap_ok = None;

    for tok in parts {
        if tok.starts_with('[') && tok.ends_with(']') && tok.len() >= 2 {
            let tag = tok[1..tok.len() - 1].trim().to_ascii_lowercase();
            match tag.as_str() {
                "ok" => cap_ok = Some(true),
                "warn" | "over" | "exceeded" | "fail" | "error" => cap_ok = Some(false),
                _ => {}
            }
            continue;
        }
        let kv = tok.trim_matches(|c| matches!(c, '(' | ')' | ',' | ';'));
        if let Some((k, v)) = kv.split_once('=') {
            match k {
                "blocks" => blocks_total = v.parse::<u64>().ok(),
                "active" => blocks_active = v.parse::<u64>().ok(),
                "suppressed" => blocks_suppressed = v.parse::<u64>().ok(),
                "edited" => blocks_edited = v.parse::<u64>().ok(),
                "tokens" => {
                    if let Some((live, stock)) = parse_u64_pair(v) {
                        tokens_live = Some(live);
                        tokens_stock = Some(stock);
                    }
                }
                "saved" => tokens_saved = v.parse::<i64>().ok(),
                "bytes" => {
                    if let Some((live, cap)) = parse_u64_pair(v) {
                        bytes_live = Some(live);
                        bytes_cap = Some(cap);
                    }
                }
                _ => {}
            }
        }
    }

    let has_metrics = blocks_total.is_some()
        || blocks_active.is_some()
        || tokens_live.is_some()
        || tokens_saved.is_some()
        || bytes_live.is_some();
    if !has_metrics {
        return None;
    }

    let saved_pct = extract_saved_pct(trimmed);

    Some(PatcherAgentSummary {
        agent: agent.to_string(),
        state: "unknown".to_string(),
        detail: String::new(),
        drift: None,
        blocks_total,
        blocks_active,
        blocks_suppressed,
        blocks_edited,
        tokens_live,
        tokens_stock,
        tokens_saved,
        saved_pct,
        bytes_live,
        bytes_cap,
        cap_ok,
    })
}

fn parse_prompt_list_line(line: &str) -> Option<PatcherPromptBlock> {
    let cleaned = clean_line(line);
    let trimmed = cleaned.trim();
    let (status, rest) = if let Some(r) = trimmed.strip_prefix("[x]") {
        ("active", r)
    } else if let Some(r) = trimmed.strip_prefix("[ ]") {
        ("suppressed", r)
    } else {
        let r = trimmed.strip_prefix("[e]")?;
        ("edited", r)
    };

    let rest = rest.trim_start();
    let tok_end = rest.find(|c: char| !c.is_ascii_digit())?;
    if tok_end == 0 {
        return None;
    }
    let tokens = rest[..tok_end].parse::<u64>().ok()?;
    let after_num = rest[tok_end..].trim_start();
    let after_tok = after_num.strip_prefix("tok")?.trim_start();

    let after_open = after_tok.strip_prefix('(')?;
    let close = after_open.find(')')?;
    let delta_compact: String = after_open[..close]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let delta_tokens = delta_compact.parse::<i64>().ok()?;

    let tail = after_open[close + 1..].trim();
    if tail.is_empty() {
        return None;
    }

    let (category, id, title) = if let Some((left, title_raw)) = tail.split_once(" :: ") {
        let left = left.trim();
        let (cat, id) = split_category_and_id(left);
        (cat, id, title_raw.trim().to_string())
    } else {
        let (cat, id) = split_category_and_id(tail);
        (cat, id.clone(), id)
    };

    if id.is_empty() {
        return None;
    }

    Some(PatcherPromptBlock {
        id,
        title,
        category,
        status: status.to_string(),
        tokens,
        delta_tokens,
    })
}

/// Split `<category>   <id>` where `<id>` is always the final non-whitespace token.
fn split_category_and_id(left: &str) -> (String, String) {
    match left.rfind(char::is_whitespace) {
        Some(pos) => (
            left[..pos].trim().to_string(),
            left[pos..].trim().to_string(),
        ),
        None => (String::new(), left.trim().to_string()),
    }
}

/// Parse the stdout of `agent-patcher prompts <agent> list`.
pub fn parse_prompt_list(output: &str) -> Vec<PatcherPromptBlock> {
    output.lines().filter_map(parse_prompt_list_line).collect()
}

fn parse_first_prompt_status(output: &str) -> Option<PatcherAgentSummary> {
    output.lines().find_map(parse_prompt_status_line)
}

fn merge_summary(
    agent: &str,
    patch_state: Option<&PatchState>,
    prompt_summary: Option<PatcherAgentSummary>,
) -> Option<PatcherAgentSummary> {
    if patch_state.is_none() && prompt_summary.is_none() {
        return None;
    }
    let mut summary = prompt_summary.unwrap_or_else(|| PatcherAgentSummary {
        agent: agent.to_string(),
        state: "unknown".to_string(),
        detail: String::new(),
        drift: None,
        blocks_total: None,
        blocks_active: None,
        blocks_suppressed: None,
        blocks_edited: None,
        tokens_live: None,
        tokens_stock: None,
        tokens_saved: None,
        saved_pct: None,
        bytes_live: None,
        bytes_cap: None,
        cap_ok: None,
    });
    summary.agent = agent.to_string();
    // `agent-patcher status` is ALWAYS authoritative for `state` (`stock` vs `patched`),
    // `detail`, and `drift`; `prompts <agent> status` only supplies prompt-block metrics.
    if let Some(st) = patch_state {
        let auth_state = clean_line(&st.state).trim().to_ascii_lowercase();
        let state = if auth_state.is_empty() {
            st.state.clone()
        } else {
            auth_state
        };
        let detail = clean_line(&st.detail);
        summary.drift = st
            .drift
            .clone()
            .or_else(|| patcher::drift_of(&state, &detail));
        summary.state = state;
        summary.detail = detail;
    } else {
        // Without authoritative `agent-patcher status`, never claim patched/stock from prompt metrics.
        summary.state = "unknown".to_string();
    }
    Some(summary)
}

fn is_python_script(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("py"))
}

fn resolve_candidate_file(bin: &Path) -> Option<PathBuf> {
    if let Some(resolved) = paths::resolve_file(bin) {
        return Some(resolved);
    }
    #[cfg(windows)]
    {
        if bin.is_file() && is_python_script(bin) {
            return Some(bin.to_path_buf());
        }
        let py = bin.with_extension("py");
        if py.is_file() {
            return Some(py);
        }
    }
    None
}

#[cfg(windows)]
fn locate_windows_fallback() -> Option<PathBuf> {
    let base = paths::home()
        .join(".local")
        .join("bin")
        .join("agent-patcher");
    resolve_candidate_file(&base)
}

#[cfg(not(windows))]
fn locate_windows_fallback() -> Option<PathBuf> {
    None
}

fn resolve_command_prefix(bin: &Path) -> Option<(PathBuf, Vec<String>)> {
    let resolved = resolve_candidate_file(bin)?;
    let bin_str = resolved.to_string_lossy().into_owned();
    if cfg!(windows) && is_python_script(&resolved) {
        let python = paths::which("python")
            .or_else(|| paths::which("python3"))
            .or_else(|| paths::which("py"))?;
        return Some((
            resolved,
            vec![python.to_string_lossy().into_owned(), bin_str],
        ));
    }

    Some((resolved, vec![bin_str]))
}

/// Locate a usable `agent-patcher` executable (or `.cmd`/`.bat`/`.py` script on Windows).
/// Returns `None` when not installed or when the configured path does not exist, so callers fail
/// gracefully with `installed: false` without spawning failing subprocesses.
fn locate_patcher_cmd() -> Option<(PathBuf, Vec<String>)> {
    let candidate = patcher::locate().or_else(locate_windows_fallback)?;
    resolve_command_prefix(&candidate)
}

fn patcher_argv(prefix: &[String], extra: &[&str]) -> Vec<String> {
    let mut argv = Vec::with_capacity(prefix.len() + extra.len());
    argv.extend(prefix.iter().cloned());
    argv.extend(extra.iter().map(|s| (*s).to_string()));
    argv
}

fn parse_status_clean(stdout: &str, known: &[&str]) -> BTreeMap<String, PatchState> {
    patcher::parse_status(&strip_ansi(stdout), known)
}

fn format_proc_error(cmd_desc: &str, out: &proc::Output, timeout: Duration) -> String {
    if out.timed_out {
        return format!("{cmd_desc} timed out after {}s", timeout.as_secs());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let detail_src = if !stderr.trim().is_empty() {
        stderr.as_ref()
    } else {
        ""
    };
    let detail = if !detail_src.is_empty() {
        sanitize::mask_trunc(detail_src, 200)
    } else {
        sanitize::mask_trunc(&out.stdout_text(), 200)
    };
    if detail.is_empty() {
        format!("{cmd_desc} exited {:?}", out.code)
    } else {
        format!("{cmd_desc} exited {:?}: {detail}", out.code)
    }
}

fn validate_agent(agent: &str) -> Result<(), String> {
    if PATCHER_AGENTS.contains(&agent) {
        Ok(())
    } else {
        Err(format!(
            "unsupported agent '{}'; expected one of: {}",
            sanitize::clean_trunc(agent, 64),
            PATCHER_AGENTS.join(", ")
        ))
    }
}

fn validate_action(action: &str) -> Result<(), String> {
    if ALLOWED_ACTIONS.contains(&action) {
        Ok(())
    } else {
        Err(format!(
            "unsupported action '{}'; expected one of: {}",
            sanitize::clean_trunc(action, 64),
            ALLOWED_ACTIONS.join(", ")
        ))
    }
}

fn validate_target(target: &str) -> Result<(), String> {
    if target.is_empty() || target.trim().is_empty() {
        return Err("target must be non-empty".to_string());
    }
    if target.trim() != target {
        return Err("target must not have leading or trailing whitespace".to_string());
    }
    if target.len() > MAX_TARGET_LEN {
        return Err(format!(
            "target exceeds maximum length of {MAX_TARGET_LEN} chars"
        ));
    }
    if target.starts_with('-') {
        return Err("target must not start with '-'".to_string());
    }
    if target.contains("..") {
        return Err("target must not contain '..'".to_string());
    }
    if !target
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
    {
        return Err("target contains disallowed characters".to_string());
    }
    Ok(())
}

/// Read an overview of all `agent-patcher` agents by executing `agent-patcher status` and each
/// `agent-patcher prompts <agent> status` in parallel threads with tight 4s timeouts.
pub fn read_overview() -> PatcherOverviewDoc {
    let Some((bin, cmd_prefix)) = locate_patcher_cmd() else {
        return PatcherOverviewDoc {
            installed: false,
            binary: None,
            error: Some("agent-patcher not found".to_string()),
            agents: Vec::new(),
        };
    };
    let bin_str = bin.to_string_lossy().into_owned();

    let status_argv = patcher_argv(&cmd_prefix, &["status"]);
    let status_handle = thread::spawn(move || proc::run(&status_argv, OVERVIEW_TIMEOUT));

    let prompt_handles: Vec<(
        &'static str,
        thread::JoinHandle<std::io::Result<proc::Output>>,
    )> = PATCHER_AGENTS
        .iter()
        .map(|&agent| {
            let argv = patcher_argv(&cmd_prefix, &["prompts", agent, "status"]);
            let h = thread::spawn(move || proc::run(&argv, OVERVIEW_TIMEOUT));
            (agent, h)
        })
        .collect();

    let mut status_map: BTreeMap<String, PatchState> = BTreeMap::new();
    let mut error: Option<String> = None;

    match status_handle.join() {
        Ok(Ok(out)) if out.success() => {
            status_map = parse_status_clean(&out.stdout_text(), PATCHER_AGENTS);
        }
        Ok(Ok(out)) => {
            error = Some(format_proc_error(
                "agent-patcher status",
                &out,
                OVERVIEW_TIMEOUT,
            ));
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            for (_, handle) in prompt_handles {
                let _ = handle.join();
            }
            return PatcherOverviewDoc {
                installed: false,
                binary: None,
                error: Some("agent-patcher not found".to_string()),
                agents: Vec::new(),
            };
        }
        Ok(Err(e)) => {
            error = Some(sanitize::mask_trunc(&e.to_string(), 200));
        }
        Err(_) => {
            error = Some("agent-patcher status worker panicked".to_string());
        }
    }

    let mut prompt_map: BTreeMap<String, PatcherAgentSummary> = BTreeMap::new();
    for (agent, handle) in prompt_handles {
        if let Ok(Ok(out)) = handle.join() {
            if out.success() {
                if let Some(ps) = parse_first_prompt_status(&out.stdout_text()) {
                    prompt_map.insert(agent.to_string(), ps);
                }
            }
        }
    }

    let mut agents = Vec::with_capacity(PATCHER_AGENTS.len());
    for &agent in PATCHER_AGENTS {
        if let Some(summary) = merge_summary(agent, status_map.get(agent), prompt_map.remove(agent))
        {
            agents.push(summary);
        }
    }

    PatcherOverviewDoc {
        installed: true,
        binary: Some(bin_str),
        error,
        agents,
    }
}

/// Read the prompt-workbench summary and block inventory for a single allowlisted `agent`.
pub fn read_prompts(agent: &str) -> Result<PatcherPromptsDoc, String> {
    validate_agent(agent)?;

    let Some((_bin, cmd_prefix)) = locate_patcher_cmd() else {
        return Ok(PatcherPromptsDoc {
            agent: agent.to_string(),
            summary: None,
            blocks: Vec::new(),
            error: Some("agent-patcher not found".to_string()),
        });
    };

    let status_argv = patcher_argv(&cmd_prefix, &["status"]);
    let h_overall = thread::spawn(move || proc::run(&status_argv, OVERVIEW_TIMEOUT));

    let pstatus_argv = patcher_argv(&cmd_prefix, &["prompts", agent, "status"]);
    let h_pstatus = thread::spawn(move || proc::run(&pstatus_argv, PROMPTS_TIMEOUT));

    let plist_argv = patcher_argv(&cmd_prefix, &["prompts", agent, "list"]);
    let h_plist = thread::spawn(move || proc::run(&plist_argv, PROMPTS_TIMEOUT));

    let patch_state = match h_overall.join() {
        Ok(Ok(out)) if out.success() => {
            parse_status_clean(&out.stdout_text(), &[agent]).remove(agent)
        }
        _ => None,
    };

    let mut errors: Vec<String> = Vec::new();

    let prompt_summary = match h_pstatus.join() {
        Ok(Ok(out)) if out.success() => parse_first_prompt_status(&out.stdout_text()),
        Ok(Ok(out)) => {
            errors.push(format_proc_error(
                &format!("agent-patcher prompts {agent} status"),
                &out,
                PROMPTS_TIMEOUT,
            ));
            None
        }
        Ok(Err(e)) => {
            errors.push(sanitize::mask_trunc(&e.to_string(), 200));
            None
        }
        Err(_) => {
            errors.push("prompts status worker panicked".to_string());
            None
        }
    };

    let blocks = match h_plist.join() {
        Ok(Ok(out)) if out.success() => parse_prompt_list(&out.stdout_text()),
        Ok(Ok(out)) => {
            errors.push(format_proc_error(
                &format!("agent-patcher prompts {agent} list"),
                &out,
                PROMPTS_TIMEOUT,
            ));
            Vec::new()
        }
        Ok(Err(e)) => {
            errors.push(sanitize::mask_trunc(&e.to_string(), 200));
            Vec::new()
        }
        Err(_) => {
            errors.push("prompts list worker panicked".to_string());
            Vec::new()
        }
    };

    let summary = merge_summary(agent, patch_state.as_ref(), prompt_summary);
    let error = (!errors.is_empty()).then(|| errors.join("; "));

    Ok(PatcherPromptsDoc {
        agent: agent.to_string(),
        summary,
        blocks,
        error,
    })
}

/// Execute an allowlisted `agent-patcher prompts <agent> <action> [target]` command directly
/// without a shell, enforcing strict argument validation and bounded timeouts.
pub fn run_action(agent: &str, action: &str, target: Option<&str>) -> Result<String, String> {
    validate_agent(agent)?;
    validate_action(action)?;

    let needs_target = matches!(action, "toggle" | "suppress" | "enable");
    let validated_target = if needs_target {
        let t = target.ok_or_else(|| format!("action '{action}' requires a target"))?;
        validate_target(t)?;
        Some(t)
    } else {
        if let Some(t) = target {
            if !t.is_empty() {
                return Err(format!("action '{action}' does not accept a target"));
            }
        }
        None
    };

    let (_bin, cmd_prefix) =
        locate_patcher_cmd().ok_or_else(|| "agent-patcher not found".to_string())?;
    let mut argv = patcher_argv(&cmd_prefix, &["prompts", agent, action]);
    if let Some(t) = validated_target {
        argv.push(t.to_string());
    }

    let timeout = if needs_target {
        MUTATE_BLOCK_TIMEOUT
    } else {
        APPLY_DEPATCH_TIMEOUT
    };

    let cmd_desc = format!("agent-patcher prompts {agent} {action}");
    let out = proc::run(&argv, timeout).map_err(|e| {
        format!(
            "failed to run {cmd_desc}: {}",
            sanitize::mask_trunc(&e.to_string(), 200)
        )
    })?;

    if out.success() {
        Ok(clean_multiline(&out.stdout_text()).trim().to_string())
    } else {
        Err(format_proc_error(&cmd_desc, &out, timeout))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE_STATUS_LINE: &str = "claude blocks=1415 (active=1162 suppressed=52 edited=201) tokens=363569/552454 saved=188885 (-34.2%) bytes=1427383/250000 [ok]";
    const CODEX_STATUS_LINE: &str = "codex blocks=5 (active=5 suppressed=0 edited=0) tokens=170/170 saved=0 (-0.0%) bytes=666/128000 [ok]";

    const REAL_LIST_SAMPLE: &str = "\
[x] 28952 tok (-74444)  API & Integration   skill-model-migration-guide :: Skill: Model migration guide
[ ]     0 tok (-24721)  Security & Safety   agent-prompt-security-monitor-for-autonomous-agent-actions-second-part :: Agent Prompt: Security monitor for autonomous agent actions (second part)
[e]  8474 tok (-1641)   Autonomous Agent    skill-auto-mode-setup :: Skill: Auto mode setup
[e] 11268 tok (-   0)  General Behavior    skill-doctor-slash-command :: Skill: /doctor slash command
[x] 17710 tok (- 678)  General Behavior    skill-design-sync-storybook-source-shape :: Skill: /design-sync Storybook source shape
[x]   532 tok (+  120)  Grok:explore        explore_00_preamble :: Preamble & Identity
[x]   452 tok (-   0)  Grok:general-purpo  general-purpose_00_preamble :: Preamble & Identity
[x]   731 tok (-   0)  AGY User Rules      02_max_plan_compute_routing_session_wee :: ⛔ Max-plan compute routing — session + weekly bars, not tokens (HARD, GLOBAL)
";

    const REAL_STATUS_SAMPLE: &str = "\
claude patched 2.1.330 tweakcc 2.1.330, statusline toolkit.py + money row
codex stock 0.167.2 cxstatusline 0.167.2
qwen patched footer footer wired
kimi patched footer footer wired
agy stock footer footer missing
grok patched footer footer wired
meter  DOWN (run: agent-patcher meter start)
balance  Abliteration invalid
";

    #[test]
    fn parses_real_claude_prompt_status_line() {
        let s = parse_prompt_status_line(CLAUDE_STATUS_LINE).expect("should parse claude line");
        assert_eq!(s.agent, "claude");
        assert_eq!(s.blocks_total, Some(1415));
        assert_eq!(s.blocks_active, Some(1162));
        assert_eq!(s.blocks_suppressed, Some(52));
        assert_eq!(s.blocks_edited, Some(201));
        assert_eq!(s.tokens_live, Some(363569));
        assert_eq!(s.tokens_stock, Some(552454));
        assert_eq!(s.tokens_saved, Some(188885));
        assert_eq!(s.saved_pct, Some(34.2));
        assert_eq!(s.bytes_live, Some(1427383));
        assert_eq!(s.bytes_cap, Some(250000));
        assert_eq!(s.cap_ok, Some(true));
    }

    #[test]
    fn parses_prompt_status_variants_and_whitespace() {
        let codex = parse_prompt_status_line(CODEX_STATUS_LINE).expect("codex line");
        assert_eq!(codex.saved_pct, Some(0.0));
        assert!(!codex.saved_pct.unwrap().is_sign_negative());
        assert_eq!(codex.cap_ok, Some(true));

        let warn = parse_prompt_status_line(
            "  agy   blocks=23 ( active=20 suppressed=2 edited=1 )  tokens=6080/6000  saved=-80 (+ 1.3%)  bytes=25000/24000  [warn]  ",
        )
        .expect("warn line");
        assert_eq!(warn.agent, "agy");
        assert_eq!(warn.blocks_total, Some(23));
        assert_eq!(warn.blocks_active, Some(20));
        assert_eq!(warn.blocks_suppressed, Some(2));
        assert_eq!(warn.blocks_edited, Some(1));
        assert_eq!(warn.tokens_saved, Some(-80));
        assert_eq!(warn.saved_pct, Some(-1.3));
        assert_eq!(warn.cap_ok, Some(false));

        let over = parse_prompt_status_line(
            "\u{1b}[31mgrok\u{1b}[0m blocks=5 (active=5 suppressed=0 edited=0) tokens=1322/1322 saved=0 (-  0.0%) bytes=12000/10000 [over]",
        )
        .expect("over line");
        assert_eq!(over.agent, "grok");
        assert_eq!(over.cap_ok, Some(false));
        assert_eq!(over.saved_pct, Some(0.0));

        assert!(parse_prompt_status_line("").is_none());
        assert!(parse_prompt_status_line("error: unknown agent").is_none());
        assert!(parse_prompt_status_line("meter DOWN").is_none());
    }

    #[test]
    fn parses_real_prompt_list_including_padded_zero_delta() {
        let blocks = parse_prompt_list(REAL_LIST_SAMPLE);
        assert_eq!(blocks.len(), 8);

        assert_eq!(
            blocks[0],
            PatcherPromptBlock {
                id: "skill-model-migration-guide".into(),
                title: "Skill: Model migration guide".into(),
                category: "API & Integration".into(),
                status: "active".into(),
                tokens: 28952,
                delta_tokens: -74444,
            }
        );

        assert_eq!(blocks[1].status, "suppressed");
        assert_eq!(blocks[1].tokens, 0);
        assert_eq!(blocks[1].delta_tokens, -24721);
        assert_eq!(blocks[1].category, "Security & Safety");
        assert_eq!(
            blocks[1].id,
            "agent-prompt-security-monitor-for-autonomous-agent-actions-second-part"
        );

        assert_eq!(blocks[2].status, "edited");
        assert_eq!(blocks[2].tokens, 8474);
        assert_eq!(blocks[2].delta_tokens, -1641);
        assert_eq!(blocks[2].category, "Autonomous Agent");
        assert_eq!(blocks[2].id, "skill-auto-mode-setup");

        // (-   0) whitespace inside parens
        assert_eq!(blocks[3].status, "edited");
        assert_eq!(blocks[3].tokens, 11268);
        assert_eq!(blocks[3].delta_tokens, 0);
        assert_eq!(blocks[3].id, "skill-doctor-slash-command");

        // (- 678) whitespace inside parens
        assert_eq!(blocks[4].delta_tokens, -678);

        // (+  120) positive delta with whitespace + colon category
        assert_eq!(blocks[5].delta_tokens, 120);
        assert_eq!(blocks[5].category, "Grok:explore");
        assert_eq!(blocks[5].id, "explore_00_preamble");

        // Tight two-space gap between truncated category and id
        assert_eq!(blocks[6].category, "Grok:general-purpo");
        assert_eq!(blocks[6].id, "general-purpose_00_preamble");

        // Unicode in title preserved
        assert_eq!(blocks[7].category, "AGY User Rules");
        assert!(blocks[7].title.starts_with('⛔'));
    }

    #[test]
    fn prompt_list_ignores_noise_and_strips_control_chars() {
        let noisy = "\nheader line\n\u{1b}[32m[x]\u{1b}[0m 42 tok (-   0) Cat  my-block :: Hello\u{7}World\n[?] 10 tok (0) Bad bad-id :: Bad\n";
        let blocks = parse_prompt_list(noisy);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].id, "my-block");
        assert_eq!(blocks[0].title, "HelloWorld");
        assert!(!blocks[0].title.chars().any(|c| c.is_control()));
    }

    #[test]
    fn merges_patcher_status_and_prompt_metrics_with_drift() {
        let status_map = patcher::parse_status(REAL_STATUS_SAMPLE, PATCHER_AGENTS);
        assert_eq!(status_map.len(), 6);

        let claude_ps = parse_prompt_status_line(CLAUDE_STATUS_LINE);
        let merged_claude =
            merge_summary("claude", status_map.get("claude"), claude_ps).expect("claude summary");
        assert_eq!(merged_claude.state, "patched");
        assert!(merged_claude.detail.contains("tweakcc 2.1.330"));
        assert!(merged_claude.drift.is_none());
        assert_eq!(merged_claude.blocks_total, Some(1415));
        assert_eq!(merged_claude.tokens_saved, Some(188885));

        let merged_agy = merge_summary("agy", status_map.get("agy"), None).expect("agy summary");
        assert_eq!(merged_agy.state, "stock");
        assert_eq!(merged_agy.drift.as_deref(), Some("status says missing"));
    }

    #[test]
    fn agent_patcher_status_state_is_always_authoritative_over_prompt_summary() {
        // Even with ANSI color codes and Windows CRLF line endings, `codex stock` must win.
        let colored_crlf =
            "\u{1b}[33mcodex\u{1b}[0m \u{1b}[36mstock\u{1b}[0m 0.167.2 cxstatusline 0.167.2\r\n";
        let status_map = parse_status_clean(colored_crlf, PATCHER_AGENTS);
        let mut codex_ps =
            parse_prompt_status_line(CODEX_STATUS_LINE).expect("codex prompt status");
        codex_ps.state = "patched".to_string(); // simulate stale/conflicting state in prompt summary
        let merged =
            merge_summary("codex", status_map.get("codex"), Some(codex_ps)).expect("merged codex");
        assert_eq!(merged.state, "stock");
        assert_eq!(merged.detail, "0.167.2 cxstatusline 0.167.2");
        assert_eq!(merged.blocks_total, Some(5));

        // Without authoritative `agent-patcher status`, state stays "unknown".
        let mut no_status_ps =
            parse_prompt_status_line(CLAUDE_STATUS_LINE).expect("claude prompt status");
        no_status_ps.state = "patched".to_string();
        let merged_no_status = merge_summary("claude", None, Some(no_status_ps)).expect("merged");
        assert_eq!(merged_no_status.state, "unknown");
    }

    #[test]
    fn nonexistent_patcher_path_resolves_to_none_cleanly() {
        let missing = Path::new("/nonexistent-aura-test-dir/agent-patcher");
        assert!(resolve_command_prefix(missing).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_non_executable_plain_file_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let bin = dir.path().join("agent-patcher");
        std::fs::write(&bin, "#!/bin/sh\necho ok\n").expect("write stub");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o644)).expect("chmod 644");

        assert!(
            resolve_candidate_file(&bin).is_none(),
            "non-executable plain file must be rejected on Unix"
        );
        assert!(resolve_command_prefix(&bin).is_none());

        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("chmod 755");
        assert_eq!(resolve_candidate_file(&bin), Some(bin.clone()));
        let (resolved, prefix) = resolve_command_prefix(&bin).expect("executable file resolves");
        assert_eq!(resolved, bin);
        assert_eq!(prefix, vec![bin.to_string_lossy().into_owned()]);
    }

    #[test]
    fn rejects_invalid_agents_actions_and_flag_or_shell_injections() {
        // Invalid agents
        for bad_agent in [
            "",
            "unknown",
            "CLAUDE",
            "claude;id",
            "../claude",
            "-claude",
            "claude ",
        ] {
            assert!(
                read_prompts(bad_agent).is_err(),
                "read_prompts should reject {bad_agent:?}"
            );
            assert!(
                run_action(bad_agent, "apply", None).is_err(),
                "run_action should reject agent {bad_agent:?}"
            );
        }

        // Invalid actions
        for bad_action in [
            "",
            "patch",
            "exec",
            "shell",
            "apply --force",
            "-h",
            "TOGGLE",
        ] {
            assert!(
                run_action("claude", bad_action, None).is_err(),
                "run_action should reject action {bad_action:?}"
            );
        }

        // Missing target for target-requiring actions
        for action in ["toggle", "suppress", "enable"] {
            assert!(run_action("claude", action, None).is_err());
            assert!(run_action("claude", action, Some("")).is_err());
            assert!(run_action("claude", action, Some("   ")).is_err());
        }

        // Unexpected target for apply / depatch
        for action in ["apply", "depatch"] {
            assert!(run_action("claude", action, Some("skill-foo")).is_err());
            assert!(run_action("claude", action, Some("--force")).is_err());
        }

        // Flag injection, path traversal, shell metacharacters, control chars, length > 128
        let too_long = "a".repeat(129);
        let bad_targets: Vec<&str> = vec![
            "-rf",
            "--all",
            "--help",
            " --flag",
            "skill ",
            "../etc/passwd",
            "foo..bar",
            "id;rm -rf /",
            "id|cat /etc/passwd",
            "id$(whoami)",
            "id`whoami`",
            "id\nwhoami",
            "id\rwhoami",
            "id\x00null",
            "id'quote",
            "id\"quote",
            "id>out",
            "id<in",
            "id\\slash",
            "id:colon",
            "id*glob",
            "id?glob",
            "id$HOME",
            "id(sub)",
            "foo & calc",
            "foo bar",
            "API & Integration",
            "a-b_c.d/e & f",
            "café",
            too_long.as_str(),
        ];
        for bad in bad_targets {
            assert!(
                validate_target(bad).is_err(),
                "validate_target should reject {bad:?}"
            );
            assert!(
                run_action("claude", "suppress", Some(bad)).is_err(),
                "run_action should reject target {bad:?}"
            );
        }

        // Valid targets accepted by validator
        let exact_128 = "a".repeat(128);
        for good in [
            "skill-model-migration-guide",
            "02_headless_operation_process_safety",
            "foo/bar.baz",
            "a-b_c.d/e",
            exact_128.as_str(),
        ] {
            assert!(
                validate_target(good).is_ok(),
                "validate_target should accept {good:?}"
            );
        }
    }

    #[test]
    fn overview_doc_json_shape_matches_contract() {
        let doc = PatcherOverviewDoc {
            installed: true,
            binary: Some("/Users/test/.local/bin/agent-patcher".into()),
            error: None,
            agents: vec![PatcherAgentSummary {
                agent: "claude".into(),
                state: "patched".into(),
                detail: "2.1.330 tweakcc 2.1.330".into(),
                drift: None,
                blocks_total: Some(1415),
                blocks_active: Some(1162),
                blocks_suppressed: Some(52),
                blocks_edited: Some(201),
                tokens_live: Some(363569),
                tokens_stock: Some(552454),
                tokens_saved: Some(188885),
                saved_pct: Some(34.2),
                bytes_live: Some(1427383),
                bytes_cap: Some(250000),
                cap_ok: Some(true),
            }],
        };

        let val = serde_json::to_value(&doc).expect("serialize overview");
        assert_eq!(val["installed"], true);
        assert_eq!(val["binary"], "/Users/test/.local/bin/agent-patcher");
        assert!(val["error"].is_null());
        let agents = val["agents"].as_array().expect("agents array");
        assert_eq!(agents.len(), 1);
        let a = &agents[0];
        for key in [
            "agent",
            "state",
            "detail",
            "drift",
            "blocks_total",
            "blocks_active",
            "blocks_suppressed",
            "blocks_edited",
            "tokens_live",
            "tokens_stock",
            "tokens_saved",
            "saved_pct",
            "bytes_live",
            "bytes_cap",
            "cap_ok",
        ] {
            assert!(
                a.get(key).is_some(),
                "missing key {key} in PatcherAgentSummary JSON"
            );
        }
        assert_eq!(a["saved_pct"], 34.2);
        assert_eq!(a["cap_ok"], true);

        let roundtrip: PatcherOverviewDoc =
            serde_json::from_value(val).expect("deserialize overview");
        assert_eq!(roundtrip, doc);
    }

    #[test]
    fn live_read_overview_and_prompts_when_installed() {
        if patcher::locate().is_none() {
            return;
        }
        let overview = read_overview();
        assert!(
            overview.installed,
            "agent-patcher should be detected as installed"
        );
        assert!(overview.binary.is_some());
        assert!(
            overview.error.is_none(),
            "unexpected overview error: {:?}",
            overview.error
        );
        assert_eq!(overview.agents.len(), PATCHER_AGENTS.len());

        let claude = overview
            .agents
            .iter()
            .find(|a| a.agent == "claude")
            .expect("claude in overview");
        assert!(
            matches!(claude.state.as_str(), "patched" | "stock"),
            "unexpected claude state: {}",
            claude.state
        );
        assert!(claude.blocks_total.unwrap_or(0) > 0);
        assert!(claude.tokens_stock.unwrap_or(0) > 0);

        let prompts = read_prompts("claude").expect("read_prompts(claude)");
        assert_eq!(prompts.agent, "claude");
        assert!(
            prompts.error.is_none(),
            "unexpected prompts error: {:?}",
            prompts.error
        );
        let summary = prompts.summary.as_ref().expect("claude summary present");
        assert_eq!(summary.state, claude.state);
        assert!(
            !prompts.blocks.is_empty(),
            "claude should have parsed prompt blocks"
        );
        assert!(prompts
            .blocks
            .iter()
            .all(|b| !b.id.is_empty()
                && matches!(b.status.as_str(), "active" | "suppressed" | "edited")));

        eprintln!(
            "LIVE OVERVIEW: {} agents; claude state={} blocks={:?} tokens={:?}/{:?} saved={:?} ({:?}%) cap_ok={:?}; prompts.blocks={}",
            overview.agents.len(),
            claude.state,
            claude.blocks_total,
            claude.tokens_live,
            claude.tokens_stock,
            claude.tokens_saved,
            claude.saved_pct,
            claude.cap_ok,
            prompts.blocks.len(),
        );
    }
}

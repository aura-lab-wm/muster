//! Patch state, parsed from `agent-patcher status`. muster owns none of it.

use crate::{paths, proc, sanitize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchState {
    pub agent: String,
    /// First word after the agent name: `stock`, `patched`, ...
    pub state: String,
    pub detail: String,
    pub drift: Option<String>,
}

impl PatchState {
    pub fn to_json(&self) -> Value {
        json!({"state": self.state, "detail": self.detail, "drift": self.drift})
    }
}

#[derive(Debug, Clone, Default)]
pub struct PatchStatus {
    pub binary: Option<PathBuf>,
    pub by_agent: BTreeMap<String, PatchState>,
    pub error: Option<String>,
}

/// `$MUSTER_AGENT_PATCHER`, `agent-patcher` on `$PATH`, then `~/.local/bin/agent-patcher`.
pub fn locate() -> Option<PathBuf> {
    if let Some(p) = crate::env::var_os("MUSTER_AGENT_PATCHER").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    paths::which("agent-patcher").or_else(|| {
        let p = paths::home().join(".local/bin/agent-patcher");
        paths::is_executable(&p).then_some(p)
    })
}

fn token_after<'a>(detail: &'a str, key: &str) -> Option<&'a str> {
    let mut it = detail.split_whitespace();
    while let Some(t) = it.next() {
        if t == key {
            return it.next().map(|v| v.trim_matches(|c| c == ',' || c == ';'));
        }
    }
    None
}

/// What counts as drift: a state other than stock/patched, a warning word, or Claude's binary
/// version differing from its tweakcc record.
pub fn drift_of(state: &str, detail: &str) -> Option<String> {
    if !matches!(state, "stock" | "patched") {
        return Some(format!("state is {state}"));
    }
    let d = detail.to_lowercase();
    for w in [
        "drift",
        "stale",
        "mismatch",
        "missing",
        "unpatched",
        "not wired",
        "broken",
        "failed",
    ] {
        if d.contains(w) {
            return Some(format!("status says {w}"));
        }
    }
    if let (Some(bin), Some(rec)) = (token_after(detail, "binary"), token_after(detail, "record")) {
        if bin != rec {
            return Some(format!("binary {bin} differs from tweakcc record {rec}"));
        }
    }
    None
}

/// Parse the output of `agent-patcher status`. Lines for `meter` and `balance` are ignored.
pub fn parse_status(text: &str, known: &[&str]) -> BTreeMap<String, PatchState> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let line = sanitize::clean(line);
        let mut it = line.split_whitespace();
        let (Some(agent), Some(state)) = (it.next(), it.next()) else {
            continue;
        };
        if !known.contains(&agent) {
            continue;
        }
        let detail = it.collect::<Vec<_>>().join(" ");
        let drift = drift_of(state, &detail);
        out.insert(
            agent.to_string(),
            PatchState {
                agent: agent.into(),
                state: state.into(),
                detail,
                drift,
            },
        );
    }
    out
}

pub fn status(known: &[&str]) -> PatchStatus {
    let Some(bin) = locate() else {
        return PatchStatus {
            error: Some("agent-patcher not found".into()),
            ..Default::default()
        };
    };
    match proc::run(
        &[bin.to_string_lossy().into_owned(), "status".into()],
        Duration::from_secs(30),
    ) {
        Ok(o) if o.success() => PatchStatus {
            by_agent: parse_status(&o.stdout_text(), known),
            binary: Some(bin),
            error: None,
        },
        Ok(o) => PatchStatus {
            error: Some(format!(
                "agent-patcher status exited {:?}{}",
                o.code,
                if o.timed_out { " (timed out)" } else { "" }
            )),
            binary: Some(bin),
            ..Default::default()
        },
        Err(e) => PatchStatus {
            error: Some(sanitize::clean_trunc(&e.to_string(), 120)),
            binary: Some(bin),
            ..Default::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "claude stock 2.1.325 binary 2.1.325, tweakcc record 2.1.325, statusline toolkit.py + money row\ncodex patched 0.167.2 cxstatusline 0.167.2\nqwen patched footer footer wired\nmeter  ● :4104 ● :4110 · today $0.90 / cap n/a\nbalance  Abliteration x\n";
    const KNOWN: [&str; 4] = ["claude", "codex", "qwen", "kimi"];

    #[test]
    fn parses_agent_lines_and_skips_meter_and_balance() {
        let m = parse_status(SAMPLE, &KNOWN);
        assert_eq!(m.len(), 3);
        assert_eq!(m["claude"].state, "stock");
        assert_eq!(m["codex"].state, "patched");
        assert!(
            m["claude"].drift.is_none() && m["codex"].drift.is_none() && m["qwen"].drift.is_none()
        );
    }

    #[test]
    fn flags_drift() {
        let m = parse_status("claude stock 2.1.325 binary 2.1.326, tweakcc record 2.1.325\nkimi patched footer not wired\nqwen unpatched footer", &KNOWN);
        assert!(m["claude"].drift.as_ref().unwrap().contains("differs"));
        assert!(m["kimi"].drift.as_ref().unwrap().contains("not wired"));
        assert!(m["qwen"].drift.as_ref().unwrap().contains("state is"));
    }

    #[test]
    fn control_bytes_in_status_are_stripped() {
        let m = parse_status("codex patched \u{1b}]0;x\u{7}ok", &KNOWN);
        assert!(!m["codex"].detail.chars().any(|c| c.is_control()));
    }
}

//! The live output-token estimate while a model writes (contract C4).
//!
//! Agents report real usage late: Claude once per API call (at its end), Codex after each model
//! response, ACP agents once per prompt or never. Until a report arrives muster counts what it has
//! seen stream (reply text, thinking, tool input) and turns the bytes into an estimate. A real
//! report with output tokens replaces the estimate at once, so nothing is counted twice.
//!
//! ONE rule, two twins: this file and `web/src/state/tokest.ts`. Both test suites read the same
//! vectors, `tests/fixtures/tokest.json`, and must give its exact numbers. Integer arithmetic
//! only, so the twins cannot drift on rounding.

/// The tokenizer family a model belongs to: the bytes-per-token ratio differs by a factor of two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Current native Claude models (opus, sonnet, haiku, fable): 2.45 UTF-8 bytes per token.
    Claude,
    /// OpenAI models (gpt-*, o-series, codex-*): 4.30.
    OpenAi,
    /// Everything else: 4.00.
    Default,
}

impl Family {
    /// UTF-8 bytes per token, times 100. Measured 2026-11-16 on the operator's own transcripts:
    /// native Claude 2.44 on code (Write/Edit inputs) and 2.45 on prose; OpenAI 4.33 (Codex
    /// rollouts); other families the 4.0 rule of thumb.
    pub fn bytes_per_token_x100(self) -> u64 {
        match self {
            Family::Claude => 245,
            Family::OpenAi => 430,
            Family::Default => 400,
        }
    }

    /// The name the vectors file and the web twin use.
    pub fn name(self) -> &'static str {
        match self {
            Family::Claude => "claude",
            Family::OpenAi => "openai",
            Family::Default => "default",
        }
    }
}

/// The family of a reported model id (any `vendor/` prefix dropped), or of the agent when the
/// model is not known yet.
pub fn family_of(model: Option<&str>, agent: Option<&str>) -> Family {
    let m = model.unwrap_or("").trim().to_ascii_lowercase();
    let m = match m.rfind('/') {
        Some(i) => &m[i + 1..],
        None => m.as_str(),
    };
    if m.is_empty() {
        return match agent {
            Some("claude") => Family::Claude,
            Some("codex") => Family::OpenAi,
            _ => Family::Default,
        };
    }
    let claude = [
        "claude-opus",
        "claude-sonnet",
        "claude-haiku",
        "claude-fable",
    ]
    .iter()
    .any(|p| m.starts_with(p))
        || ["opus", "sonnet", "haiku", "fable"]
            .iter()
            .any(|a| m == *a || m.starts_with(&format!("{a}[")));
    if claude {
        return Family::Claude;
    }
    let b = m.as_bytes();
    if m.starts_with("gpt-")
        || m.starts_with("codex")
        || (b.len() > 1 && b[0] == b'o' && b[1].is_ascii_digit())
    {
        return Family::OpenAi;
    }
    Family::Default
}

/// The estimate for `bytes` of streamed UTF-8 (digits aside), rounded to the nearest token.
pub fn tokens(bytes: u64, fam: Family) -> u64 {
    let d = fam.bytes_per_token_x100();
    bytes.saturating_mul(100).saturating_add(d / 2) / d
}

/// Streamed text of one kind: ASCII digit runs count a token per 3 digits (both tokenizer
/// families split numbers that way, and a list of numbers is how people try a model out); every
/// other UTF-8 byte goes to the byte total. A run continues across chunks, so chunking never
/// changes the count.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Acc {
    /// UTF-8 bytes that are not ASCII digits.
    pub rest: u64,
    /// Tokens of digit runs (one per started group of 3).
    pub digits: u64,
    /// Length of the digit run the text ends in.
    pub run: u64,
}

impl Acc {
    pub fn feed(&mut self, text: &str) {
        for ch in text.chars() {
            if ch.is_ascii_digit() {
                if self.run.is_multiple_of(3) {
                    self.digits += 1;
                }
                self.run += 1;
            } else {
                self.run = 0;
                self.rest += ch.len_utf8() as u64;
            }
        }
    }

    pub fn tokens(&self, fam: Family) -> u64 {
        tokens(self.rest, fam) + self.digits
    }

    fn is_empty(&self) -> bool {
        self.rest == 0 && self.digits == 0
    }
}

/// The estimate for a whole text.
pub fn text_tokens(text: &str, fam: Family) -> u64 {
    let mut a = Acc::default();
    a.feed(text);
    a.tokens(fam)
}

/// What a stream chunk carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Thought,
    Tool,
}

/// Whether a usage report covers one API call (to be added to the turn's finished calls) or is
/// a snapshot of the whole turn (to replace). Only the Claude stream driver reports per call
/// (its `message_delta` usage); its turn total (the `result`) carries a cost or a context size,
/// which a per-call report never has.
pub fn report_is_per_call(
    per_call_driver: bool,
    cost_usd: Option<f64>,
    context_size: Option<u64>,
) -> bool {
    per_call_driver && cost_usd.is_none() && context_size.is_none()
}

/// Whether a session runs the Claude stream driver (it reports usage per API call), from its
/// `session_started` event: the agent, or the `claude_code_version` that driver's capabilities carry.
pub fn per_call_driver(agent: Option<&str>, capabilities: Option<&serde_json::Value>) -> bool {
    agent == Some("claude")
        || capabilities
            .and_then(|c| c.get("claude_code_version"))
            .is_some_and(|v| !v.is_null())
}

/// One turn's live count: the real output the agent reported, plus what streamed since.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveCount {
    /// Real output tokens covering everything that streamed up to the last report.
    pub base: u64,
    /// Real thinking tokens (part of `base`), as reported.
    pub base_thought: u64,
    /// The finished calls' output and thinking (per-call reporters).
    pub calls: u64,
    pub calls_thought: u64,
    /// What streamed since the last report: reply text, thinking, and tool input (a byte count
    /// only: the drivers report its size, not its text).
    pub text: Acc,
    pub thought: Acc,
    pub tool: u64,
    /// A real report with output tokens arrived in this turn.
    pub real: bool,
}

/// What to show: output (thinking included, as every agent counts it), thinking, and whether
/// any part of it is still an estimate (shown with "≈").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveView {
    pub out: u64,
    pub think: u64,
    pub estimated: bool,
    /// Thinking streamed since the last report (so `think` holds an estimate).
    pub think_estimated: bool,
}

impl LiveCount {
    /// Reply text or thinking that streamed (tool input given as text counts its bytes only).
    pub fn stream_text(&mut self, kind: Kind, text: &str) {
        match kind {
            Kind::Text => self.text.feed(text),
            Kind::Thought => self.thought.feed(text),
            Kind::Tool => self.tool += text.len() as u64,
        }
    }

    /// Tool input that streamed, as the drivers report it: its size.
    pub fn stream_tool(&mut self, bytes: u64) {
        self.tool += bytes;
    }

    /// A real usage report. It replaces the estimate only when it carries output tokens; its
    /// thinking tokens are read only then.
    pub fn usage(&mut self, output: Option<u64>, thought: Option<u64>, per_call: bool) {
        let Some(out) = output else {
            return;
        };
        if per_call {
            self.calls += out;
            self.base = self.calls;
            if let Some(t) = thought {
                self.calls_thought += t;
                self.base_thought = self.calls_thought;
            }
        } else {
            self.base = out;
            self.calls = out;
            if let Some(t) = thought {
                self.base_thought = t;
                self.calls_thought = t;
            }
        }
        self.text = Acc::default();
        self.thought = Acc::default();
        self.tool = 0;
        self.real = true;
    }

    pub fn view(&self, fam: Family) -> LiveView {
        let rest = self.text.rest + self.thought.rest + self.tool;
        let digits = self.text.digits + self.thought.digits;
        LiveView {
            out: self.base + tokens(rest, fam) + digits,
            think: self.base_thought + self.thought.tokens(fam),
            estimated: rest + digits > 0,
            think_estimated: !self.thought.is_empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn vectors() -> Value {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/tokest.json");
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    fn fam(name: &str) -> Family {
        match name {
            "claude" => Family::Claude,
            "openai" => Family::OpenAi,
            "default" => Family::Default,
            other => panic!("unknown family {other}"),
        }
    }

    #[test]
    fn the_ratio_table_is_the_one_in_the_vectors_file() {
        let v = vectors();
        for f in [Family::Claude, Family::OpenAi, Family::Default] {
            assert_eq!(
                v["utf8_bytes_per_token_x100"][f.name()].as_u64(),
                Some(f.bytes_per_token_x100())
            );
        }
    }

    #[test]
    fn families_match_the_vectors() {
        for c in vectors()["families"].as_array().unwrap() {
            let got = family_of(c["model"].as_str(), c["agent"].as_str());
            assert_eq!(got.name(), c["family"].as_str().unwrap(), "{c}");
        }
    }

    #[test]
    fn text_estimates_match_the_vectors() {
        for c in vectors()["texts"].as_array().unwrap() {
            let text = c["text"].as_str().unwrap();
            assert_eq!(text.len() as u64, c["bytes"].as_u64().unwrap(), "{c}");
            for (f, want) in c["tokens"].as_object().unwrap() {
                assert_eq!(
                    text_tokens(text, fam(f)),
                    want.as_u64().unwrap(),
                    "{f}: {text:?}"
                );
            }
        }
    }

    #[test]
    fn turns_match_the_vectors_step_by_step() {
        for t in vectors()["turns"].as_array().unwrap() {
            let f = fam(t["family"].as_str().unwrap());
            let per_call_driver = t["per_call_agent"].as_bool().unwrap();
            let mut c = LiveCount::default();
            for (i, s) in t["steps"].as_array().unwrap().iter().enumerate() {
                if let Some(st) = s.get("stream") {
                    let kind = match st[0].as_str().unwrap() {
                        "text" => Kind::Text,
                        "thought" => Kind::Thought,
                        "tool" => Kind::Tool,
                        k => panic!("kind {k}"),
                    };
                    c.stream_text(kind, st[1].as_str().unwrap());
                } else if let Some(u) = s.get("usage") {
                    let per = report_is_per_call(
                        per_call_driver,
                        u["cost_usd"].as_f64(),
                        u["context_size"].as_u64(),
                    );
                    c.usage(u["output"].as_u64(), u["thought"].as_u64(), per);
                } else if let Some(e) = s.get("expect") {
                    let v = c.view(f);
                    let name = t["name"].as_str().unwrap();
                    assert_eq!(v.out, e["out"].as_u64().unwrap(), "{name} step {i}");
                    assert_eq!(v.think, e["think"].as_u64().unwrap(), "{name} step {i}");
                    assert_eq!(
                        v.estimated,
                        e["estimated"].as_bool().unwrap(),
                        "{name} step {i}"
                    );
                    assert_eq!(
                        v.think_estimated,
                        e["think_estimated"].as_bool().unwrap(),
                        "{name} step {i}"
                    );
                }
            }
        }
    }

    #[test]
    fn only_the_claude_stream_driver_reports_per_call() {
        use serde_json::json;
        assert!(per_call_driver(Some("claude"), Some(&json!({}))));
        assert!(per_call_driver(
            Some("fake"),
            Some(&json!({"claude_code_version": "0.0.0-fake"}))
        ));
        assert!(!per_call_driver(Some("codex"), Some(&json!({"tools": 3}))));
        assert!(!per_call_driver(Some("grok"), None));
    }

    #[test]
    fn rounding_is_to_the_nearest_token_and_never_overflows() {
        assert_eq!(tokens(0, Family::Claude), 0);
        assert_eq!(tokens(1, Family::Claude), 0);
        assert_eq!(tokens(2, Family::Claude), 1);
        assert_eq!(tokens(u64::MAX, Family::Default), u64::MAX / 400);
    }
}

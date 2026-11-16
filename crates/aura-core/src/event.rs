//! The normalized event model: what every driver turns its agent's protocol into.
//!
//! On the wire an event is one JSON object: `session`, `t` (milliseconds since the session
//! started), `type` (the variant, snake_case) and the variant's fields. Every text field passes
//! [`Event::sanitized`] before it leaves a driver.

use crate::sanitize;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Agent,
    Thought,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Search,
    Run,
    Fetch,
    Think,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    Running,
    Ok,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decider {
    Policy,
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    Stream,
    Estimate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Auth,
    RateLimit,
    Cap,
    Offline,
    Protocol,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    Running,
    Done,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Diff {
    pub path: String,
    pub old: Option<String>,
    pub new: String,
    /// A unified diff, for agents (Codex) that report one instead of the two file texts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unified: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanEntry {
    pub text: String,
    pub status: PlanStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Body {
    SessionStarted {
        agent: String,
        build: String,
        route: Option<String>,
        model_reported: Option<String>,
        agent_session_id: Option<String>,
        capabilities: Value,
    },
    Chunk {
        role: Role,
        text: String,
    },
    MessageEnd {
        role: Role,
    },
    ToolCall {
        id: String,
        kind: ToolKind,
        title: String,
        status: ToolStatus,
        locations: Vec<String>,
    },
    ToolUpdate {
        id: String,
        status: ToolStatus,
        output_delta: Option<String>,
        diff: Option<Diff>,
    },
    Plan {
        entries: Vec<PlanEntry>,
    },
    Usage {
        input: Option<u64>,
        output: Option<u64>,
        thought: Option<u64>,
        cache_read: Option<u64>,
        cache_write: Option<u64>,
        context_used: Option<u64>,
        context_size: Option<u64>,
        cost_usd: Option<f64>,
        source: UsageSource,
    },
    RateLimit {
        window: String,
        used_pct: f64,
        resets_at: Option<u64>,
    },
    PermissionRequest {
        id: String,
        tool: String,
        title: String,
        options: Vec<PermKind>,
    },
    PermissionDecided {
        id: String,
        option: PermKind,
        by: Decider,
    },
    Compaction {
        before: Option<u64>,
        after: Option<u64>,
    },
    TurnEnd {
        stop_reason: String,
        duration_ms: u64,
    },
    Error {
        kind: ErrorKind,
        message: String,
        retryable: bool,
    },
    Exited {
        code: Option<i32>,
        signal: Option<i32>,
    },
    /// Not in the step-2 table: a non-fatal banner (a model mismatch, a launch warning).
    Notice {
        level: String,
        message: String,
    },
    /// The prompt a user sent, as the transcript shows it. Emitted by aura-server (never by a
    /// driver) when a prompt starts a turn (a queued prompt: when its turn really starts) and
    /// when a steer is accepted (`steer: true`). The text is sanitised and secret-masked.
    UserPrompt {
        text: String,
        #[serde(default)]
        steer: bool,
    },
    /// An agent payload aura has no mapping for. Emitted only under `--raw`; counted otherwise.
    Raw {
        payload: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub session: String,
    pub t: u64,
    /// The position in the session's one ordered stream (1, 2, ...), the same number the live
    /// log, the WebSocket and `events.jsonl` use. `0` = not numbered yet (a driver's event,
    /// before it passes the session's stream); omitted from the wire then.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub seq: u64,
    #[serde(flatten)]
    pub body: Body,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl Event {
    pub fn new(session: &str, t: u64, body: Body) -> Event {
        Event {
            session: session.to_string(),
            t,
            seq: 0,
            body,
        }
        .sanitized()
    }

    pub fn is_turn_end(&self) -> bool {
        matches!(self.body, Body::TurnEnd { .. })
    }

    pub fn to_line(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
    }

    /// Control and escape bytes stripped from every text field; banned ids redacted; secrets
    /// masked in every field that is a whole value (titles, diffs, plan entries, errors, notices,
    /// prompts, raw payloads). Streamed text (a chunk, a tool's output delta) keeps its newlines
    /// and tabs and is masked by [`EventMasker`], which sees the chunks in order: a credential
    /// can be split across two of them.
    pub fn sanitized(mut self) -> Event {
        let c = sanitize::clean;
        let t = sanitize::clean_text;
        match &mut self.body {
            Body::SessionStarted {
                agent,
                build,
                route,
                model_reported,
                agent_session_id,
                capabilities,
            } => {
                *agent = c(agent);
                *build = c(build);
                for s in [route, model_reported, agent_session_id]
                    .into_iter()
                    .flatten()
                {
                    *s = c(s);
                }
                *capabilities = sanitize::mask_value(&sanitize::clean_value(capabilities));
            }
            Body::Chunk { text, .. } => *text = t(text),
            Body::MessageEnd { .. } => {}
            Body::ToolCall {
                id,
                title,
                locations,
                ..
            } => {
                *id = c(id);
                *title = sanitize::mask_secrets(&c(title));
                locations.iter_mut().for_each(|l| *l = c(l));
            }
            Body::ToolUpdate {
                id,
                output_delta,
                diff,
                ..
            } => {
                *id = c(id);
                if let Some(o) = output_delta {
                    *o = t(o);
                }
                if let Some(d) = diff {
                    mask_diff(d);
                }
            }
            Body::Plan { entries } => entries
                .iter_mut()
                .for_each(|e| e.text = sanitize::mask_secrets(&c(&e.text))),
            Body::Usage { .. } => {}
            Body::RateLimit { window, .. } => *window = c(window),
            Body::PermissionRequest {
                id, tool, title, ..
            } => {
                *id = c(id);
                *tool = c(tool);
                *title = sanitize::mask_secrets(&c(title));
            }
            Body::PermissionDecided { id, .. } => *id = c(id),
            Body::Compaction { .. } => {}
            Body::TurnEnd { stop_reason, .. } => *stop_reason = c(stop_reason),
            Body::Error { message, .. } => *message = sanitize::mask_secrets(&c(message)),
            Body::Exited { .. } => {}
            Body::Notice { level, message } => {
                *level = c(level);
                *message = sanitize::mask_secrets(&c(message));
            }
            Body::UserPrompt { text, .. } => *text = sanitize::mask_secrets(&t(text)),
            Body::Raw { payload } => {
                *payload = sanitize::mask_value(&sanitize::clean_value(payload))
            }
        }
        self
    }
}

fn mask_diff(d: &mut Diff) {
    let (c, t) = (sanitize::clean, sanitize::clean_text);
    d.path = c(&d.path);
    if let Some(o) = &mut d.old {
        *o = sanitize::mask_secrets(&t(o));
    }
    d.new = sanitize::mask_secrets(&t(&d.new));
    if let Some(u) = &mut d.unified {
        *u = sanitize::mask_secrets(&t(u));
    }
}

/// Which stream of text a held fragment belongs to.
#[derive(Debug, Clone, PartialEq)]
enum Chan {
    Chunk(Role),
    Tool(String),
}

/// The one place streamed text is masked, before an event is delivered live or stored.
///
/// Agent chunks and a running tool's output arrive in pieces. Each piece is masked, except the
/// trailing fragment that could still turn into (or be the lead of) a credential: that waits for
/// the next piece of the same stream, or for any event that ends the stream (another kind of
/// event, a finished tool, the end of the session), and is then released masked. At most one
/// stream holds a fragment at a time, at most [`sanitize::HOLD_MAX`] bytes.
#[derive(Debug, Default)]
pub struct EventMasker {
    chan: Option<Chan>,
    hold: sanitize::TextHold,
    session: String,
    t: u64,
    tool_status: Option<ToolStatus>,
}

impl EventMasker {
    pub fn new() -> EventMasker {
        EventMasker::default()
    }

    /// Bytes of text held back right now.
    pub fn held_bytes(&self) -> usize {
        self.hold.len()
    }

    /// Whether text is held back.
    pub fn is_holding(&self) -> bool {
        self.chan.is_some() && !self.hold.is_empty()
    }

    /// The stream went quiet: release the held fragment when it is one ordinary word (see
    /// [`sanitize::TextHold::is_plain_word`]). Anything that could still be part of a credential
    /// stays held until more text or a boundary event arrives.
    pub fn flush_idle(&mut self) -> Option<Event> {
        if self.hold.is_plain_word() {
            self.flush()
        } else {
            None
        }
    }

    /// The held fragment as an event (masked), if there is one.
    pub fn flush(&mut self) -> Option<Event> {
        let chan = self.chan.take()?;
        let text = self.hold.flush();
        if text.is_empty() {
            return None;
        }
        let body = match chan {
            Chan::Chunk(role) => Body::Chunk { role, text },
            Chan::Tool(id) => Body::ToolUpdate {
                id,
                status: self.tool_status.unwrap_or(ToolStatus::Running),
                output_delta: Some(text),
                diff: None,
            },
        };
        Some(Event {
            session: self.session.clone(),
            t: self.t,
            seq: 0,
            body,
        })
    }

    /// Mask one event; returns the events to deliver now, in order (a released fragment first).
    pub fn push(&mut self, mut e: Event) -> Vec<Event> {
        let mut out = Vec::new();
        let key = match &e.body {
            Body::Chunk { role, .. } => Some(Chan::Chunk(*role)),
            Body::ToolUpdate {
                id,
                output_delta: Some(_),
                ..
            } => Some(Chan::Tool(id.clone())),
            _ => None,
        };
        let Some(key) = key else {
            // Usage, a notice and the like do not interrupt the text around them.
            let passive = matches!(
                e.body,
                Body::Usage { .. }
                    | Body::RateLimit { .. }
                    | Body::Plan { .. }
                    | Body::Compaction { .. }
                    | Body::SessionStarted { .. }
                    | Body::Notice { .. }
            );
            if !passive {
                out.extend(self.flush());
            }
            out.push(e);
            return out;
        };
        if self.chan.as_ref() != Some(&key) {
            out.extend(self.flush());
            self.chan = Some(key);
        }
        self.session.clone_from(&e.session);
        self.t = e.t;
        match &mut e.body {
            Body::Chunk { text, .. } => {
                *text = self.hold.push(text);
                if text.is_empty() {
                    return out;
                }
            }
            Body::ToolUpdate {
                status,
                output_delta,
                diff,
                ..
            } => {
                self.tool_status = Some(*status);
                if let Some(d) = diff {
                    mask_diff(d);
                }
                let o = output_delta.take().unwrap_or_default();
                let mut text = self.hold.push(&o);
                // A finished tool has no more output coming: nothing is held back.
                if matches!(status, ToolStatus::Ok | ToolStatus::Failed) {
                    text.push_str(&self.hold.flush());
                    self.chan = None;
                }
                *output_delta = (!text.is_empty()).then_some(text);
            }
            _ => {}
        }
        out.push(e);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_shape_is_flat_and_tagged() {
        let e = Event::new(
            "s1",
            42,
            Body::Chunk {
                role: Role::Agent,
                text: "hi".into(),
            },
        );
        let v: Value = serde_json::from_str(&e.to_line()).unwrap();
        assert_eq!(
            v,
            json!({"session": "s1", "t": 42, "type": "chunk", "role": "agent", "text": "hi"})
        );
        let back: Event = serde_json::from_str(&e.to_line()).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn every_variant_round_trips() {
        let bodies = vec![
            Body::SessionStarted {
                agent: "a".into(),
                build: "b".into(),
                route: None,
                model_reported: Some("m".into()),
                agent_session_id: None,
                capabilities: json!({"x": 1}),
            },
            Body::MessageEnd {
                role: Role::Thought,
            },
            Body::ToolCall {
                id: "1".into(),
                kind: ToolKind::Run,
                title: "ls".into(),
                status: ToolStatus::Pending,
                locations: vec!["/a".into()],
            },
            Body::ToolUpdate {
                id: "1".into(),
                status: ToolStatus::Ok,
                output_delta: Some("o".into()),
                diff: Some(Diff {
                    path: "/a".into(),
                    old: None,
                    new: "n".into(),
                    unified: Some("@@".into()),
                }),
            },
            Body::Plan {
                entries: vec![PlanEntry {
                    text: "t".into(),
                    status: PlanStatus::Running,
                }],
            },
            Body::Usage {
                input: Some(1),
                output: Some(2),
                thought: None,
                cache_read: Some(3),
                cache_write: None,
                context_used: Some(4),
                context_size: Some(5),
                cost_usd: Some(0.5),
                source: UsageSource::Stream,
            },
            Body::RateLimit {
                window: "week".into(),
                used_pct: 98.0,
                resets_at: Some(9),
            },
            Body::PermissionRequest {
                id: "p".into(),
                tool: "bash".into(),
                title: "ls".into(),
                options: vec![PermKind::AllowOnce, PermKind::RejectAlways],
            },
            Body::PermissionDecided {
                id: "p".into(),
                option: PermKind::AllowOnce,
                by: Decider::Policy,
            },
            Body::Compaction {
                before: Some(10),
                after: None,
            },
            Body::TurnEnd {
                stop_reason: "end_turn".into(),
                duration_ms: 5,
            },
            Body::Error {
                kind: ErrorKind::RateLimit,
                message: "m".into(),
                retryable: true,
            },
            Body::Exited {
                code: Some(0),
                signal: None,
            },
            Body::Notice {
                level: "warn".into(),
                message: "m".into(),
            },
            Body::UserPrompt {
                text: "do it".into(),
                steer: true,
            },
            Body::Raw {
                payload: json!({"a": [1]}),
            },
        ];
        for b in bodies {
            let e = Event::new("s", 1, b);
            let back: Event = serde_json::from_str(&e.to_line()).unwrap();
            assert_eq!(back, e, "{}", e.to_line());
        }
    }

    #[test]
    fn text_is_sanitized_but_keeps_newlines_in_streams_only() {
        let e = Event::new(
            "s",
            0,
            Body::Chunk {
                role: Role::Agent,
                text: "a\nb\u{1b}]52;c;x\u{7}\tc\u{202E}".into(),
            },
        );
        let Body::Chunk { text, .. } = &e.body else {
            unreachable!()
        };
        assert_eq!(text, "a\nb]52;c;x\tc");
        let e = Event::new(
            "s",
            0,
            Body::ToolCall {
                id: "i\n".into(),
                kind: ToolKind::Other,
                title: "t\u{1b}[31m\nx".into(),
                status: ToolStatus::Pending,
                locations: vec![],
            },
        );
        let Body::ToolCall { id, title, .. } = &e.body else {
            unreachable!()
        };
        assert_eq!((id.as_str(), title.as_str()), ("i ", "t[31m x"));
    }

    #[test]
    fn credential_shaped_tokens_in_agent_errors_notices_and_raw_payloads_are_masked() {
        let key = "sk-or-v1-0123456789abcdef0123456789abcdef";
        let msg = format!("401 from upstream: Authorization: Bearer {key}");
        for body in [
            Body::Error {
                kind: ErrorKind::Auth,
                message: msg.clone(),
                retryable: false,
            },
            Body::Notice {
                level: "warn".into(),
                message: msg.clone(),
            },
            Body::Raw {
                payload: json!({"error": {"message": msg.clone()}}),
            },
        ] {
            let line = Event::new("s", 0, body).to_line();
            assert!(!line.contains("0123456789abcdef"), "{line}");
            assert!(
                line.contains("[redacted]") && line.contains("401 from upstream"),
                "{line}"
            );
        }
    }

    #[test]
    fn a_banned_model_name_never_survives() {
        let b = crate::denylist::BANNED_FAMILY;
        let e = Event::new(
            "s",
            0,
            Body::SessionStarted {
                agent: "a".into(),
                build: "b".into(),
                route: Some(format!("x-{b}-y")),
                model_reported: Some(format!("{b}-v9")),
                agent_session_id: None,
                capabilities: json!({"m": format!("{b}-z")}),
            },
        );
        assert!(!crate::denylist::is_banned(&e.to_line()));
    }

    #[test]
    fn a_user_prompt_is_cleaned_and_masked() {
        let e = Event::new(
            "s",
            1,
            Body::UserPrompt {
                text: "use sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789 \u{1b}[31mnow\nline2"
                    .into(),
                steer: false,
            },
        );
        let Body::UserPrompt { text, steer } = &e.body else {
            panic!()
        };
        assert!(
            !text.contains("abcdefghijklmnop") && !text.contains('\u{1b}'),
            "{text}"
        );
        assert!(text.contains("line2") && !steer);
        let v: Value = serde_json::from_str(&e.to_line()).unwrap();
        assert_eq!(v["type"], "user_prompt");
    }

    fn chunk(text: &str) -> Event {
        Event::new(
            "s",
            1,
            Body::Chunk {
                role: Role::Agent,
                text: text.into(),
            },
        )
    }

    fn tool_out(id: &str, status: ToolStatus, text: &str) -> Event {
        Event::new(
            "s",
            1,
            Body::ToolUpdate {
                id: id.into(),
                status,
                output_delta: Some(text.into()),
                diff: None,
            },
        )
    }

    /// Every text the masker delivers for events of one kind, joined.
    fn texts(evs: &[Event]) -> String {
        evs.iter()
            .filter_map(|e| match &e.body {
                Body::Chunk { text, .. } => Some(text.clone()),
                Body::ToolUpdate { output_delta, .. } => output_delta.clone(),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn titles_and_diffs_are_masked_by_the_event_itself() {
        let t = Event::new(
            "s",
            1,
            Body::ToolCall {
                id: "1".into(),
                kind: ToolKind::Run,
                title: "curl -H 'Authorization: Bearer abcdefghijklmnopqrstuv' x".into(),
                status: ToolStatus::Running,
                locations: vec![],
            },
        );
        assert!(!t.to_line().contains("abcdefghijkl"));
        let d = Event::new(
            "s",
            1,
            Body::ToolUpdate {
                id: "1".into(),
                status: ToolStatus::Ok,
                output_delta: None,
                diff: Some(Diff {
                    path: "a.env".into(),
                    old: Some("password=oldhunter2".into()),
                    new: "password=hunter2\nAKIAIOSFODNN7EXAMPLE".into(),
                    unified: Some("+password=hunter2".into()),
                }),
            },
        );
        let line = d.to_line();
        assert!(
            !line.contains("hunter2") && !line.contains("AKIAIOSFODNN7EXAMPLE"),
            "{line}"
        );
    }

    #[test]
    fn the_masker_holds_a_split_credential_across_chunks_and_releases_it_masked() {
        let mut m = EventMasker::new();
        let mut out = Vec::new();
        for p in ["Sure, reading .env: pass", "word=hun", "ter2\nnext line"] {
            out.extend(m.push(chunk(p)));
        }
        // the turn ends: the held fragment is released before the boundary event
        out.extend(m.push(Event::new("s", 9, Body::MessageEnd { role: Role::Agent })));
        let all = texts(&out);
        assert!(!all.contains("hunter2") && !all.contains("hun"), "{all}");
        assert!(
            all.contains("password=[redacted]") && all.contains("next line"),
            "{all}"
        );
        assert!(matches!(out.last().unwrap().body, Body::MessageEnd { .. }));
        assert_eq!(m.held_bytes(), 0);
    }

    #[test]
    fn tool_output_split_across_updates_is_masked_and_a_finished_tool_holds_nothing() {
        let mut m = EventMasker::new();
        let mut out = Vec::new();
        out.extend(m.push(tool_out("t1", ToolStatus::Running, "export PASS")));
        out.extend(m.push(tool_out("t1", ToolStatus::Running, "WORD=hunter")));
        out.extend(m.push(tool_out("t1", ToolStatus::Running, "2 ok\npassword=h")));
        out.extend(m.push(tool_out("t1", ToolStatus::Ok, "unter2")));
        let all = texts(&out);
        assert!(!all.contains("hunter2") && !all.contains("hunter"), "{all}");
        assert!(!all.contains("=h\n") && !all.ends_with("=h"), "{all}");
        assert_eq!(m.held_bytes(), 0, "a finished tool left text held");
        assert!(matches!(
            out.last().unwrap().body,
            Body::ToolUpdate {
                status: ToolStatus::Ok,
                ..
            }
        ));
    }

    #[test]
    fn a_different_stream_releases_what_the_first_held() {
        let mut m = EventMasker::new();
        let mut out = m.push(chunk("see sk-ant-api03-abcdefghijklmn"));
        out.extend(m.push(tool_out("t", ToolStatus::Running, "out")));
        let all = texts(&out);
        assert!(!all.contains("abcdefghijklmn"), "{all}");
        assert!(all.contains("[redacted]"), "{all}");
    }

    #[test]
    fn session_start_capabilities_are_masked_by_the_event_stream_itself() {
        let mut m = EventMasker::new();
        let ev = Event::new(
            "s1",
            0,
            Body::SessionStarted {
                agent: "a".into(),
                build: "b".into(),
                route: None,
                model_reported: None,
                agent_session_id: None,
                capabilities: json!({"agentCapabilities": {"_meta": {"refreshToken": "FAKE-RT-1"}}}),
            },
        );
        let out: String = m
            .push(ev)
            .iter()
            .map(|e| serde_json::to_string(e).unwrap())
            .collect();
        assert!(!out.contains("FAKE-RT-1"), "{out}");
        assert!(out.contains("agentCapabilities"), "{out}");
    }
}

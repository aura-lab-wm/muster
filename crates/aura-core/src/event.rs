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
    #[serde(flatten)]
    pub body: Body,
}

impl Event {
    pub fn new(session: &str, t: u64, body: Body) -> Event {
        Event {
            session: session.to_string(),
            t,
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

    /// Control and escape bytes stripped from every text field; banned ids redacted.
    /// Streamed text keeps its newlines and tabs; one-line fields lose them.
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
                *capabilities = sanitize::clean_value(capabilities);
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
                *title = c(title);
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
                    d.path = c(&d.path);
                    if let Some(o) = &mut d.old {
                        *o = t(o);
                    }
                    d.new = t(&d.new);
                    if let Some(u) = &mut d.unified {
                        *u = t(u);
                    }
                }
            }
            Body::Plan { entries } => entries.iter_mut().for_each(|e| e.text = c(&e.text)),
            Body::Usage { .. } => {}
            Body::RateLimit { window, .. } => *window = c(window),
            Body::PermissionRequest {
                id, tool, title, ..
            } => {
                *id = c(id);
                *tool = c(tool);
                *title = c(title);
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
}

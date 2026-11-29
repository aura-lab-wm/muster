//! Start-up timing marks, for measuring the time from a session's start or a prompt to the agent's
//! first token. Off unless `MUSTER_TIMING` is set (to anything but `0` or empty); then each mark is
//! one stderr line `muster-timing <unix ms> <session> <phase>`. A mark names a phase and, for an
//! agent frame or a write, the frame's kind (a method name or a stream-json type); it never carries
//! a payload, a prompt or anything the agent wrote.

use muster_core::rpc::Frame;
use serde_json::Value;
use std::sync::OnceLock;

/// The most distinct frame kinds one session marks (the first of each kind is marked).
pub const MAX_KINDS: usize = 256;

/// Whether marks are written (read once per process).
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        muster_core::env::var("MUSTER_TIMING")
            .map(|v| !v.trim().is_empty() && v.trim() != "0")
            .unwrap_or(false)
    })
}

/// Write one mark (when enabled).
pub fn mark(session: &str, phase: &str) {
    if !enabled() {
        return;
    }
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    eprintln!(
        "muster-timing {ms:.1} {} {}",
        muster_core::sanitize::clean_trunc(session, 64),
        muster_core::sanitize::clean_trunc(phase, 80)
    );
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// A short name for what kind of frame an agent wrote: the JSON-RPC method (with the ACP update's
/// kind), `response`, or Claude's `type[/subtype]` (with a stream event's type and delta type).
pub fn frame_kind(f: &Frame) -> String {
    match f {
        Frame::Response { .. } => "response".into(),
        Frame::Request { method, .. } => format!("request:{method}"),
        Frame::Notification { method, params } => {
            match params
                .pointer("/update/sessionUpdate")
                .and_then(Value::as_str)
            {
                Some(u) => format!("{method}:{u}"),
                None => method.clone(),
            }
        }
        Frame::Other(v) => {
            let t = s(v, "type").unwrap_or("?");
            match t {
                "stream_event" => {
                    let e = v.get("event").unwrap_or(&Value::Null);
                    let et = s(e, "type").unwrap_or("?");
                    match e.pointer("/delta/type").and_then(Value::as_str) {
                        Some(d) => format!("stream_event:{et}:{d}"),
                        None => format!("stream_event:{et}"),
                    }
                }
                _ => match s(v, "subtype") {
                    Some(st) => format!("{t}/{st}"),
                    None => t.to_string(),
                },
            }
        }
    }
}

/// A short name for a line muster writes to the agent: its JSON-RPC method, `response`, or its
/// stream-json `type` (with a control request's subtype).
pub fn write_kind(line: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
        return "line".into();
    };
    if let Some(m) = s(&v, "method") {
        return m.to_string();
    }
    if v.get("id").is_some() && (v.get("result").is_some() || v.get("error").is_some()) {
        return "response".into();
    }
    let t = s(&v, "type").unwrap_or("?");
    match v.pointer("/request/subtype").and_then(Value::as_str) {
        Some(st) => format!("{t}/{st}"),
        None => t.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn kinds_name_the_frame_never_its_content() {
        let f = Frame::Other(
            json!({"type": "stream_event", "event": {"type": "content_block_delta",
            "delta": {"type": "text_delta", "text": "SECRET-TEXT"}}}),
        );
        assert_eq!(
            frame_kind(&f),
            "stream_event:content_block_delta:text_delta"
        );
        let f = Frame::Notification {
            method: "session/update".into(),
            params: json!({"update": {"sessionUpdate": "agent_message_chunk", "content": {"text": "x"}}}),
        };
        assert_eq!(frame_kind(&f), "session/update:agent_message_chunk");
        let f = Frame::Other(json!({"type": "system", "subtype": "init", "model": "m"}));
        assert_eq!(frame_kind(&f), "system/init");
        assert_eq!(
            write_kind(r#"{"type":"user","message":{"role":"user","content":"SECRET"}}"#),
            "user"
        );
        assert_eq!(
            write_kind(
                r#"{"type":"control_request","request_id":"a","request":{"subtype":"initialize"}}"#
            ),
            "control_request/initialize"
        );
        assert_eq!(
            write_kind(r#"{"jsonrpc":"2.0","id":1,"method":"session/new","params":{}}"#),
            "session/new"
        );
        assert_eq!(write_kind("not json"), "line");
    }
}

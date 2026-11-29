//! One masked, numbered event stream: what the live log, the WebSocket, the REST replay and
//! `events.jsonl` show is the same events under the same numbers, and no credential reaches any
//! of them, including one split across chunks.

mod common;
use common::*;
use serde_json::{json, Value};

const SECRETS: [&str; 4] = [
    "hunter2",
    "abcdefghijklmnopqrstuv",
    "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123",
    "abcdefghij",
];

fn assert_clean(what: &str, text: &str) {
    for s in SECRETS {
        assert!(!text.contains(s), "{what} holds {s:?}: {text}");
    }
}

#[tokio::test]
async fn a_credential_reaches_no_surface_even_when_split_across_chunks() {
    let ov = [("claude", fake("agent_claude.py", "secrets"))];
    let s = Srv::new(&ov).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "show me the env"}),
    )
    .await;
    let seen = ws.until(|m| is_event(m, &id, "turn_end")).await;
    let live_ws = serde_json::to_string(&seen).unwrap();
    assert_clean("the WebSocket", &live_ws);

    // the live REST replay
    let live = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert_eq!(live["live"], true);
    let live_text = live.to_string();
    assert_clean("the live replay", &live_text);
    let agent_text: String = live["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "chunk" && e["role"] == "agent")
        .map(|e| e["text"].as_str().unwrap())
        .collect();
    assert!(
        agent_text.contains("password=[redacted]") && agent_text.contains("in .env"),
        "{agent_text}"
    );
    // the tool output and the edit are masked too
    let out: String = live["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["output_delta"].as_str())
        .collect();
    assert!(out.contains("[redacted]"), "{out}");
    let diff_new = live["events"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|e| e["diff"]["new"].as_str())
        .expect("an edit event");
    assert!(diff_new.contains("[redacted]"), "{diff_new}");

    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    // the file on disk
    let raw = std::fs::read_to_string(
        s.home
            .path()
            .join("sessions")
            .join(&id)
            .join("events.jsonl"),
    )
    .unwrap();
    assert_clean("events.jsonl", &raw);
    // the replay after a restart
    let s = s.restart(&ov).await;
    let after = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert_eq!(after["live"], false);
    assert_clean("the stored replay", &after.to_string());
    s.stop().await;
}

/// `(seq, type, the event itself)` for every event of a replay.
fn rows(v: &Value) -> Vec<(u64, Value)> {
    v["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["seq"].as_u64().unwrap(), e.clone()))
        .collect()
}

#[tokio::test]
async fn the_live_log_and_the_stored_transcript_are_the_same_events_under_the_same_numbers() {
    let ov = [("claude", fake("agent_claude.py", "turn"))];
    let s = Srv::new(&ov).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    // the second prompt is accepted while the first turn runs (it queues) or just after it
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "first"}),
    )
    .await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "second"}),
    )
    .await;
    let mut ends = 0;
    ws.until(|m| {
        ends += usize::from(is_event(m, &id, "turn_end"));
        ends == 2
    })
    .await;
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    let live = rows(&s.get_json(&format!("/api/v1/sessions/{id}/events")).await);
    let seqs: Vec<u64> = live.iter().map(|r| r.0).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    let s = s.restart(&ov).await;
    let stored = rows(&s.get_json(&format!("/api/v1/sessions/{id}/events")).await);
    assert_eq!(live.len(), stored.len());
    for (l, d) in live.iter().zip(&stored) {
        assert_eq!(l, d, "live and stored differ at seq {}", l.0);
    }
    // a cursor taken live resumes at the same event on disk
    let mid = live[live.len() / 2].0;
    let tail = s
        .get_json(&format!("/api/v1/sessions/{id}/events?since={mid}"))
        .await;
    assert_eq!(tail["events"][0]["seq"], mid + 1);
    // both "You" lines are in the one stream, each ahead of its turn's first agent event
    let prompts: Vec<&str> = stored
        .iter()
        .filter(|r| r.1["type"] == "user_prompt")
        .map(|r| r.1["text"].as_str().unwrap())
        .collect();
    assert_eq!(prompts, ["first", "second"]);
    s.stop().await;
}

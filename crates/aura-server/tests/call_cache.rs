//! The growth series' cache line is each API call's OWN cache read, for the agents whose usage
//! events carry the turn's (or the thread's) cumulative cache figure beside one call's context:
//! Grok (`response_completed` per call, the driver sums the turn) and Codex (`thread/tokenUsage/
//! updated`: `total` is cumulative, `last` is the call's own). Against a real bound server and the
//! fake agents.

mod common;
use common::*;
use serde_json::{json, Value};

/// (turn, call, total, cache_read) of every point, once the turn's points are all in.
async fn points(s: &Srv, id: &str, want: usize) -> Vec<(u64, u64, u64, Value)> {
    let path = format!("/api/v1/sessions/{id}/context");
    for _ in 0..100 {
        let v: Value = s.get_json(&path).await;
        let pts: Vec<(u64, u64, u64, Value)> = v["series"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["turn"] == 1)
            .map(|p| {
                (
                    p["turn"].as_u64().unwrap(),
                    p["call"].as_u64().unwrap(),
                    p["total"].as_u64().unwrap(),
                    p["cache_read"].clone(),
                )
            })
            .collect();
        if pts.len() >= want {
            return pts;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the turn's {want} points never came");
}

async fn one_turn(agent: &str, argv: Vec<String>) -> (Srv, String) {
    let s = Srv::new(&[(agent, argv)]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session(agent, "bypass").await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "go"}),
    )
    .await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    (s, id)
}

/// Grok's fixture turn: two calls that read 200 and 1,300 cached tokens. The driver's usage events
/// carry the turn's sums (200, then 1,500 against a 1,350-token context); each point keeps its own
/// call's figure, not the sum (which made the second point's cache `null`).
#[tokio::test]
async fn a_grok_point_keeps_its_own_calls_cache_read() {
    let (s, id) = one_turn("grok", fake("agent_acp.py", "grokctx")).await;
    let pts = points(&s, &id, 2).await;
    assert_eq!(pts, [(1, 1, 1200, json!(200)), (1, 2, 1350, json!(1300))]);
    // the turn's own usage still carries the turn's sum
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    let sums: Vec<u64> = ev["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "usage")
        .filter_map(|e| e["cache_read"].as_u64())
        .collect();
    assert_eq!(sums.last(), Some(&1500), "{ev}");
    s.stop().await;
}

/// Codex's numbers of a real two-call turn (2026-11-15): the thread's cumulative cache read after
/// the second call is 38,144, more than that call's whole 25,037-token context; the call's own is
/// 24,832 (its `last`). The point shows the call's own, where it showed none.
#[tokio::test]
async fn a_codex_point_keeps_its_own_calls_cache_read() {
    let (s, id) = one_turn("codex", fake("agent_codex.py", "ctxcalls")).await;
    let pts = points(&s, &id, 2).await;
    assert_eq!(
        pts,
        [(1, 1, 24959, json!(13312)), (1, 2, 25037, json!(24832))]
    );
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    let sums: Vec<u64> = ev["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "usage")
        .filter_map(|e| e["cache_read"].as_u64())
        .collect();
    assert_eq!(sums, [13312, 38144], "the turn's own figure is unchanged");
    s.stop().await;
}

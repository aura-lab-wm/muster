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

/// (total, cache_read, cache_write, uncached) of the first turn's points, once `want` are in.
async fn cache_points(s: &Srv, id: &str, want: usize) -> Vec<(Value, Value, Value, Value)> {
    let path = format!("/api/v1/sessions/{id}/context");
    for _ in 0..100 {
        let v: Value = s.get_json(&path).await;
        let pts: Vec<(Value, Value, Value, Value)> = v["series"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["turn"] == 1)
            .map(|p| {
                (
                    p["total"].clone(),
                    p["cache_read"].clone(),
                    p["cache_write"].clone(),
                    p["uncached"].clone(),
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

/// Claude reports each call's writes beside its reads: the turn of `web/e2e/tokens-agent.py` makes
/// a call that read 9,000 tokens from the cache, wrote 200 and sent 5 uncached, then one of
/// 9,200 / 0 / 3. The context's series carries the three for each call, and the cache inspector
/// shows them as reported: no write imputed from a hit, no 205 "uncached".
#[tokio::test]
async fn a_claude_point_carries_its_own_writes_into_the_inspector() {
    let py = if cfg!(windows) { "python" } else { "python3" };
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/e2e/tokens-agent.py");
    let argv = vec![
        py.to_string(),
        script.to_string_lossy().into_owned(),
        "claude-haiku-5-5".to_string(),
    ];
    let (s, id) = one_turn("claude", argv).await;
    let pts = cache_points(&s, &id, 2).await;
    assert_eq!(
        pts,
        [
            (json!(9_205), json!(9_000), json!(200), json!(5)),
            (json!(9_203), json!(9_200), json!(0), json!(3))
        ]
    );
    let doc: Value = s
        .get_json(&format!("/api/v1/sessions/{id}/context/cache"))
        .await;
    let ev = |i: usize, k: &str| doc["events"][i][k].clone();
    assert_eq!(
        (
            ev(0, "cache_read"),
            ev(0, "cache_write"),
            ev(0, "uncached_input")
        ),
        (json!(9_000), json!(200), json!(5)),
        "{doc}"
    );
    assert_eq!(
        (
            ev(1, "cache_read"),
            ev(1, "cache_write"),
            ev(1, "uncached_input")
        ),
        (json!(9_200), json!(0), json!(3)),
        "{doc}"
    );
    // the fixture sends no 5-minute/1-hour split: the lifetime is not reported
    assert_eq!(ev(0, "cache_write_1h"), Value::Null);
    assert_eq!(doc["summary"]["total_cache_write"], 200);
    s.stop().await;
}

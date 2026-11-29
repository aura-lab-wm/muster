//! Caps and ordering: live sessions, queued prompts, WebSocket connections, prompt order, masking.

mod common;
use common::*;
use serde_json::{json, Value};
use std::time::Duration;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Error as WsError;

#[tokio::test]
async fn concurrent_creates_cannot_pass_the_live_session_cap() {
    let s = Srv::with(&[("claude", fake("agent_claude.py", "turn"))], |c| {
        c.max_live = 3
    })
    .await;
    let body = json!({"agent": "claude", "cwd": s.repo(), "permission": "bypass"});
    let posts = (0..10).map(|_| s.post("/api/v1/sessions", body.clone()));
    let rs = futures_util::future::join_all(posts).await;
    let codes: Vec<u16> = rs.iter().map(|r| r.status().as_u16()).collect();
    assert_eq!(codes.iter().filter(|c| **c == 200).count(), 3, "{codes:?}");
    assert_eq!(codes.iter().filter(|c| **c == 409).count(), 7, "{codes:?}");
    // a failed plan gives its slot back: a bad request does not use one up
    for r in rs.into_iter().filter(|r| r.status() == 200) {
        let id = r.json::<Value>().await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
            .await;
    }
    for _ in 0..5 {
        assert_eq!(
            s.post("/api/v1/sessions", json!({"agent": "nope"}))
                .await
                .status(),
            400
        );
    }
    let r = s.post("/api/v1/sessions", body).await;
    assert_eq!(
        r.status(),
        200,
        "closed sessions and failed plans free their slots"
    );
    s.stop().await;
}

#[tokio::test]
async fn prompts_queued_behind_a_running_turn_are_capped() {
    let s = Srv::new(&[("grok", fake("agent_acp.py", "slowedit"))]).await;
    let id = s.start_session("grok", "bypass").await;
    let url = format!("/api/v1/sessions/{id}/prompt");
    assert_eq!(s.post_json(&url, json!({"text": "first"})).await["turn"], 1);
    for i in 0..32 {
        let r = s.post(&url, json!({"text": format!("q{i}")})).await;
        assert_eq!(r.status(), 200, "queued prompt {i}");
    }
    let r = s.post(&url, json!({"text": "one too many"})).await;
    assert_eq!(r.status(), 429);
    assert!(r.json::<Value>().await.unwrap()["error"]
        .as_str()
        .unwrap()
        .contains("queued"));
    // the refused prompt left nothing behind
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert!(!ev.to_string().contains("one too many"));
    s.post_json(&format!("/api/v1/sessions/{id}/cancel"), json!({}))
        .await;
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    s.stop().await;
}

async fn ws_try(s: &Srv) -> Result<Ws, u16> {
    let mut req = format!("ws://127.0.0.1:{}/ws", s.port)
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("Origin", HeaderValue::from_str(&s.origin()).unwrap());
    req.headers_mut()
        .insert("Cookie", HeaderValue::from_str(&s.cookie()).unwrap());
    match tokio_tungstenite::connect_async(req).await {
        Ok((c, _)) => Ok(Ws(c)),
        Err(WsError::Http(r)) => Err(r.status().as_u16()),
        Err(e) => panic!("{e}"),
    }
}

#[tokio::test]
async fn websocket_connections_are_capped_and_shutdown_does_not_wait_for_them() {
    let s = Srv::with(&[], |c| c.max_ws = 2).await;
    let mut a = ws_try(&s).await.unwrap();
    let b = ws_try(&s).await.unwrap();
    assert_eq!(a.next().await["type"], "sessions");
    assert_eq!(ws_try(&s).await.err(), Some(429));
    // a closed connection frees its slot
    drop(b);
    let mut ok = false;
    for _ in 0..50 {
        if ws_try(&s).await.is_ok() {
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ok, "the slot was never freed");
    // with sockets still open, stopping the server returns promptly
    let t = std::time::Instant::now();
    s.stop().await;
    assert!(
        t.elapsed() < Duration::from_secs(6),
        "stop waited for open sockets"
    );
    drop(a);
}

#[tokio::test]
async fn concurrent_prompts_are_recorded_in_the_order_the_engine_got_them() {
    let s = Srv::new(&[("grok", fake("agent_acp.py", "slowedit"))]).await;
    let mut ws = s.ws().await;
    ws.next().await;
    let id = s.start_session("grok", "bypass").await;
    let url = format!("/api/v1/sessions/{id}/prompt");
    let posts = (0..6).map(|i| s.post(&url, json!({"text": format!("p{i}")})));
    let rs = futures_util::future::join_all(posts).await;
    assert!(rs.iter().all(|r| r.status() == 200));
    let mut ends = 0;
    ws.until(|m| {
        if is_event(m, &id, "turn_end") {
            ends += 1;
        }
        ends == 6
    })
    .await;
    // the "You" lines follow delivery order, and so do the turn titles and numbers
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    let lines: Vec<&str> = ev["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "user_prompt")
        .map(|e| e["text"].as_str().unwrap())
        .collect();
    assert_eq!(lines.len(), 6);
    let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    let titles: Vec<&str> = d["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles, lines,
        "turn titles must follow the same order as the prompt lines"
    );
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    s.stop().await;
}

#[tokio::test]
async fn a_refused_prompt_leaves_no_prompt_event() {
    let s = Srv::new(&[("claude", fake("agent_claude.py", "turn"))]).await;
    let id = s.start_session("claude", "bypass").await;
    let url = format!("/api/v1/sessions/{id}/prompt");
    assert_eq!(s.post(&url, json!({"text": "   "})).await.status(), 400);
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    assert_eq!(
        s.post(&url, json!({"text": "after close"})).await.status(),
        409
    );
    assert_eq!(
        s.post(
            &format!("/api/v1/sessions/{id}/steer"),
            json!({"text": "after close"})
        )
        .await
        .status(),
        409
    );
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert!(!ev.to_string().contains("user_prompt"), "{ev}");
    s.stop().await;
}

#[tokio::test]
async fn a_prompt_title_is_masked_in_the_session_detail() {
    let s = Srv::new(&[("claude", fake("agent_claude.py", "turn"))]).await;
    let mut ws = s.ws().await;
    ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    let secret = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": format!("{secret} and password=hunter2 do it")}),
    )
    .await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    let all = d.to_string();
    assert!(
        !all.contains("abcdefghijkl") && !all.contains("hunter2"),
        "{all}"
    );
    assert!(d["turns"][0]["title"].as_str().unwrap().contains("do it"));
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert!(!ev.to_string().contains("hunter2"));
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    s.stop().await;
}

#[tokio::test]
async fn closing_a_session_that_ended_in_error_is_a_quiet_200_not_a_409() {
    // the agent refuses to start: the session ends in `error` and never opens
    let s = Srv::new(&[("grok", fake("agent_acp.py", "autherr"))]).await;
    let r = s
        .post(
            "/api/v1/sessions",
            json!({"agent": "grok", "cwd": s.repo(), "permission": "bypass"}),
        )
        .await;
    let id = r.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut status = String::new();
    for _ in 0..100 {
        let all = s.get_json("/api/v1/sessions").await;
        status = all
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == id.as_str())
            .map(|x| x["status"].as_str().unwrap_or("").to_string())
            .unwrap_or_default();
        if status == "error" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(status, "error");
    for _ in 0..2 {
        let r = s
            .post(&format!("/api/v1/sessions/{id}/close"), json!({}))
            .await;
        assert_eq!(r.status(), 200, "closing an ended session");
    }
    s.stop().await;
}

#[cfg(unix)]
fn alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(unix)]
#[tokio::test]
async fn closing_a_session_whose_prompt_failed_terminates_the_child_that_survived_it() {
    let log = std::env::temp_dir().join(format!("muster-pfstub-{}.log", std::process::id()));
    let pidfile = format!("{}.pid", log.display());
    let _ = std::fs::remove_file(&pidfile);
    let mut argv = fake("agent_acp.py", "pfstub");
    argv.push(log.to_string_lossy().into_owned());
    let s = Srv::new(&[("grok", argv)]).await;
    let id = s.start_session("grok", "bypass").await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "go"}),
    )
    .await;
    // the prompt fails and the child survives (it ignores stdin closing, so only a kill ends it)
    let pid = std::fs::read_to_string(&pidfile).expect("the fixture wrote its pid");
    let pid = pid.trim().to_string();
    let mut seen = false;
    for _ in 0..100 {
        let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
        if ev.to_string().contains("429") {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(seen, "the prompt error reaches the session's events");
    assert!(alive(&pid), "the child survives the prompt error");
    let r = s
        .post(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    assert_eq!(r.status(), 200);
    let mut gone = false;
    for _ in 0..100 {
        if !alive(&pid) {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !gone {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid])
            .status();
    }
    s.stop().await;
    let _ = std::fs::remove_file(&log);
    let _ = std::fs::remove_file(&pidfile);
    assert!(
        gone,
        "closing the session must terminate its child (pid {pid})"
    );
}

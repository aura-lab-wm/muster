//! A finished session stays readable after the server restarts: its events come from
//! `sessions/<id>/events.jsonl` with the same paging and shape, `live: false`.

mod common;
use common::*;
use serde_json::json;

#[tokio::test]
async fn a_finished_session_replays_after_a_restart() {
    let ov = [("claude", fake("agent_claude.py", "turn"))];
    let s = Srv::new(&ov).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "Reply with exactly: pong"}),
    )
    .await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    let live = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert_eq!(live["live"], true);
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;

    // a new server on the same home: the session is not live, its events are the stored ones
    let s = s.restart(&ov).await;
    let all = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert_eq!(all["live"], false);
    assert_eq!(all["recorded"], true);
    let evs = all["events"].as_array().unwrap();
    let types: Vec<&str> = evs.iter().map(|e| e["type"].as_str().unwrap()).collect();
    for want in [
        "user_prompt",
        "session_started",
        "chunk",
        "tool_call",
        "usage",
        "turn_end",
    ] {
        assert!(types.contains(&want), "{want} missing in {types:?}");
    }
    let up = evs.iter().find(|e| e["type"] == "user_prompt").unwrap();
    assert_eq!(up["text"], "Reply with exactly: pong");
    let seqs: Vec<u64> = evs.iter().map(|e| e["seq"].as_u64().unwrap()).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    assert_eq!(all["next"], seqs.len() as u64);
    // paging: only what came after `since`, and nothing past the end
    let tail = s
        .get_json(&format!("/api/v1/sessions/{id}/events?since=2&limit=2"))
        .await;
    assert_eq!(tail["events"].as_array().unwrap().len(), 2);
    assert_eq!(tail["events"][0]["seq"], 3);
    assert_eq!(tail["next"], 4);
    let none = s
        .get_json(&format!(
            "/api/v1/sessions/{id}/events?since={}",
            seqs.len()
        ))
        .await;
    assert_eq!(none["events"], json!([]));
    assert_eq!(none["live"], false);

    // the summary and the detail work for the ended session, with the prompt as its title
    let list = s.get_json("/api/v1/sessions").await;
    let me = list
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == id.as_str())
        .unwrap();
    assert_eq!(me["status"], "done");
    assert_eq!(me["title"], "Reply with exactly: pong");
    assert!(me["ended_at"].is_string(), "{me}");
    assert_eq!(me["label"], "Claude Code · default");
    let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    assert_eq!(d["recorded"], true);
    assert_eq!(d["turns"][0]["title"], "Reply with exactly: pong");
    let ch = s.get_json(&format!("/api/v1/sessions/{id}/changes")).await;
    assert!(ch["turns"].is_array());

    // transcripts are private on disk
    #[cfg(unix)]
    {
        let p = s
            .home
            .path()
            .join("sessions")
            .join(&id)
            .join("events.jsonl");
        assert_eq!(muster_core::fsx::mode_bits(&p), Some(0o600));
        assert_eq!(
            muster_core::fsx::mode_bits(p.parent().unwrap()),
            Some(0o700)
        );
    }
    s.stop().await;
}

#[tokio::test]
async fn a_session_that_ran_before_transcripts_says_so_and_a_bad_id_is_refused() {
    let s = Srv::new(&[("claude", fake("agent_claude.py", "turn"))]).await;
    // a legacy session: a launch row and no transcript
    let legacy = "11111111-1111-4111-8111-111111111111";
    let row = json!({"schema": "aura.launch.v1", "phase": "end", "session": legacy, "agent": "claude",
        "build": "default", "route": null, "billing": "plan", "cwd": s.repo.path(),
        "start": "2026-11-01T10:00:00Z", "end": "2026-11-01T10:05:00Z", "exit": {"code": 0}});
    muster_core::record::append_jsonl(&muster_core::record::launches_path(s.home.path()), &row)
        .unwrap();
    let s = s
        .restart(&[("claude", fake("agent_claude.py", "turn"))])
        .await;
    let ev = s
        .get_json(&format!("/api/v1/sessions/{legacy}/events"))
        .await;
    assert_eq!(ev["live"], false);
    assert_eq!(ev["recorded"], false);
    assert_eq!(ev["events"], json!([]));
    let d = s.get_json(&format!("/api/v1/sessions/{legacy}")).await;
    assert_eq!(d["recorded"], false);
    assert_eq!(
        s.get(&format!("/api/v1/sessions/{legacy}/events"))
            .await
            .status(),
        200
    );
    // an unknown id and a traversal attempt are 404, and nothing outside sessions/ is read
    for bad in [
        "22222222-2222-4222-8222-222222222222",
        "..%2F..%2Fetc%2Fpasswd",
        "x",
    ] {
        let r = s.get(&format!("/api/v1/sessions/{bad}/events")).await;
        assert_eq!(r.status(), 404, "{bad}");
    }
    s.stop().await;
}

#[tokio::test]
async fn a_session_whose_process_is_gone_without_an_end_row_reads_as_ended() {
    let ov = [("claude", fake("agent_claude.py", "turn"))];
    let s = Srv::new(&ov).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "Reply with exactly: pong"}),
    )
    .await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    // the end row never reached the file (a forced kill on Windows): remove it
    let p = muster_core::record::launches_path(s.home.path());
    let all = std::fs::read_to_string(&p).unwrap();
    let kept: Vec<String> = all
        .lines()
        .filter(|l| !l.contains("\"phase\":\"end\""))
        .map(str::to_string)
        .collect();
    assert!(
        kept.len() < all.lines().count(),
        "no end row to remove: {all}"
    );
    std::fs::write(&p, kept.join("\n") + "\n").unwrap();
    let s = s.restart(&ov).await;
    let list = s.get_json("/api/v1/sessions").await;
    let me = list
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == id.as_str())
        .unwrap();
    assert_eq!(me["status"], "exited", "{me}");
    // the end is the time of its last event, so the header can say how long it ran
    assert!(me["ended_at"].is_string(), "{me}");
    let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    assert!(d["ended_at"].is_string(), "{d}");
    s.stop().await;
}

#[tokio::test]
async fn a_natural_exit_finishes_once_and_releases_the_slot() {
    let s = Srv::with(&[("grok", fake("agent_acp.py", "crash"))], |c| {
        c.max_live = 1
    })
    .await;
    let id = s.start_session("grok", "bypass").await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text":"go"}),
    )
    .await;
    let second = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let r = s
                .post("/api/v1/sessions", json!({"agent":"grok","cwd":s.repo()}))
                .await;
            if r.status().is_success() {
                break r.json::<serde_json::Value>().await.unwrap()["id"]
                    .as_str()
                    .unwrap()
                    .to_owned();
            }
            assert_eq!(r.status(), 409);
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    for _ in 0..2 {
        assert_eq!(
            s.post(&format!("/api/v1/sessions/{id}/close"), json!({}))
                .await
                .status(),
            200
        );
    }
    let launches =
        muster_core::record::read_jsonl(&muster_core::record::launches_path(s.home.path()));
    assert_eq!(
        launches
            .iter()
            .filter(|r| r["session"] == id && r["phase"] == "end")
            .count(),
        1
    );
    let page = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert!(page["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["type"] == "exited"));
    s.post_json(&format!("/api/v1/sessions/{second}/close"), json!({}))
        .await;
    s.stop().await;
}

#[tokio::test]
async fn failed_recordings_preserve_live_events_and_the_close_result() {
    let s = Srv::new(&[("grok", fake("agent_acp.py", "turn"))]).await;
    // Directories where regular files are required fail on all three supported OSes.
    for name in ["launches.jsonl", "turns.jsonl"] {
        std::fs::create_dir(s.home.path().join(name)).unwrap();
    }
    std::fs::write(s.home.path().join("sessions"), "cannot hold transcripts").unwrap();
    let id = s.start_session("grok", "bypass").await;
    let mut ws = s.ws().await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text":"hello"}),
    )
    .await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    let url = format!("/api/v1/sessions/{id}/close");
    for _ in 0..2 {
        let r = s.post(&url, json!({})).await;
        assert_eq!(r.status(), 409);
        assert!(r
            .text()
            .await
            .unwrap()
            .contains("could not save the session end"));
    }
    let page = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert_eq!(page["recorded"], false);
    let events = page["events"].as_array().unwrap();
    assert!(events.iter().any(|e| e["type"] == "turn_end"));
    for store in ["launches", "turns", "transcript"] {
        assert_eq!(
            events
                .iter()
                .filter(|e| e["type"] == "recording_issue" && e["store"] == store)
                .count(),
            1,
            "{page}"
        );
    }
    s.stop().await;
}

#[tokio::test]
async fn disconnecting_during_close_still_finishes_the_session() {
    let tmp = tempfile::tempdir().unwrap();
    let trace = tmp.path().join("close.jsonl");
    let mut argv = fake("agent_acp.py", "waitclose");
    argv.push(trace.to_str().unwrap().into());
    let s = Srv::new(&[("grok", argv)]).await;
    let id = s.start_session("grok", "bypass").await;
    let url = format!("/api/v1/sessions/{id}/close");
    {
        let req = s.post(&url, json!({}));
        tokio::pin!(req);
        let closing = async {
            loop {
                if std::fs::read_to_string(&trace).is_ok_and(|t| t.contains("\"closing\": true")) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            _ = req.as_mut() => panic!("the close returned before the fixture was released"),
            r = tokio::time::timeout(std::time::Duration::from_secs(10), closing) => r.unwrap(),
        }
    }
    std::fs::write(tmp.path().join("close.jsonl.release"), "").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let rows =
                muster_core::record::read_jsonl(&muster_core::record::launches_path(s.home.path()));
            if rows
                .iter()
                .any(|r| r["session"] == id && r["phase"] == "end")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(s.post(&url, json!({})).await.status(), 200);
    s.stop().await;
}

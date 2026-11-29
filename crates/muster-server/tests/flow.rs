//! The full flow over HTTP and WebSocket, on the fake agents in tests/fixtures.

mod common;
use common::*;
use serde_json::{json, Value};

fn types(v: &[Value]) -> Vec<String> {
    v.iter()
        .filter(|m| m["type"] == "event")
        .map(|m| m["event"]["type"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_session_streams_chunk_usage_and_turn_end_over_ws_and_replays() {
    let s = Srv::new(&[("claude", fake("agent_claude.py", "turn"))]).await;
    let mut ws = s.ws().await;
    let first = ws.next().await;
    assert_eq!(first["type"], "sessions");
    assert_eq!(first["sessions"], json!([]));

    let id = s.start_session("claude", "bypass").await;
    let r = s
        .post_json(
            &format!("/api/v1/sessions/{id}/prompt"),
            json!({"text": "Reply with exactly: pong"}),
        )
        .await;
    assert_eq!(r["turn"], 1);

    let seen = ws.until(|m| is_event(m, &id, "turn_end")).await;
    let t = types(&seen);
    for want in [
        "user_prompt",
        "session_started",
        "chunk",
        "tool_call",
        "usage",
        "turn_end",
    ] {
        assert!(t.iter().any(|x| x == want), "{want} missing in {t:?}");
    }
    // the "You" line comes first, with the prompt text, and has a seq like any event
    let up = seen
        .iter()
        .find(|m| is_event(m, &id, "user_prompt"))
        .unwrap();
    assert_eq!(up["seq"], 1);
    assert_eq!(up["event"]["text"], "Reply with exactly: pong");
    assert_eq!(up["event"]["steer"], false);
    assert_eq!(t[0], "user_prompt");
    // seq is per session, starts at 1 and counts every event
    let seqs: Vec<u64> = seen
        .iter()
        .filter(|m| m["type"] == "event")
        .map(|m| m["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    assert!(
        seen.iter().any(|m| m["type"] == "sessions"),
        "summaries are pushed"
    );
    let started = seen
        .iter()
        .find(|m| is_event(m, &id, "session_started"))
        .unwrap();
    assert_eq!(started["event"]["model_reported"], "claude-fake-1");

    // the summary
    let list = s.get_json("/api/v1/sessions").await;
    let me = list
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == id.as_str())
        .unwrap();
    assert_eq!(me["agent"], "claude");
    // the account the session launched with is captured at start and travels with the summary
    assert_eq!(me["account"]["agent"], "claude");
    assert!(me["account"]["kind"].is_string(), "{}", me["account"]);
    assert_eq!(me["status"], "idle");
    assert_eq!(me["needs_you"], false);
    assert_eq!(me["turns"], 1);
    assert_eq!(me["billing"], "plan");
    // plan route: the stream cost is an estimate, never "charged"
    assert_eq!(me["cost"]["charged_usd"], 0.0);
    assert!(me["cost"]["est_usd"].as_f64().unwrap() > 0.0);

    let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    assert_eq!(d["permission"], "bypass");
    assert_eq!(d["turns"].as_array().unwrap().len(), 1);
    assert_eq!(d["turns"][0]["n"], 1);
    assert_eq!(d["turns"][0]["title"], "Reply with exactly: pong");

    // replay: everything, then only what came after `since`
    let all = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    let n = all["events"].as_array().unwrap().len() as u64;
    assert_eq!(all["next"], n);
    assert_eq!(all["events"][0]["seq"], 1);
    assert_eq!(all["events"][0]["type"], "user_prompt");
    assert_eq!(all["events"][1]["type"], "session_started");
    let tail = s
        .get_json(&format!("/api/v1/sessions/{id}/events?since=3"))
        .await;
    assert_eq!(tail["events"].as_array().unwrap().len() as u64, n - 3);
    assert_eq!(tail["events"][0]["seq"], 4);
    let none = s
        .get_json(&format!("/api/v1/sessions/{id}/events?since={n}"))
        .await;
    assert_eq!(none["events"], json!([]));
    assert_eq!(none["next"], n);

    // a second turn is numbered 2
    let r = s
        .post_json(
            &format!("/api/v1/sessions/{id}/prompt"),
            json!({"text": "again"}),
        )
        .await;
    assert_eq!(r["turn"], 2);
    ws.until(|m| {
        m["type"] == "event" && m["event"]["type"] == "turn_end" && m["seq"].as_u64().unwrap() > n
    })
    .await;

    let r = s
        .post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    assert_eq!(r["ok"], true);
    ws.until(|m| m["type"] == "sessions" && m["sessions"][0]["status"] == "done")
        .await;
    // the launch row is in the records, so it is a recent session too
    let rec = std::fs::read_to_string(s.home.path().join("launches.jsonl")).unwrap();
    assert!(rec.contains(&id));
    s.stop().await;
}

#[tokio::test]
async fn permission_ask_waits_for_the_ui_and_the_answer_goes_through() {
    let s = Srv::new(&[("grok", fake("agent_acp.py", "perm"))]).await;
    let mut ws = s.ws().await;
    ws.next().await;
    let id = s.start_session("grok", "ask").await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "do it"}),
    )
    .await;
    let seen = ws.until(|m| is_event(m, &id, "permission_request")).await;
    let rid = seen.last().unwrap()["event"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // the inbox: needs_you and status waiting
    ws.until(|m| m["type"] == "sessions" && m["sessions"][0]["needs_you"] == true)
        .await;
    let me = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    assert_eq!(me["status"], "waiting");
    // the menu bar item reads the same registry in process
    assert_eq!(
        s.tray_summary(),
        muster_server::TraySummary {
            live: 1,
            needs_you: 1
        }
    );
    assert_eq!(me["pending_permissions"][0]["id"], rid.as_str());
    assert!(me["pending_permissions"][0]["options"]
        .as_array()
        .unwrap()
        .iter()
        .any(|o| o == "allow_once"));

    // an unknown request id is refused, and so is an unknown option
    let r = s
        .post(
            &format!("/api/v1/sessions/{id}/permission"),
            json!({"request_id": "nope", "option": "allow_once"}),
        )
        .await;
    assert_eq!(r.status(), 404);
    let r = s
        .post(
            &format!("/api/v1/sessions/{id}/permission"),
            json!({"request_id": rid, "option": "sure"}),
        )
        .await;
    assert!(r.status().is_client_error());

    s.post_json(
        &format!("/api/v1/sessions/{id}/permission"),
        json!({"request_id": rid, "option": "reject_once"}),
    )
    .await;
    let seen = ws.until(|m| is_event(m, &id, "turn_end")).await;
    let decided = seen
        .iter()
        .find(|m| is_event(m, &id, "permission_decided"))
        .expect("decided");
    assert_eq!(decided["event"]["option"], "reject_once");
    assert_eq!(decided["event"]["by"], "user");
    let me = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    assert_eq!(me["needs_you"], false);
    assert_eq!(
        s.tray_summary(),
        muster_server::TraySummary {
            live: 1,
            needs_you: 0
        }
    );
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    assert_eq!(s.tray_summary(), muster_server::TraySummary::default());
    s.stop().await;
}

#[tokio::test]
async fn changes_diff_and_undo_restore_the_tree() {
    let s = Srv::new(&[("grok", fake("agent_acp.py", "edit"))]).await;
    let mut ws = s.ws().await;
    ws.next().await;
    let id = s.start_session("grok", "bypass").await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "edit"}),
    )
    .await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    let a = s.repo().join("a.txt");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "agent edit\n");

    // the end-of-turn snapshot is written just after the turn end event
    let mut ch = Value::Null;
    for _ in 0..50 {
        ch = s.get_json(&format!("/api/v1/sessions/{id}/changes")).await;
        if ch["turns"].as_array().is_some_and(|t| !t.is_empty()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let t = &ch["turns"][0];
    assert_eq!(t["n"], 1);
    assert_eq!(t["snapshot"], format!("refs/muster/{id}/1"));
    let files: Vec<&str> = t["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(
        files.contains(&"a.txt") && files.contains(&"new.txt"),
        "{files:?}"
    );
    assert_eq!(ch["session"]["files"], 2);
    let af = t["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "a.txt")
        .unwrap();
    assert_eq!(
        (af["added"].as_u64(), af["removed"].as_u64()),
        (Some(1), Some(1))
    );

    let d = s
        .get_json(&format!("/api/v1/sessions/{id}/diff?turn=1&path=a.txt"))
        .await;
    let u = d["unified"].as_str().unwrap();
    assert!(u.contains("-one") && u.contains("+agent edit"), "{u}");
    // a glob is a literal path: no match, no diff
    let d = s
        .get_json(&format!("/api/v1/sessions/{id}/diff?turn=1&path=*.txt"))
        .await;
    assert_eq!(d["unified"], "");
    assert_eq!(
        s.get(&format!("/api/v1/sessions/{id}/diff?turn=9&path=a.txt"))
            .await
            .status(),
        404
    );

    // undo the turn
    let r = s
        .post_json(&format!("/api/v1/sessions/{id}/undo"), json!({"turn": 1}))
        .await;
    assert_eq!(r["ok"], true);
    assert_eq!(r["redo_ref"], "undo-1");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "one\n");
    assert!(!s.repo().join("new.txt").exists());
    assert_eq!(
        s.post(&format!("/api/v1/sessions/{id}/undo"), json!({"turn": 9}))
            .await
            .status(),
        409
    );
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    s.stop().await;
}

/// Only Codex takes a message into its running turn: the session list says which sessions do, so
/// the composer offers "Steer now" only there.
#[tokio::test]
async fn the_summary_says_which_sessions_can_be_steered_mid_turn() {
    let s = Srv::new(&[
        ("codex", fake("agent_codex.py", "turn")),
        ("grok", fake("agent_acp.py", "turn")),
        ("claude", fake("agent_claude.py", "turn")),
    ])
    .await;
    let mut ids = Vec::new();
    for agent in ["codex", "grok", "claude"] {
        ids.push((agent, s.start_session(agent, "bypass").await));
    }
    let list = s.get_json("/api/v1/sessions").await;
    for (agent, id) in &ids {
        let row = list
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == id.as_str())
            .unwrap();
        assert_eq!(row["native_steer"], *agent == "codex", "{agent}");
    }
    for (_, id) in &ids {
        s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
            .await;
    }
    s.stop().await;
}

/// Two sessions in one repository: copilot edits the tree while grok's turn runs. The Changes
/// document says so for grok's turn (who, which turn, what to confirm), and its undo is refused
/// until that confirmation comes back; nothing is touched meanwhile.
#[tokio::test]
async fn an_undo_that_would_revert_another_session_s_turn_is_shown_and_needs_a_confirmation() {
    let s = Srv::new(&[
        ("grok", fake("agent_acp.py", "hang")),
        ("copilot", fake("agent_acp.py", "edit")),
    ])
    .await;
    let mut ws = s.ws().await;
    ws.next().await;
    let a = s.start_session("grok", "bypass").await;
    let b = s.start_session("copilot", "bypass").await;
    s.post_json(
        &format!("/api/v1/sessions/{a}/prompt"),
        json!({"text": "think"}),
    )
    .await;
    ws.until(|m| is_event(m, &a, "chunk")).await;
    s.post_json(
        &format!("/api/v1/sessions/{b}/prompt"),
        json!({"text": "edit"}),
    )
    .await;
    ws.until(|m| is_event(m, &b, "turn_end")).await;
    s.post_json(&format!("/api/v1/sessions/{a}/cancel"), json!({}))
        .await;
    ws.until(|m| is_event(m, &a, "turn_end")).await;
    let file = s.repo().join("a.txt");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "agent edit\n");

    let mut ch = Value::Null;
    for _ in 0..50 {
        ch = s.get_json(&format!("/api/v1/sessions/{a}/changes")).await;
        if ch["turns"].as_array().is_some_and(|t| !t.is_empty()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let t = &ch["turns"][0];
    let other = &t["shared"][0];
    assert_eq!(other["session"], b);
    assert_eq!(other["agent"], "copilot");
    assert_eq!(other["turns"], json!([1]));
    assert_eq!(other["during"], true);
    assert!(other["text"].as_str().unwrap().contains("during this turn"));
    assert_eq!(t["confirm"], json!([format!("{b}/1")]));

    let refused = s
        .post(&format!("/api/v1/sessions/{a}/undo"), json!({"turn": 1}))
        .await;
    assert_eq!(refused.status(), 409);
    let why = refused.json::<Value>().await.unwrap();
    assert!(
        why["error"].as_str().unwrap().contains("copilot session"),
        "{why}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "agent edit\n");
    let r = s
        .post_json(
            &format!("/api/v1/sessions/{a}/undo"),
            json!({"turn": 1, "confirm": t["confirm"]}),
        )
        .await;
    assert_eq!(r["ok"], true);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\n");
    // copilot's own turn: grok's turn ran beside it and grok undid after it, so it is shown too
    let ch = s.get_json(&format!("/api/v1/sessions/{b}/changes")).await;
    assert_eq!(ch["turns"][0]["shared"][0]["session"], a);
    for id in [&a, &b] {
        s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
            .await;
    }
    s.stop().await;
}

#[tokio::test]
async fn bad_requests_are_refused_with_a_message() {
    let s = Srv::new(&[("claude", fake("agent_claude.py", "turn"))]).await;
    let r = s.post("/api/v1/sessions", json!({"agent": "nope"})).await;
    assert_eq!(r.status(), 400);
    assert!(r.json::<Value>().await.unwrap()["error"]
        .as_str()
        .unwrap()
        .contains("unknown agent"));
    for body in [
        json!({"agent": "claude", "permission": "yolo"}),
        json!({"agent": "claude", "cwd": "/no/such/dir/anywhere"}),
        json!({"agent": "claude", "route": "two words"}),
    ] {
        assert_eq!(
            s.post("/api/v1/sessions", body.clone()).await.status(),
            400,
            "{body}"
        );
    }
    // a banned route id is refused and the reply does not name it
    let banned = format!("claude-nearai-{}-v4", muster_core::denylist::BANNED_FAMILY);
    let r = s
        .post(
            "/api/v1/sessions",
            json!({"agent": "claude", "route": banned}),
        )
        .await;
    assert_eq!(r.status(), 400);
    assert!(!muster_core::denylist::is_banned(&r.text().await.unwrap()));
    // not JSON
    let r = s
        .http
        .post(s.url("/api/v1/sessions"))
        .header("Cookie", s.cookie())
        .header("Origin", s.origin())
        .header("X-Muster", "1")
        .body("agent=claude")
        .send()
        .await
        .unwrap();
    assert!(r.status().is_client_error());
    assert_eq!(
        s.post("/api/v1/sessions/nope/prompt", json!({"text": "x"}))
            .await
            .status(),
        404
    );
    let id = s.start_session("claude", "bypass").await;
    assert_eq!(
        s.post(
            &format!("/api/v1/sessions/{id}/prompt"),
            json!({"text": "  "})
        )
        .await
        .status(),
        400
    );
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    assert_eq!(
        s.post(
            &format!("/api/v1/sessions/{id}/prompt"),
            json!({"text": "after close"})
        )
        .await
        .status(),
        409
    );
    s.stop().await;
}

#[tokio::test]
async fn read_endpoints_have_the_contracts_fields() {
    let s = Srv::new(&[]).await;
    let b = s.get_json("/api/v1/bootstrap").await;
    for k in [
        "version",
        "platform",
        "port",
        "home",
        "cwd_default",
        "default_folder",
        "theme",
    ] {
        assert!(!b[k].is_null(), "bootstrap.{k}");
    }
    let agents = s.get_json("/api/v1/agents").await;
    assert!(agents
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["name"] == "claude"));
    assert!(!muster_core::denylist::is_banned(&agents.to_string()));

    let r = s.get_json("/api/v1/routes?agent=claude").await;
    assert_eq!(r["agent"], "claude");
    let routes = r["routes"].as_array().unwrap();
    assert!(!routes.is_empty());
    for x in routes {
        for k in [
            "id", "label", "model", "where", "group", "billing", "price", "plan_use", "context",
            "health", "note",
        ] {
            assert!(x.get(k).is_some(), "route.{k} in {x}");
        }
        assert!(
            ["plan", "metered", "unpriced", "free", "gpu", "local"]
                .contains(&x["billing"].as_str().unwrap()),
            "{x}"
        );
        assert!(["ok", "cold", "down"].contains(&x["health"].as_str().unwrap()));
    }
    assert!(routes
        .iter()
        .any(|x| x["id"] == "haiku-5.5" && x["billing"] == "plan"));
    assert!(!muster_core::denylist::is_banned(&r.to_string()));
    // every routes document names the account a launch would use
    assert!(r["account"]["kind"].is_string() && r["account"]["label"].is_string());
    let acc = s.get_json("/api/v1/accounts").await;
    assert!(acc["agents"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["agent"] == "claude"));
    assert!(acc["hub"]["accounts"].is_array());
    assert_eq!(s.get("/api/v1/routes").await.status(), 400);
    assert_eq!(s.get("/api/v1/routes?agent=zzz").await.status(), 404);

    let fleet = s.get_json("/api/v1/fleet").await;
    let row = &fleet.as_array().unwrap()[0];
    for k in [
        "agent",
        "version",
        "driver",
        "builds",
        "patch_state",
        "sessions_7d",
        "last_route",
        "health",
    ] {
        assert!(row.get(k).is_some(), "fleet.{k}");
    }
    assert!(fleet.as_array().unwrap().iter().all(|r| r["builds"]
        .as_array()
        .unwrap()
        .iter()
        .all(|b| b.is_string())));
    // doctor: the UI's fields, and the saved probe sheets
    std::fs::create_dir_all(s.home.path().join("probe")).unwrap();
    std::fs::write(
        s.home.path().join("probe/grok.json"),
        json!({"agent": "grok", "status": "ok", "probed_at": "2026-11-14T10:00:00Z"}).to_string(),
    )
    .unwrap();
    let doc = s.get_json("/api/v1/doctor").await;
    assert!(doc["services"].is_object());
    let a = &doc["agents"][0];
    assert!(a["start_allowed"].is_boolean());
    assert_eq!(doc["probes"][0]["agent"], "grok");
    assert_eq!(doc["probes"][0]["sheet"]["status"], "ok");
    // the flag spellings the page may send are all accepted by the real server (refresh=true and
    // refresh=true and refresh=1 run against a fixture registry in tests/refresh.rs)
    for q in ["refresh=false", "refresh=0"] {
        let r = s.get(&format!("/api/v1/doctor?{q}")).await;
        assert!(r.status().is_success(), "{q}: {}", r.status());
    }
    assert_eq!(s.get("/api/v1/doctor?refresh=maybe").await.status(), 400);

    // money: empty is fine, and nothing is invented
    let m = s.get_json("/api/v1/money?since=today").await;
    assert_eq!(m["charged"]["total_usd"], 0.0);
    assert_eq!(m["est"]["api_value_usd"], 0.0);
    assert_eq!(m["plan_windows"], json!([]));
    assert_eq!(m["balances"], json!([]));
    assert!(m["sources"]
        .as_array()
        .unwrap()
        .iter()
        .all(|x| x.is_string()));
    assert!(m["sources"][0]
        .as_str()
        .unwrap()
        .starts_with("Muster turns.jsonl"));
    assert!(m["source_details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["name"] == "Muster turns.jsonl"));
    assert_eq!(s.get("/api/v1/money?since=7d").await.status(), 200);
    assert_eq!(s.get("/api/v1/money?since=forever").await.status(), 400);
    s.stop().await;
}

#[tokio::test]
async fn money_charges_only_metered_rows_and_flags_estimates() {
    let s = Srv::new(&[]).await;
    let now = muster_core::record::now();
    let launches = [
        json!({"schema": "muster.launch.v1", "phase": "end", "session": "m1", "agent": "claude", "build": "default", "route": "claude-nearai-qwen3.8-27b-abliterated", "billing": "metered", "cwd": "/x", "start": now, "end": now, "exit": {"code": 0}}),
        json!({"schema": "muster.launch.v1", "phase": "end", "session": "p1", "agent": "claude", "build": "default", "route": "haiku-5.5", "billing": "plan", "cwd": "/x", "start": now, "end": now, "exit": {"code": 0}}),
    ];
    let turns = [
        json!({"schema": "muster.turn.v1", "ts": now, "session": "m1", "turn": 1, "cost_usd": 0.25, "est": false, "source": "stream"}),
        json!({"schema": "muster.turn.v1", "ts": now, "session": "m1", "turn": 2, "cost_usd": 0.5, "est": true, "source": "estimate"}),
        json!({"schema": "muster.turn.v1", "ts": now, "session": "p1", "turn": 1, "cost_usd": 1.0, "est": false, "source": "stream"}),
        json!({"schema": "muster.turn.v1", "ts": "2020-01-01T00:00:00Z", "session": "p1", "turn": 2, "cost_usd": 9.0, "est": false, "source": "stream"}),
    ];
    let w = |name: &str, rows: &[Value]| {
        let t: String = rows.iter().map(|r| format!("{r}\n")).collect();
        std::fs::write(s.home.path().join(name), t).unwrap();
    };
    w("launches.jsonl", &launches);
    w("turns.jsonl", &turns);
    let m = s.get_json("/api/v1/money?since=today").await;
    assert_eq!(m["charged"]["total_usd"], 0.25);
    assert_eq!(m["charged"]["by_agent"]["claude"], 0.25);
    assert_eq!(m["charged"]["by_provider"]["nearai"], 0.25);
    assert_eq!(m["charged"]["by_billing"]["metered"], 0.25);
    // the estimate row of a metered route and the plan route's cost are flagged estimates; the 2020 row is out
    assert_eq!(m["est"]["api_value_usd"], 1.5);
    assert_eq!(m["est"]["estimate"], true);
    let list = s.get_json("/api/v1/sessions").await;
    let m1 = list
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == "m1")
        .unwrap();
    assert_eq!(m1["billing"], "metered");
    assert_eq!(m1["cost"]["charged_usd"], 0.25);
    assert_eq!(m1["cost"]["est_usd"], 0.5);
    s.stop().await;
}

#[tokio::test]
async fn queued_prompts_and_steers_emit_user_prompt_when_their_turn_starts() {
    let s = Srv::new(&[("grok", fake("agent_acp.py", "slowedit"))]).await;
    let mut ws = s.ws().await;
    ws.next().await;
    let id = s.start_session("grok", "bypass").await;
    let p = |text: &str| json!({"text": text});
    let r = s
        .post_json(&format!("/api/v1/sessions/{id}/prompt"), p("first"))
        .await;
    assert_eq!(r["turn"], 1);
    // while turn 1 runs: a queued prompt answers null, a steer is queued too (ACP has no native steer)
    let r = s
        .post_json(&format!("/api/v1/sessions/{id}/prompt"), p("second"))
        .await;
    assert_eq!(r["turn"], Value::Null);
    let r = s
        .post_json(&format!("/api/v1/sessions/{id}/steer"), p("third"))
        .await;
    assert_eq!(r["queued"], true, "the steer waits for the turn to end");
    let me = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    assert_eq!(me["queued"], 2);
    assert_eq!(me["native_steer"], false);

    let mut ends = 0;
    let seen = ws
        .until(|m| {
            if is_event(m, &id, "turn_end") {
                ends += 1;
            }
            ends == 3
        })
        .await;
    // each prompt's line is emitted when its turn starts: user, end, user, end, steer, end
    let order: Vec<String> = seen
        .iter()
        .filter(|m| is_event(m, &id, "user_prompt") || is_event(m, &id, "turn_end"))
        .map(|m| match m["event"]["type"].as_str().unwrap() {
            "user_prompt" => format!(
                "{}:{}:{}",
                m["event"]["text"].as_str().unwrap(),
                m["event"]["steer"],
                m["event"]["queued"] == true
            ),
            t => t.to_string(),
        })
        .collect();
    assert_eq!(
        order,
        [
            "first:false:false",
            "turn_end",
            "second:false:true",
            "turn_end",
            "third:true:true",
            "turn_end"
        ]
    );
    // replay carries the same lines, with seqs
    let all = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    let n = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "user_prompt")
        .count();
    assert_eq!(n, 3);
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    s.stop().await;
}

#[tokio::test]
async fn dsh_cannot_start_without_a_route_and_says_so_plainly() {
    let s = Srv::new(&[("dsh", fake("agent_acp.py", "turn"))]).await;
    let r = s
        .post(
            "/api/v1/sessions",
            json!({"agent": "dsh", "cwd": s.repo.path(), "permission": "bypass"}),
        )
        .await;
    assert_eq!(r.status(), 400);
    let t = r.text().await.unwrap();
    assert!(t.contains("starts only on a model you pick"), "{t}");
    assert!(
        !t.to_lowercase().contains("blocked") && !t.to_lowercase().contains("banned"),
        "{t}"
    );
}

/// Claude and Codex are not re-read by Doctor's "Run the check again" (it would send a prompt), so
/// their route reason says the failure clears when the login changes. This proves that it does.
#[test]
fn a_recorded_login_failure_of_claude_and_codex_ends_when_their_login_changes() {
    use muster_core::accounts::{current_scope, note_start, resolve_state, Env};
    let reg = muster_core::registry::Registry::builtin().unwrap();
    for (agent, rel) in [("claude", ".claude.json"), ("codex", ".codex/auth.json")] {
        let d = tempfile::tempdir().unwrap();
        let (home, state) = (d.path().join("h"), d.path().join("s"));
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let login = home.join(rel);
        std::fs::write(&login, "{}").unwrap();
        let (m, env) = (reg.get(agent).unwrap(), Env::default());
        let scope = current_scope(m, None, &home, &env);
        note_start(
            &state,
            agent,
            &scope,
            Err("authentication required: not logged in"),
        );
        let l = resolve_state(m, None, &home, &state, &env, None);
        assert!(l.confirmed_failure, "{agent}: {}", l.state);
        // signing in again rewrites the login file
        std::fs::write(&login, "{\"signed\": \"in again\"}").unwrap();
        let l = resolve_state(m, None, &home, &state, &env, None);
        assert!(
            !l.confirmed_failure,
            "{agent}: the failure outlived the login change"
        );
    }
}

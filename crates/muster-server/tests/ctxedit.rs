//! Context edits with versions against a real bound server and the fake Claude (`ctx` mode plays
//! the real claude 2.1.326's `mcp_toggle`, its persisted `disabledMcpServers` key and the restart
//! flags). Not a live proof: the live acceptance runs the real Claude (see the PR notes).

mod common;
use common::*;
use serde_json::{json, Value};

const SECRET_LINE: &str = "Answer in French. FAKE-TOKEN-1";

async fn claude() -> (Srv, String, Ws, tempfile::TempDir) {
    let (s, cfg) = claude_srv("ctx").await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    (s, id, ws, cfg)
}

async fn turn(s: &Srv, ws: &mut Ws, id: &str, text: &str) {
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": text}),
    )
    .await;
    ws.until(|m| is_event(m, id, "turn_end")).await;
}

fn key(user: &std::path::Path, repo: &std::path::Path) -> Value {
    folder_key_in(user, repo)
}

fn category(v: &Value, id: &str) -> u64 {
    v["latest"]["categories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .map(|c| c["tokens"].as_u64().unwrap())
        .unwrap()
}

#[tokio::test]
async fn versions_switch_mcp_live_restart_for_the_prompt_and_bring_v1_back() {
    // a confirming commit that lands after its turn ended (what a loaded machine does at
    // random): the version's event and the turn's end may come in either order
    std::env::set_var("MUSTER_TEST_COMMIT_DELAY_MS", "600");
    let (s, id, mut ws, cfgdir) = claude().await;
    let user = cfgdir.path();
    turn(&s, &mut ws, &id, "one").await;
    ws.until(|m| is_event(m, &id, "context_usage")).await;
    let base = format!("/api/v1/sessions/{id}/context");

    // the layers open: an MCP server's tools with their tokens, a skill, the system prompt
    let e = s.get_json(&format!("{base}/edit")).await;
    assert_eq!(e["caps"]["mcp"]["ok"], true);
    assert_eq!(e["caps"]["agents"]["ok"], false);
    assert_eq!(e["versions"].as_array().unwrap().len(), 1);
    assert_eq!(e["versions"][0]["reason"], "start");
    assert_eq!(e["between_turns"], true);
    let m = s
        .get_json(&format!(
            "{base}/item?kind=mcp&name=claude.ai%20Fake%20Docs"
        ))
        .await;
    assert_eq!(m["tools"].as_array().unwrap().len(), 2, "{m}");
    assert_eq!(m["instructions_tokens"], 700);
    let sk = s
        .get_json(&format!("{base}/item?kind=skill&name=commit"))
        .await;
    assert_eq!(sk["item"]["tokens"], 3);
    let sp = s.get_json(&format!("{base}/item?kind=system_prompt")).await;
    assert_eq!(sp["tokens"], 5000);
    assert!(
        sp["missing"].is_string(),
        "no recorded prompt from the fake: said so"
    );

    // preview: the real breakdown's numbers, nothing switched
    let p = s
        .post_json(
            &format!("{base}/preview"),
            json!({"mcp_off": ["claude.ai Fake Docs"]}),
        )
        .await;
    let now = p["total_now"].as_u64().unwrap();
    assert_eq!(p["total_after"].as_u64().unwrap(), now - 150 - 700, "{p}");
    assert_eq!(p["restart"], false);
    assert!(p["cache_warning"]["tokens"].is_u64());
    assert_eq!(
        key(user, &s.repo()),
        Value::Null,
        "a preview switches nothing"
    );

    // a server the session does not have is refused, nothing written
    let r = s
        .post(&format!("{base}/apply"), json!({"mcp_off": ["nope"]}))
        .await;
    assert_eq!(r.status(), 400);

    // v2: MCP off, live
    let v2 = s
        .post_json(
            &format!("{base}/apply"),
            json!({"mcp_off": ["claude.ai Fake Docs"]}),
        )
        .await;
    assert_eq!(v2["version"]["n"], 2);
    assert_eq!(v2["version"]["applied_via"], "live");
    assert_eq!(key(user, &s.repo()), json!(["claude.ai Fake Docs"]));
    assert!(
        v2["version"]["total_after"].as_u64() < v2["version"]["total_before"].as_u64(),
        "{v2}"
    );
    ws.until(|m| is_event(m, &id, "context_version") && m["event"]["n"] == 2)
        .await;

    // the conversation goes on in the same session
    turn(&s, &mut ws, &id, "two").await;

    // v3: a system prompt line, by restart on the same conversation
    let v3 = s
        .post_json(
            &format!("{base}/apply"),
            json!({"append_prompt": SECRET_LINE}),
        )
        .await;
    assert_eq!(v3["version"]["applied_via"], "resume");
    assert_eq!(v3["version"]["changes"]["system_prompt"]["lines"], 1);
    // committed only when Claude's next init names the conversation it resumed
    assert_eq!(v3["confirming"], true, "{v3}");
    let e = s.get_json(&format!("{base}/edit")).await;
    assert_eq!(e["gate"], "confirming", "{e}");
    let v = s.get_json(&base).await;
    assert!(
        category(&v, "system_prompt") > 5000,
        "the prompt category grew"
    );
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "three"}),
    )
    .await;
    // the version (committed at the turn's init) and the turn's end, in either order
    let seen = ws
        .until_all(&[
            &|m| is_event(m, &id, "context_version") && m["event"]["n"] == 3,
            &|m| is_event(m, &id, "turn_end"),
        ])
        .await;
    assert!(
        !seen.iter().any(|m| is_event(m, &id, "exited")),
        "the agent muster restarted is not the session's end"
    );
    let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    assert_eq!(d["turns"].as_array().unwrap().len(), 3, "{d}");

    // the prompt text is in its own 0600 file only: never in the versions file, the events or
    // the API
    let dir = s.home.path().join("sessions").join(&id);
    let versions = std::fs::read_to_string(dir.join("context-versions.jsonl")).unwrap();
    let events = std::fs::read_to_string(dir.join("events.jsonl")).unwrap();
    let api = s.get_json(&format!("{base}/edit")).await.to_string();
    for (what, text) in [("versions", &versions), ("events", &events), ("api", &api)] {
        assert!(!text.contains("FAKE-TOKEN-1"), "{what} carries the prompt");
        assert!(!text.contains("French"), "{what} carries the prompt");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for f in ["context-versions.jsonl", "prompt-v3.txt"] {
            let mode = std::fs::metadata(dir.join(f)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{f}");
        }
    }

    // bring v1 back: the key is back to v1's value, the server is on, the prompt is Claude's own
    let v4 = s
        .post_json(&format!("{base}/restore"), json!({"n": 1}))
        .await;
    assert_eq!(v4["version"]["n"], 4);
    assert_eq!(v4["version"]["restored_from"], 1);
    assert_eq!(v4["version"]["applied_via"], "live+resume");
    assert_eq!(v4["confirming"], true);
    assert_eq!(key(user, &s.repo()), json!([]));
    let v = s.get_json(&base).await;
    assert_eq!(category(&v, "system_prompt"), 5000);
    let docs = v["latest"]["mcp"]["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "claude.ai Fake Docs")
        .cloned()
        .unwrap();
    assert_eq!(docs["status"], "connected");
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "four"}),
    )
    .await;
    ws.until_all(&[
        &|m| is_event(m, &id, "context_version") && m["event"]["n"] == 4,
        &|m| is_event(m, &id, "turn_end"),
    ])
    .await;
    // the view carries the versions for the markers
    let v = s.get_json(&base).await;
    let marks = v["versions"].as_array().unwrap();
    assert_eq!(marks.len(), 3, "v2..v4 announced in the events: {marks:?}");
    let e = s.get_json(&format!("{base}/edit")).await;
    assert_eq!(e["versions"].as_array().unwrap().len(), 4);

    // a hostile page cannot apply anything
    let r = s
        .http
        .post(s.url(&format!("{base}/apply")))
        .header("Cookie", s.cookie())
        .header("Origin", "https://evil.example")
        .header("X-Muster", "1")
        .json(&json!({"mcp_off": ["plugin:fake:stdio"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(key(user, &s.repo()), json!([]));
    s.stop().await;
}

#[tokio::test]
async fn other_agents_show_the_layers_and_say_what_cannot_change_yet() {
    let s = Srv::new(&[("grok", fake("agent_acp.py", "turn"))]).await;
    let id = s.start_session("grok", "bypass").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let e = s.get_json(&format!("{base}/edit")).await;
    assert!(e["caps"]["mcp"]["why"]
        .as_str()
        .unwrap()
        .starts_with("not changeable for"));
    let r = s
        .post(&format!("{base}/apply"), json!({"mcp_off": ["x"]}))
        .await;
    assert_eq!(r.status(), 409);
    s.stop().await;
}

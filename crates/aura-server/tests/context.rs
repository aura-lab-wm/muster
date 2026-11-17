//! `GET /sessions/{id}/context` and `POST /sessions/{id}/context/refresh` against a real bound
//! server and the fixture agents (the Claude fixture's `ctx` mode answers `get_context_usage` and
//! `mcp_status` with the shapes the real claude 2.1.325 writes).

mod common;
use common::*;
use serde_json::{json, Value};

const HOSTILE: &str = "https://evil.example";

async fn claude() -> (Srv, String, Ws) {
    let s = Srv::new(&[("claude", fake("agent_claude.py", "ctx"))]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    (s, id, ws)
}

async fn prompt(s: &Srv, id: &str, text: &str) {
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": text}),
    )
    .await;
}

#[tokio::test]
async fn a_claude_session_serves_the_latest_breakdown_live_and_after_it_ended() {
    let (s, id, mut ws) = claude().await;
    let path = format!("/api/v1/sessions/{id}/context");
    // nothing before the first turn: supported, no snapshot, no points
    let v = s.get_json(&path).await;
    assert_eq!(
        (
            v["agent"].as_str(),
            v["supported"].as_bool(),
            v["live"].as_bool()
        ),
        (Some("claude"), Some(true), Some(true))
    );
    assert!(v["reason"].is_null() && v["latest"].is_null());
    assert_eq!(v["origin"], "agent");
    assert_eq!(v["series"], json!([]));

    prompt(&s, &id, "one").await;
    ws.until(|m| is_event(m, &id, "context_usage")).await;
    prompt(&s, &id, "two").await;
    let seen = ws
        .until(|m| is_event(m, &id, "context_usage") && m["event"]["snapshot"]["turn"] == 2)
        .await;
    assert!(seen.iter().any(|m| is_event(m, &id, "turn_end")));

    let live = s.get_json(&path).await;
    assert_eq!(live["live"], true);
    assert_eq!(live["latest"]["turn"], 2);
    assert_eq!(live["latest"]["total"], 17_700);
    assert_eq!(live["origin"], "agent");
    assert_eq!(live["not_reported"], json!([]));
    // the tool calls are the server's own count from the `tool_call` events (Bash, once a turn)
    assert_eq!(
        live["latest"]["tool_calls"],
        json!([{"name": "Bash", "calls": 2}])
    );
    assert_eq!(
        live["latest"]["mcp"]["servers"][0]["name"],
        "claude.ai Fake Docs"
    );
    // the series: one point per turn end, from the turn's last usage event
    let pts = live["series"].as_array().unwrap();
    assert_eq!(pts.len(), 2, "{live}");
    assert_eq!(
        (pts[0]["turn"].clone(), pts[1]["turn"].clone()),
        (json!(1), json!(2))
    );
    assert!(pts
        .iter()
        .all(|p| p["total"].as_u64().unwrap() > 0 && p["trimmed"] == false));
    // the result's usage is the last of the turn
    assert_eq!(pts[0]["cache_read"], 2500);

    // after the session ended and the server restarted, the stored transcript answers the same
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    let s = s
        .restart(&[("claude", fake("agent_claude.py", "ctx"))])
        .await;
    let gone = s.get_json(&path).await;
    assert_eq!(gone["live"], false);
    assert_eq!(gone["supported"], true);
    assert_eq!(gone["latest"], live["latest"]);
    assert_eq!(gone["series"], live["series"]);
    // a session nobody knows is a 404
    assert_eq!(s.get("/api/v1/sessions/nope/context").await.status(), 404);
    s.stop().await;
}

#[tokio::test]
async fn a_refresh_asks_the_live_session_again_and_answers_202() {
    let (s, id, mut ws) = claude().await;
    // before any prompt: a snapshot of turn 0
    let r = s
        .post(&format!("/api/v1/sessions/{id}/context/refresh"), json!({}))
        .await;
    assert_eq!(r.status(), 202);
    let seen = ws.until(|m| is_event(m, &id, "context_usage")).await;
    assert_eq!(seen.last().unwrap()["event"]["snapshot"]["turn"], 0);
    let v = s.get_json(&format!("/api/v1/sessions/{id}/context")).await;
    assert_eq!(v["latest"]["turn"], 0);
    assert_eq!(v["series"], json!([]));

    // not live any more: 409, and a session nobody knows: 404
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    let r = s
        .post(&format!("/api/v1/sessions/{id}/context/refresh"), json!({}))
        .await;
    assert_eq!(r.status(), 409);
    let s = s
        .restart(&[("claude", fake("agent_claude.py", "ctx"))])
        .await;
    let r = s
        .post(&format!("/api/v1/sessions/{id}/context/refresh"), json!({}))
        .await;
    assert_eq!(r.status(), 409, "an ended session of an earlier process");
    let r = s
        .post("/api/v1/sessions/nope/context/refresh", json!({}))
        .await;
    assert_eq!(r.status(), 404);
    s.stop().await;
}

/// Every agent gets the same view: aura builds it for an agent that reports no breakdown, from
/// the usage events, the tool calls it counted and the agent's MCP config, and lists what the
/// agent does not report. Codex's MCP tool call shows as a used server.
#[tokio::test]
async fn another_agent_gets_the_same_view_built_by_aura() {
    let s = Srv::new(&[("codex", fake("agent_codex.py", "tools"))]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("codex", "bypass").await;
    let path = format!("/api/v1/sessions/{id}/context");
    // before any usage: the shape is there, the snapshot is not
    let v: Value = s.get_json(&path).await;
    assert_eq!(
        (v["supported"].clone(), v["origin"].clone()),
        (json!(true), json!("aura"))
    );
    assert!(v["latest"].is_null() && v["series"] == json!([]));
    prompt(&s, &id, "one").await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    prompt(&s, &id, "two").await;
    ws.until(|m| is_event(m, &id, "turn_end") && m["event"]["duration_ms"].is_number())
        .await;
    // the second turn end: wait until the log holds both
    let v: Value = loop {
        let v = s.get_json(&path).await;
        if v["series"].as_array().unwrap().len() == 2 {
            break v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert_eq!(v["agent"], "codex");
    assert_eq!(v["origin"], "aura");
    assert!(v["reason"].is_null());
    let nr: Vec<&str> = v["not_reported"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    // what nobody can know stays "not reported"; what aura derives (Codex's AGENTS.md files,
    // skills and prompts folders in an empty home: none of each, looked up) and estimates (the
    // messages) does not; Codex documents no compaction default
    for want in ["system_prompt", "autocompact", "mcp_tools", "deferred"] {
        assert!(nr.contains(&want), "{want} in {nr:?}");
    }
    for gone in ["memory_files", "skills", "slash_commands", "messages_split"] {
        assert!(!nr.contains(&gone), "{gone} not in {nr:?}");
    }
    assert_eq!(
        v["origins"],
        json!({"total": "agent", "window": "agent", "compaction": "none", "categories": "aura",
               "memory": "aura", "mcp": "aura", "skills": "aura", "agents": "none",
               "commands": "aura", "tools": "aura", "messages": "aura"})
    );
    let l = &v["latest"];
    // codex reports its own window (`modelContextWindow`) and total
    assert_eq!(
        (l["total"].clone(), l["max"].clone(), l["turn"].clone()),
        (json!(1020), json!(258_400), json!(2))
    );
    // the agent's own report first, then what aura filled in
    let src = l["source"].as_str().unwrap();
    assert!(
        src.starts_with("codex app-server") && src.contains(" + aura: "),
        "{src}"
    );
    let cats: Vec<(&str, u64)> = l["categories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["id"].as_str().unwrap(), c["tokens"].as_u64().unwrap()))
        .collect();
    // aura's stack: the messages it estimated, the rest of Codex's own total, the free space
    assert_eq!(cats.last(), Some(&("free_space", 257_380)), "{cats:?}");
    let used: u64 = cats[..cats.len() - 1].iter().map(|c| c.1).sum();
    assert_eq!(used, 1020, "{cats:?}");
    assert!(cats.iter().any(|c| c.0 == "messages"), "{cats:?}");
    assert_eq!(l["memory_files"], json!([]));
    assert_eq!(l["skills"], json!({"count": 0, "tokens": 0}));
    assert!(l["autocompact_threshold"].is_null());
    // the server's own count of the tool calls, by tool name, for two turns
    let calls: std::collections::BTreeMap<String, u64> = l["tool_calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap().to_string(),
                c["calls"].as_u64().unwrap(),
            )
        })
        .collect();
    for (name, n) in [
        ("shell", 1),
        ("apply_patch", 1),
        ("web_search", 2),
        ("mcp__fake_docs__read_page", 2),
        ("ns__lookup", 2),
    ] {
        assert_eq!(calls.get(name), Some(&n), "{name}: {calls:?}");
    }
    // the MCP tool call makes its server `used`
    let srv = l["mcp"]["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "fake_docs")
        .unwrap_or_else(|| panic!("{}", l["mcp"]));
    assert_eq!(
        (srv["status"].clone(), srv["tools"].clone()),
        (json!("used"), json!(1))
    );
    // the series: usage events give a point per turn
    assert_eq!(v["series"][1]["total"], 1020);
    // refresh stays Claude's: another agent has nothing to ask for
    let r = s
        .post(&format!("/api/v1/sessions/{id}/context/refresh"), json!({}))
        .await;
    assert_eq!(r.status(), 409);
    s.stop().await;
}

/// An ACP agent (Grok) gets the same view, with an empty `tool_calls`-by-kind count from its
/// tool kinds.
#[tokio::test]
async fn an_acp_agent_counts_its_tool_calls_by_kind() {
    let s = Srv::new(&[("grok", fake("agent_acp.py", "turn"))]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("grok", "bypass").await;
    prompt(&s, &id, "one").await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    let v: Value = s.get_json(&format!("/api/v1/sessions/{id}/context")).await;
    assert_eq!(
        (
            v["agent"].clone(),
            v["origin"].clone(),
            v["supported"].clone()
        ),
        (json!("grok"), json!("aura"), json!(true))
    );
    assert!(v["series"].is_array());
    // the events carry the kind as the tool name, and the count follows them
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    let kinds: Vec<&str> = ev["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "tool_call")
        .filter_map(|e| e["tool"].as_str())
        .collect();
    if !kinds.is_empty() {
        let calls = v["latest"]["tool_calls"]
            .as_array()
            .expect("latest with usage");
        assert_eq!(
            calls
                .iter()
                .map(|c| c["calls"].as_u64().unwrap())
                .sum::<u64>() as usize,
            kinds.len()
        );
    }
    s.stop().await;
}

/// The same guard as every other session route: no cookie, a hostile Origin, or no CSRF header is
/// refused, so a page of another origin cannot make the session spend a request.
#[tokio::test]
async fn the_routes_refuse_a_hostile_page() {
    let (s, id, _ws) = claude().await;
    let get = format!("/api/v1/sessions/{id}/context");
    let post = format!("/api/v1/sessions/{id}/context/refresh");
    let r = s.http.get(s.url(&get)).send().await.unwrap();
    assert_eq!(r.status(), 401, "no cookie");
    let r = s
        .http
        .get(s.url(&get))
        .header("Cookie", s.cookie())
        .header("Origin", HOSTILE)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let r = s
        .http
        .post(s.url(&post))
        .header("Cookie", s.cookie())
        .header("Origin", HOSTILE)
        .header("X-Aura", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "hostile Origin on the POST");
    let r = s
        .http
        .post(s.url(&post))
        .header("Cookie", s.cookie())
        .header("Origin", s.origin())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "no CSRF header");
    // the Host header of a DNS-rebinding page
    let r = s
        .http
        .get(s.url(&get))
        .header("Cookie", s.cookie())
        .header("Host", "evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "rebinding Host");
    s.stop().await;
}

/// Contract C2 on a real server: Grok reports only its total and window, so aura fills memory,
/// skills, MCP and the compaction line from the user's fake home and the session's repo, by
/// Grok's documented conventions, and names the source of every section. Nothing outside the
/// documented places is read: a planted symlink to a file outside the repo is skipped.
#[tokio::test]
async fn aura_fills_what_grok_does_not_report_from_its_own_conventions() {
    let user = tempfile::tempdir().unwrap();
    let u = std::fs::canonicalize(user.path()).unwrap();
    let put = |p: std::path::PathBuf, text: &str| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    put(u.join(".grok/AGENTS.md"), &"g".repeat(800));
    put(
        u.join(".grok/skills/commit/SKILL.md"),
        "---\nname: commit\ndescription: write the commit\n---\nbody",
    );
    put(
        u.join(".grok/config.toml"),
        "[mcp_servers.docs]\ncommand = 'x'\nenv = { K = 'FAKE-TOKEN-1' }\n",
    );
    put(u.join("outside.md"), "not the repo's");
    let home = u.clone();
    let s = Srv::with(&[("grok", fake("agent_acp.py", "turn"))], move |c| {
        c.claude_home = home
    })
    .await;
    put(s.repo().join("AGENTS.md"), &"r".repeat(400));
    #[cfg(unix)]
    std::os::unix::fs::symlink(u.join("outside.md"), s.repo().join("CLAUDE.md")).unwrap();
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("grok", "bypass").await;
    prompt(&s, &id, "one").await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    let path = format!("/api/v1/sessions/{id}/context");
    let v: Value = loop {
        let v: Value = s.get_json(&path).await;
        if !v["latest"].is_null() {
            break v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let l = &v["latest"];
    let mem: Vec<(&str, u64)> = l["memory_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["path"].as_str().unwrap(), m["tokens"].as_u64().unwrap()))
        .collect();
    assert_eq!(mem.len(), 2, "{mem:?}");
    assert_eq!(mem[0], ("~/.grok/AGENTS.md", 200));
    assert!(
        mem[1].0.ends_with("/AGENTS.md") && mem[1].1 == 100,
        "{mem:?}"
    );
    assert!(
        !v.to_string().contains("outside.md"),
        "the planted link is skipped"
    );
    assert_eq!(l["skills"]["count"], 1);
    let servers: Vec<&str> = l["mcp"]["servers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap())
        .collect();
    assert_eq!(servers, ["docs"]);
    assert!(!v.to_string().contains("FAKE-TOKEN"));
    // Grok's own numbers stay Grok's; its documented 85% rule gives the compaction line
    assert_eq!(
        (l["total"].clone(), l["max"].clone()),
        (json!(1234), json!(200_000))
    );
    assert_eq!(l["autocompact_threshold"], 170_000);
    let o = &v["origins"];
    for (k, want) in [
        ("total", "agent"),
        ("window", "agent"),
        ("compaction", "aura"),
        ("memory", "aura"),
        ("skills", "aura"),
        ("mcp", "aura"),
        ("categories", "aura"),
        ("messages", "aura"),
        ("tools", "aura"),
    ] {
        assert_eq!(o[k], want, "{k}: {o}");
    }
    let nr: Vec<&str> = v["not_reported"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    for gone in ["memory_files", "skills", "autocompact", "messages_split"] {
        assert!(!nr.contains(&gone), "{gone} is filled: {nr:?}");
    }
    // the stack adds up to Grok's own total
    let used: u64 = l["categories"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["kind"] == "used")
        .map(|c| c["tokens"].as_u64().unwrap())
        .sum();
    assert_eq!(used, 1234, "{}", l["categories"]);
    s.stop().await;
}

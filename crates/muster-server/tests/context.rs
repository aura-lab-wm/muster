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
    // the series: one point per API call (the fixture's turn makes two), the turn's last marked
    let pts = live["series"].as_array().unwrap();
    let shape: Vec<(u64, u64, bool)> = pts
        .iter()
        .map(|p| {
            (
                p["turn"].as_u64().unwrap(),
                p["call"].as_u64().unwrap(),
                p["end"] == true,
            )
        })
        .collect();
    assert_eq!(
        shape,
        [(1, 1, false), (1, 2, true), (2, 1, false), (2, 2, true)],
        "{live}"
    );
    assert!(pts.iter().all(|p| p["total"].as_u64().unwrap() > 0));
    // a point's cache read is its own call's (1000), not the turn's sum the result carries (2500)
    assert_eq!(pts[0]["cache_read"], 1000);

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

/// Every agent gets the same view: muster builds it for an agent that reports no breakdown, from
/// the usage events, the tool calls it counted and the agent's MCP config, and lists what the
/// agent does not report. Codex's MCP tool call shows as a used server.
#[tokio::test]
async fn another_agent_gets_the_same_view_built_by_muster() {
    let s = Srv::new(&[("codex", fake("agent_codex.py", "tools"))]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("codex", "bypass").await;
    let path = format!("/api/v1/sessions/{id}/context");
    // before any usage: the shape is there, the snapshot is not
    let v: Value = s.get_json(&path).await;
    assert_eq!(
        (v["supported"].clone(), v["origin"].clone()),
        (json!(true), json!("muster"))
    );
    assert!(v["latest"].is_null() && v["series"] == json!([]));
    prompt(&s, &id, "one").await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    prompt(&s, &id, "two").await;
    ws.until(|m| is_event(m, &id, "turn_end") && m["event"]["duration_ms"].is_number())
        .await;
    // the second turn end: wait until the log holds both
    // and Codex's own snapshot of that turn: it waits (≤1.5 s) for MCP status and skills answers
    // in flight, which this fake never sends. The first turn's snapshot has the same source, so
    // the second turn's point can be in the series while `latest` is still the first turn's.
    let mut tries = 0;
    let v: Value = loop {
        let v = s.get_json(&path).await;
        let snap = v["latest"]["source"]
            .as_str()
            .is_some_and(|x| x.starts_with("codex app-server"))
            && v["latest"]["turn"] == json!(2);
        if v["series"].as_array().unwrap().len() == 2 && snap {
            break v;
        }
        tries += 1;
        assert!(tries < 200, "no Codex snapshot after the second turn: {v}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert_eq!(v["agent"], "codex");
    assert_eq!(v["origin"], "muster");
    assert!(v["reason"].is_null());
    let nr: Vec<&str> = v["not_reported"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    // what nobody can know stays "not reported"; what muster derives (Codex's AGENTS.md files,
    // skills and prompts folders in an empty home: none of each, looked up) and estimates (the
    // messages) does not; the compaction line comes from Codex's own rule (9/10 of its raw window)
    for want in ["system_prompt", "mcp_tools", "deferred"] {
        assert!(nr.contains(&want), "{want} in {nr:?}");
    }
    for gone in ["memory_files", "skills", "slash_commands", "messages_split"] {
        assert!(!nr.contains(&gone), "{gone} not in {nr:?}");
    }
    assert_eq!(
        v["origins"],
        json!({"total": "agent", "window": "agent", "compaction": "muster", "categories": "muster",
               "memory": "muster", "mcp": "muster", "skills": "muster", "agents": "none",
               "commands": "muster", "tools": "muster", "messages": "muster"})
    );
    let l = &v["latest"];
    // codex reports its own window (`modelContextWindow`) and total
    assert_eq!(
        (l["total"].clone(), l["max"].clone(), l["turn"].clone()),
        (json!(1020), json!(258_400), json!(2))
    );
    // the agent's own report first, then what muster filled in
    let src = l["source"].as_str().unwrap();
    assert!(
        src.starts_with("codex app-server") && src.contains(" + muster: "),
        "{src}"
    );
    let cats: Vec<(&str, u64)> = l["categories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["id"].as_str().unwrap(), c["tokens"].as_u64().unwrap()))
        .collect();
    // muster's stack: the messages it estimated, the rest of Codex's own total, the free space up to
    // the compaction line, and the buffer above it
    let n = cats.len();
    assert_eq!(
        &cats[n - 2..],
        &[("free_space", 243_780), ("autocompact_buffer", 13_600)],
        "{cats:?}"
    );
    let used: u64 = cats[..n - 2].iter().map(|c| c.1).sum();
    assert_eq!(used, 1020, "{cats:?}");
    assert!(cats.iter().any(|c| c.0 == "messages"), "{cats:?}");
    assert_eq!(l["memory_files"], json!([]));
    assert_eq!(l["skills"], json!({"count": 0, "tokens": 0}));
    // Codex's rule: 9/10 of the raw window, which the reported 258,400 is 95% of
    assert_eq!(l["autocompact_threshold"], 244_800);
    // Each turn has a distinct shell and patch call. The duplicate shell start for each ID counts once.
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
        ("shell", 2),
        ("apply_patch", 2),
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
    // refresh works for Codex too: its driver asks Codex again (no turn)
    let r = s
        .post(&format!("/api/v1/sessions/{id}/context/refresh"), json!({}))
        .await;
    assert_eq!(r.status(), 202);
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
        (json!("grok"), json!("muster"), json!(true))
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
        .header("X-Muster", "1")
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

/// Contract C2 on a real server: Grok reports only its total and window, so muster fills memory,
/// skills, MCP and the compaction line from the user's fake home and the session's repo, by
/// Grok's documented conventions, and names the source of every section. Nothing outside the
/// documented places is read: a planted symlink to a file outside the repo is skipped.
#[tokio::test]
async fn muster_fills_what_grok_does_not_report_from_its_own_conventions() {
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
    put(
        u.join(".grok/agents/reviewer.md"),
        "---\ndescription: Review changes\n---\n",
    );
    put(
        u.join(".grok/commands/git/commit.toml"),
        "description = \"Prepare a commit\"\n",
    );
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
        (mem[1].0.ends_with("/AGENTS.md") || mem[1].0.ends_with("\\AGENTS.md")) && mem[1].1 == 100,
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
    for (kind, count, name) in [
        ("commands", "slash_commands", "git:commit"),
        ("agents", "agents", "reviewer"),
    ] {
        let list = s.get_json(&format!("{path}/item?kind={kind}")).await;
        assert_eq!(
            list["count"], l[count],
            "{kind} must use the visible context count"
        );
        assert_eq!(list["items"][0]["name"], name, "{kind}");
        let detail_kind = kind.trim_end_matches('s');
        let detail = s
            .get_json(&format!("{path}/item?kind={detail_kind}&name={name}"))
            .await;
        assert_eq!(detail["item"]["name"], name);
        assert!(detail["description"].is_string(), "{detail}");
    }
    let memory = s
        .get_json(&format!("{path}/item?kind=memory&name=~/.grok/AGENTS.md"))
        .await;
    assert_eq!(
        memory["content"].as_str().unwrap().trim_end(),
        "g".repeat(800)
    );
    let mcp = s.get_json(&format!("{path}/item?kind=mcp&name=docs")).await;
    assert_eq!(mcp["server"]["name"], "docs");
    assert_eq!(mcp["tools_known"], false);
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
        ("compaction", "muster"),
        ("memory", "muster"),
        ("skills", "muster"),
        ("mcp", "muster"),
        ("categories", "muster"),
        ("messages", "muster"),
        ("tools", "muster"),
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

/// The context grows live: a Claude turn of three API calls and two tool calls (the fixture's
/// `ctxlive` mode answers `get_context_usage` mid-turn, as the real claude does) gets breakdowns
/// DURING the turn, and the WebSocket carries `context` pushes with the new points before the
/// turn ends; the turn's end still gets its own breakdown, and the pushes rebuild the document.
#[tokio::test]
async fn the_view_grows_during_a_turn_and_is_pushed_over_the_websocket() {
    let mut argv = fake("agent_claude.py", "ctxlive");
    argv.extend(["".into(), "1.1".into()]);
    let s = Srv::new(&[("claude", argv)]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    let path = format!("/api/v1/sessions/{id}/context");
    let first = s.get_json(&path).await;
    prompt(&s, &id, "run ls then read a.txt").await;
    let seen = ws.until(|m| is_event(m, &id, "turn_end")).await;
    let mid_snaps = seen
        .iter()
        .filter(|m| is_event(m, &id, "context_usage"))
        .count();
    assert!(mid_snaps >= 2, "breakdowns during the turn: {mid_snaps}");
    let pushes: Vec<&Value> = seen
        .iter()
        .filter(|m| m["type"] == "context" && m["session"] == id.as_str())
        .collect();
    assert!(
        pushes.len() >= 3,
        "pushes during the turn: {}",
        pushes.len()
    );
    assert!(
        pushes.iter().any(|m| m["view"]["latest_in_turn"] == true),
        "a pushed view holds a mid-turn breakdown"
    );
    assert!(
        pushes.iter().all(|m| m["view"]["series"].is_null()),
        "the series travels as points, not whole"
    );
    // the breakdown travels only when it changed: the first push carries it, a push of a new
    // point alone does not
    assert!(pushes[0]["view"].get("latest").is_some());
    assert!(
        pushes
            .iter()
            .any(|m| m["view"].get("latest").is_none()
                && !m["points"].as_array().unwrap().is_empty()),
        "a point-only push leaves the breakdown out"
    );
    // the pushes rebuild the series the document has (points numbered `from` and up replace)
    let after = ws
        .until(|m| is_event(m, &id, "context_usage") && m["event"]["snapshot"]["total"] == 17_600)
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let mut series: Vec<Value> = first["series"].as_array().unwrap().clone();
    let mut rev = first["rev"].as_u64().unwrap();
    let mut more = vec![];
    let mut latest = first["latest"].clone();
    while let Ok(Ok(Some(Ok(m)))) = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        futures_util::StreamExt::next(&mut ws.0),
    )
    .await
    .map(Ok::<_, ()>)
    {
        if let tokio_tungstenite::tungstenite::Message::Text(t) = m {
            more.push(serde_json::from_str::<Value>(t.as_str()).unwrap());
        }
    }
    for m in seen.iter().chain(after.iter()).chain(more.iter()) {
        if m["type"] != "context" || m["session"] != id.as_str() {
            continue;
        }
        let from = m["from"].as_u64().unwrap();
        assert!(m["rev"].as_u64().unwrap() > rev, "revisions grow");
        rev = m["rev"].as_u64().unwrap();
        let last = series.last().map_or(0, |p| p["n"].as_u64().unwrap());
        assert!(
            from <= last + 1,
            "no point is skipped: from {from} after {last}"
        );
        series.retain(|p| p["n"].as_u64().unwrap() < from);
        series.extend(m["points"].as_array().unwrap().iter().cloned());
        if let Some(l) = m["view"].get("latest") {
            latest = l.clone();
        }
    }
    let v = s.get_json(&path).await;
    assert_eq!(
        Value::Array(series),
        v["series"],
        "the pushes rebuild the document"
    );
    assert_eq!(latest, v["latest"], "and its breakdown");
    let pts = v["series"].as_array().unwrap();
    assert_eq!(pts.len(), 3, "one point per API call: {v}");
    assert_eq!(pts[2]["end"], true);
    // the turn's end breakdown came after the turn (15.7k + Messages 1000 x turn 1 + 300 x 3 calls)
    assert_eq!(v["latest"]["total"], 17_600);
    assert_eq!(v["latest_in_turn"], false);
    assert_eq!(
        v["turn_tools"],
        json!([{"turn": 1, "calls": 2, "mcp_calls": 0}])
    );
    // the session's end is pushed (`live` turns false), and only once
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    ws.until(|m| {
        m["type"] == "context" && m["session"] == id.as_str() && m["view"]["live"] == false
    })
    .await;
    let mut again = 0;
    while let Ok(Some(Ok(m))) = tokio::time::timeout(
        std::time::Duration::from_millis(800),
        futures_util::StreamExt::next(&mut ws.0),
    )
    .await
    {
        if let tokio_tungstenite::tungstenite::Message::Text(t) = m {
            let m: Value = serde_json::from_str(t.as_str()).unwrap();
            again += usize::from(m["type"] == "context" && m["session"] == id.as_str());
        }
    }
    assert_eq!(again, 0, "no second push of the same end");
    s.stop().await;
}

/// Astra's case on a real server: a repo with 32 links to `.` in `.github/instructions/` and no
/// matching file. muster read what Copilot loads by itself on the session's event pump, at the
/// session's first context push, and that walk (32^6 listings) never ended: nothing more of the
/// session reached the WebSocket. The walk is bounded and runs off the pump now: the turn streams,
/// and the pushed view and the read both carry what muster found (the repo's AGENTS.md).
#[cfg(unix)]
#[test]
fn a_link_loop_in_the_repo_does_not_stop_the_session() {
    use std::sync::mpsc::RecvTimeoutError;
    let (tx, rx) = std::sync::mpsc::channel();
    // a runtime on its own thread: a hung pump fails the test by its timeout, it does not hang it
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let s = Srv::new(&[("copilot", fake("agent_acp.py", "turn"))]).await;
            let inst = s.repo().join(".github/instructions");
            std::fs::create_dir_all(&inst).unwrap();
            for i in 0..32 {
                std::os::unix::fs::symlink(".", inst.join(format!("l{i:02}"))).unwrap();
            }
            std::fs::write(s.repo().join("AGENTS.md"), "a".repeat(400)).unwrap();
            let mut ws = s.ws().await;
            let _ = ws.next().await;
            let id = s.start_session("copilot", "bypass").await;
            prompt(&s, &id, "one").await;
            let mut seen = ws.until(|m| is_event(m, &id, "turn_end")).await;
            let agents_md = |m: &Value| {
                m["type"] == "context"
                    && m["session"] == id.as_str()
                    && m["view"]["latest"]["memory_files"]
                        .as_array()
                        .is_some_and(|f| {
                            f.iter().any(|x| {
                                x["path"].as_str().is_some_and(|p| p.ends_with("AGENTS.md"))
                            })
                        })
            };
            if !seen.iter().any(agents_md) {
                seen.extend(ws.until(agents_md).await);
            }
            let push = seen.iter().find(|m| agents_md(m)).unwrap();
            assert_eq!(push["view"]["origins"]["memory"], "muster", "{push}");
            let v = s.get_json(&format!("/api/v1/sessions/{id}/context")).await;
            let mem = v["latest"]["memory_files"].as_array().unwrap();
            assert_eq!(mem.len(), 1, "{mem:?}");
            assert_eq!(mem[0]["tokens"], 100);
            s.stop().await;
        });
        let _ = tx.send(());
    });
    match rx.recv_timeout(std::time::Duration::from_secs(90)) {
        Ok(()) => {}
        Err(RecvTimeoutError::Timeout) => panic!("the session's events stopped: its pump hangs"),
        Err(RecvTimeoutError::Disconnected) => panic!("the scenario failed (its panic is above)"),
    }
}

#[tokio::test]
async fn antigravity_skills_drawer_uses_the_inventory_counted_by_context() {
    let s = Srv::new(&[("agy", fake("agent_acp.py", "turn"))]).await;
    let dir = s.home.path().join("user/.gemini/config/skills/commit");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: commit\ndescription: Prepare a commit\n---\n",
    )
    .unwrap();
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("agy", "bypass").await;
    prompt(&s, &id, "one").await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    let path = format!("/api/v1/sessions/{id}/context");
    let view = s.get_json(&path).await;
    let list = s.get_json(&format!("{path}/item?kind=skills")).await;
    assert_eq!(view["latest"]["skills"]["count"], 1, "{view}");
    assert_eq!(list["count"], view["latest"]["skills"], "{list}");
    assert_eq!(list["items"][0]["name"], "commit");
    assert_eq!(list["list_origin"], "muster");
    let detail = s
        .get_json(&format!("{path}/item?kind=skill&name=commit"))
        .await;
    assert_eq!(detail["description"], "Prepare a commit");
    assert_eq!(
        detail["item"]["path"],
        "~/.gemini/config/skills/commit/SKILL.md"
    );
    assert_eq!(list["items"][0]["path"], detail["item"]["path"]);
    assert!(
        list["items"][0]["loaded"].is_null(),
        "discovery cannot establish load state"
    );
    let s = s.restart(&[]).await;
    let archived = s.get_json(&format!("{path}/item?kind=skills")).await;
    assert_eq!(archived["items"], list["items"]);
    assert_eq!(archived["list_origin"], "muster");
    let entry = s
        .get_json(&format!("{path}/item?kind=skill&name=commit"))
        .await;
    assert_eq!(entry["description"], "Prepare a commit");
    s.stop().await;
}

#[tokio::test]
async fn compaction_inspection_is_identical_live_and_after_restart() {
    let agents = [("codex", fake("agent_codex.py", "compact"))];
    let s = Srv::new(&agents).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("codex", "bypass").await;
    let path = format!("/api/v1/sessions/{id}/context/compactions");
    assert_eq!(s.get_json(&path).await["events"], json!([]));
    prompt(&s, &id, "compact").await;
    ws.until(|m| is_event(m, &id, "context_usage") && m["event"]["snapshot"]["turn"] == 1)
        .await;
    let live = s.get_json(&path).await;
    let rows = live["events"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{live}");
    assert_eq!(rows[0]["kind"], "compaction");
    assert_eq!(rows[0]["after"], 9100);
    assert_eq!(rows[0]["after_source"], "observed");
    assert_eq!(rows[0]["removed"], json!([]));
    assert_eq!(rows[0]["retained"], json!([]));
    assert_eq!(live["incomplete"], false);
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    let s = s.restart(&agents).await;
    assert_eq!(s.get_json(&path).await, live);
    assert_eq!(
        s.get("/api/v1/sessions/nope/context/compactions")
            .await
            .status(),
        404
    );
    s.stop().await;
}

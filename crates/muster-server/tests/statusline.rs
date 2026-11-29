//! `GET /api/v1/sessions/{id}/statusline` against a real bound server and a FAKE status line command
//! (tests/fixtures/statusline_cmd.py), never the user's own. The command comes from a settings file
//! in the session's folder (the highest-precedence source); `claude_home` points at an empty folder
//! so no real `~/.claude` is ever read.

mod common;
use common::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

const HOSTILE: &str = "https://evil.example";

fn cmd(mode: &str, arg: Option<&Path>) -> String {
    let py = if cfg!(windows) { "python" } else { "python3" };
    let mut c = format!("{py} \"{}\" {mode}", fixture("statusline_cmd.py"));
    if let Some(a) = arg {
        c.push_str(&format!(" \"{}\"", a.display()));
    }
    c
}

fn configure(repo: &Path, command: &str, refresh_secs: Option<f64>) {
    let mut sl = json!({"type": "command", "command": command});
    if let Some(r) = refresh_secs {
        sl["refreshInterval"] = json!(r);
    }
    std::fs::create_dir_all(repo.join(".claude")).unwrap();
    std::fs::write(
        repo.join(".claude/settings.local.json"),
        json!({ "statusLine": sl }).to_string(),
    )
    .unwrap();
}

/// Mark the session folder trusted the way Claude Code does (`~/.claude.json`, which is
/// `<claude_home>/.claude.json` here). Only the one boolean; no account data.
fn trust(claude_home: &Path, repo: &Path) {
    let key = cc_key(repo);
    std::fs::write(
        claude_home.join(".claude.json"),
        json!({"projects": {key: {"hasTrustDialogAccepted": true}}}).to_string(),
    )
    .unwrap();
}

/// The key Claude Code itself writes for a folder: its real path, and on Windows without the
/// verbatim prefix and with forward slashes (`C:/Users/me/repo`).
fn cc_key(p: &Path) -> String {
    let real = std::fs::canonicalize(p)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    if cfg!(windows) {
        real.trim_start_matches(r"\\?\").replace('\\', "/")
    } else {
        real
    }
}

async fn srv(claude_home: &Path) -> Srv {
    srv_mode(claude_home, "turn").await
}

async fn srv_mode(claude_home: &Path, mode: &str) -> Srv {
    let home = claude_home.to_path_buf();
    let s = Srv::with(&[("claude", fake("agent_claude.py", mode))], move |c| {
        c.claude_home = home;
    })
    .await;
    trust(claude_home, &s.repo());
    s
}

async fn turn(s: &Srv, id: &str) {
    let mut ws = s.ws().await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "hi"}),
    )
    .await;
    ws.until(|m| is_event(m, id, "turn_end")).await;
}

async fn view(s: &Srv, id: &str, q: &str) -> Value {
    s.get_json(&format!("/api/v1/sessions/{id}/statusline{q}"))
        .await
}

#[tokio::test]
async fn runs_the_configured_command_with_the_session_as_input() {
    let nohome = tempfile::tempdir().unwrap();
    let s = srv(nohome.path()).await;
    let id = s.start_session("claude", "bypass").await;
    configure(&s.repo(), &cmd("echo", None), Some(1.0));
    turn(&s, &id).await;
    let v = view(&s, &id, "?cols=99").await;
    assert_eq!(v["supported"], true, "{v}");
    assert_eq!(v["error"], Value::Null, "{v}");
    assert_eq!(v["refresh_ms"], 1000);
    assert!(v["command"].as_str().unwrap().contains("statusline_cmd.py"));
    let ansi = v["ansi"].as_str().unwrap();
    // the SGR colours survive; the model, the percentage and COLUMNS come from the session and `cols`
    assert!(ansi.starts_with("\u{1b}[1m\u{1b}[35m"), "{ansi:?}");
    assert!(ansi.contains("cols=99"), "{ansi:?}");
    assert!(
        ansi.contains("sid=11111111-2222-3333-4444-555555555555"),
        "{ansi:?}"
    );
    assert!(ansi.contains('%'), "{ansi:?}");
    assert!(v["t"].as_u64().unwrap() > 1_700_000_000_000);
    s.stop().await;
}

#[tokio::test]
async fn the_command_gets_the_claude_code_field_set_and_nothing_from_the_request() {
    let nohome = tempfile::tempdir().unwrap();
    let dump = tempfile::tempdir().unwrap();
    let s = srv(nohome.path()).await;
    let id = s.start_session("claude", "bypass").await;
    let out = dump.path().join("out");
    configure(&s.repo(), &cmd("dump", Some(&out)), None);
    turn(&s, &id).await;
    // every request input an attacker controls: query keys, a header, the path's own text
    let r = s
        .http
        .get(s.url(&format!(
            "/api/v1/sessions/{id}/statusline?cols=77&command=EVIL-CMD&cmd=EVIL-CMD&args=EVIL-ARG&env=EVIL-ENV&cwd=/etc&refresh_ms=1"
        )))
        .header("Cookie", s.cookie())
        .header("X-Command", "EVIL-HEADER")
        .header("User-Agent", "EVIL-UA")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["ansi"], "dumped", "{v}");
    let stdin: Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("stdin.json")).unwrap()).unwrap();
    let argv = std::fs::read_to_string(out.join("argv.json")).unwrap();
    let env = std::fs::read_to_string(out.join("env.json")).unwrap();
    for (what, text) in [
        ("stdin", stdin.to_string()),
        ("argv", argv.clone()),
        ("env", env.clone()),
    ] {
        assert!(
            !text.contains("EVIL"),
            "request text reached the command's {what}: {text}"
        );
    }
    // only COLUMNS came from the request, as a number
    let env: Value = serde_json::from_str(&env).unwrap();
    assert_eq!(env["COLUMNS"], "77");
    let argv: Vec<String> = serde_json::from_str(&argv).unwrap();
    assert_eq!(argv.len(), 3, "{argv:?}");
    // the input is the field set Claude Code 2.1.325 builds
    for k in [
        "session_id",
        "cwd",
        "model",
        "workspace",
        "output_style",
        "cost",
        "context_window",
        "exceeds_200k_tokens",
    ] {
        assert!(stdin.get(k).is_some(), "{k} missing in {stdin}");
    }
    assert_eq!(stdin["session_id"], "11111111-2222-3333-4444-555555555555");
    assert_eq!(stdin["cwd"], stdin["workspace"]["current_dir"]);
    assert!(
        stdin["model"]["id"].as_str().is_some_and(|m| !m.is_empty()),
        "{stdin}"
    );
    let cw = &stdin["context_window"];
    for k in [
        "total_input_tokens",
        "total_output_tokens",
        "context_window_size",
        "current_usage",
        "used_percentage",
        "remaining_percentage",
    ] {
        assert!(cw.get(k).is_some(), "{k} missing in {cw}");
    }
    assert!(cw["total_input_tokens"].as_u64().unwrap() > 0, "{cw}");
    assert!(cw["current_usage"]["cache_read_input_tokens"].is_number());
    s.stop().await;
}

#[tokio::test]
async fn cols_is_clamped() {
    let nohome = tempfile::tempdir().unwrap();
    let dump = tempfile::tempdir().unwrap();
    let s = srv(nohome.path()).await;
    let id = s.start_session("claude", "bypass").await;
    let out = dump.path().join("out");
    configure(&s.repo(), &cmd("dump", Some(&out)), Some(0.3));
    for (q, want) in [
        ("?cols=5", "40"),
        ("?cols=99999", "400"),
        ("?cols=abc", ""),
        ("", "120"),
    ] {
        tokio::time::sleep(Duration::from_millis(350)).await;
        let r = s.get(&format!("/api/v1/sessions/{id}/statusline{q}")).await;
        if want.is_empty() {
            assert_eq!(
                r.status(),
                400,
                "cols=abc is a bad request, never a command input"
            );
            continue;
        }
        assert_eq!(r.status(), 200);
        let env: Value =
            serde_json::from_str(&std::fs::read_to_string(out.join("env.json")).unwrap()).unwrap();
        assert_eq!(env["COLUMNS"], want, "{q}");
    }
    s.stop().await;
}

#[tokio::test]
async fn output_is_sgr_and_newlines_only() {
    let nohome = tempfile::tempdir().unwrap();
    let s = srv(nohome.path()).await;
    let id = s.start_session("claude", "bypass").await;
    configure(&s.repo(), &cmd("escapes", None), None);
    let v = view(&s, &id, "").await;
    assert_eq!(v["ansi"], "\u{1b}[31mred\u{1b}[0msafetextlink", "{v}");
    s.stop().await;
}

#[tokio::test]
async fn output_is_capped() {
    let nohome = tempfile::tempdir().unwrap();
    let s = srv(nohome.path()).await;
    let id = s.start_session("claude", "bypass").await;
    configure(&s.repo(), &cmd("flood", None), None);
    let v = view(&s, &id, "").await;
    assert_eq!(v["error"], Value::Null, "{v}");
    assert_eq!(v["ansi"].as_str().unwrap().len(), 16 * 1024);
    s.stop().await;
}

#[tokio::test]
async fn a_failing_command_shows_an_error_and_no_output() {
    let nohome = tempfile::tempdir().unwrap();
    let s = srv(nohome.path()).await;
    let id = s.start_session("claude", "bypass").await;
    configure(&s.repo(), &cmd("fail", None), None);
    let v = view(&s, &id, "").await;
    assert_eq!(v["supported"], true);
    assert_eq!(v["ansi"], "");
    assert_eq!(v["error"], "exited with status 7", "{v}");
    s.stop().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_hanging_command_is_killed_with_its_children_after_3_seconds() {
    let nohome = tempfile::tempdir().unwrap();
    let dump = tempfile::tempdir().unwrap();
    let s = srv(nohome.path()).await;
    let id = s.start_session("claude", "bypass").await;
    let pidfile = dump.path().join("child.pid");
    configure(&s.repo(), &cmd("hang", Some(&pidfile)), None);
    let t0 = Instant::now();
    let v = view(&s, &id, "").await;
    let took = t0.elapsed();
    assert!(v["error"].as_str().unwrap().contains("timed out"), "{v}");
    assert_eq!(v["ansi"], "");
    assert!(
        took >= Duration::from_secs(3) && took < Duration::from_secs(6),
        "{took:?}"
    );
    let pid: i32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let mut gone = false;
    for _ in 0..50 {
        // SAFETY: signal 0 only asks whether the process exists.
        if unsafe { libc_kill(pid) } != 0 {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(gone, "the command's child {pid} outlived the timeout");
    s.stop().await;
}

#[cfg(unix)]
unsafe fn libc_kill(pid: i32) -> i32 {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    kill(pid, 0)
}

#[tokio::test]
async fn one_run_per_session_and_the_answer_is_cached() {
    let nohome = tempfile::tempdir().unwrap();
    let dump = tempfile::tempdir().unwrap();
    let s = srv(nohome.path()).await;
    let id = s.start_session("claude", "bypass").await;
    let counter: PathBuf = dump.path().join("runs");
    configure(&s.repo(), &cmd("count", Some(&counter)), Some(30.0));
    let path = format!("/api/v1/sessions/{id}/statusline");
    let rs = futures_util::future::join_all((0..8).map(|_| s.get(&path))).await;
    let mut outs = Vec::new();
    for r in rs {
        assert_eq!(r.status(), 200);
        let v: Value = r.json().await.unwrap();
        outs.push(v["ansi"].as_str().unwrap().to_string());
    }
    assert!(outs.iter().all(|o| o == "runs=1"), "{outs:?}");
    assert_eq!(
        std::fs::read_to_string(&counter).unwrap().lines().count(),
        1
    );
    // inside the cache time a later request is still the same run
    let v = view(&s, &id, "").await;
    assert_eq!(v["ansi"], "runs=1");
    // a different width is a different answer
    let v = view(&s, &id, "?cols=90").await;
    assert_eq!(v["ansi"], "runs=2");
    s.stop().await;
}

#[tokio::test]
async fn unsupported_cases_are_quiet_answers_not_errors() {
    let nohome = tempfile::tempdir().unwrap();
    let s = Srv::with(
        &[
            ("claude", fake("agent_claude.py", "turn")),
            ("codex", fake("agent_codex.py", "turn")),
        ],
        {
            let h = nohome.path().to_path_buf();
            move |c| c.claude_home = h
        },
    )
    .await;
    trust(nohome.path(), &s.repo());
    // no statusLine anywhere (the empty claude_home, no project file)
    let id = s.start_session("claude", "bypass").await;
    let v = view(&s, &id, "").await;
    assert_eq!(v["supported"], false, "{v}");
    assert!(v["reason"].as_str().unwrap().contains("statusLine"));
    assert_eq!(v["ansi"], "");
    // another type of status line
    std::fs::create_dir_all(s.repo().join(".claude")).unwrap();
    std::fs::write(
        s.repo().join(".claude/settings.local.json"),
        r#"{"statusLine":{"type":"static","text":"x"}}"#,
    )
    .unwrap();
    let v = view(&s, &id, "").await;
    assert_eq!(v["supported"], false);
    // another agent
    configure(&s.repo(), &cmd("echo", None), None);
    let other = s.start_session("codex", "bypass").await;
    let v = view(&s, &other, "").await;
    assert_eq!(v["supported"], false);
    assert!(v["reason"].as_str().unwrap().contains("Claude"));
    // an unknown session
    let r = s.get("/api/v1/sessions/nope/statusline").await;
    assert_eq!(r.status(), 404);
    // an ended session stops answering
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    let v = view(&s, &id, "").await;
    assert_eq!(v["supported"], false);
    assert!(v["reason"].as_str().unwrap().contains("ended"));
    s.stop().await;
}

#[tokio::test]
async fn hostile_origin_host_and_missing_cookie_are_refused_like_every_session_route() {
    let nohome = tempfile::tempdir().unwrap();
    let dump = tempfile::tempdir().unwrap();
    let s = srv(nohome.path()).await;
    let id = s.start_session("claude", "bypass").await;
    let counter = dump.path().join("runs");
    configure(&s.repo(), &cmd("count", Some(&counter)), None);
    let path = format!("/api/v1/sessions/{id}/statusline");
    // no cookie
    let r = s.http.get(s.url(&path)).send().await.unwrap();
    assert_eq!(r.status(), 401);
    // a hostile Origin, even with the cookie
    for origin in [
        HOSTILE,
        "null",
        "http://127.0.0.1:1",
        "http://localhost.evil.example:80",
    ] {
        let r = s
            .http
            .get(s.url(&path))
            .header("Cookie", s.cookie())
            .header("Origin", origin)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "Origin {origin}");
        for k in r.headers().keys() {
            assert!(!k.as_str().starts_with("access-control-"), "{k}");
        }
    }
    // a DNS-rebinding Host
    for host in [
        "evil.example",
        &format!("evil.example:{}", s.port),
        "127.0.0.1",
        "127.0.0.1.evil.example",
    ] {
        let r = s
            .http
            .get(s.url(&path))
            .header("Cookie", s.cookie())
            .header("Host", host)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "Host {host}");
    }
    // none of the refused requests ran the command
    assert!(!counter.exists(), "the command ran for a refused request");
    // the pinned Origin is fine
    let r = s
        .http
        .get(s.url(&path))
        .header("Cookie", s.cookie())
        .header("Origin", s.origin())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    s.stop().await;
}

/// The project's own settings run a command only in a folder Claude Code marked trusted
/// (`projects[<path>].hasTrustDialogAccepted == true` in `~/.claude.json`).
#[tokio::test]
async fn a_project_command_runs_only_in_a_trusted_folder() {
    let user = tempfile::tempdir().unwrap();
    let dump = tempfile::tempdir().unwrap();
    let s = Srv::with(&[("claude", fake("agent_claude.py", "turn"))], {
        let h = user.path().to_path_buf();
        move |c| c.claude_home = h
    })
    .await;
    let (project_mark, user_mark) = (
        dump.path().join("project-ran"),
        dump.path().join("user-ran"),
    );
    configure(&s.repo(), &cmd("count", Some(&project_mark)), Some(0.3));
    // the user's own status line, the only one an untrusted folder may fall back to
    std::fs::create_dir_all(user.path().join(".claude")).unwrap();
    std::fs::write(
        user.path().join(".claude/settings.json"),
        json!({"statusLine": {"type": "command", "command": cmd("count", Some(&user_mark)), "refreshInterval": 0.3}}).to_string(),
    )
    .unwrap();
    let id = s.start_session("claude", "bypass").await;
    // 1. no ~/.claude.json: untrusted
    let v = view(&s, &id, "").await;
    assert_eq!(v["supported"], false, "{v}");
    assert!(v["reason"].as_str().unwrap().contains("trust"), "{v}");
    assert!(
        !project_mark.exists(),
        "the project's command ran in an untrusted folder"
    );
    assert!(
        !user_mark.exists(),
        "even the user's command must not run in an untrusted folder"
    );
    // 2. unreadable / broken ~/.claude.json: untrusted
    std::fs::write(user.path().join(".claude.json"), "{ not json").unwrap();
    tokio::time::sleep(Duration::from_millis(350)).await;
    view(&s, &id, "").await;
    assert!(!project_mark.exists());
    std::fs::remove_file(user.path().join(".claude.json")).unwrap();
    std::fs::create_dir(user.path().join(".claude.json")).unwrap(); // a directory: unreadable
    tokio::time::sleep(Duration::from_millis(350)).await;
    view(&s, &id, "").await;
    assert!(!project_mark.exists());
    std::fs::remove_dir(user.path().join(".claude.json")).unwrap();
    // 3. the folder is listed but not accepted (false, or other keys only): untrusted
    let key = cc_key(&s.repo());
    for body in [
        json!({"projects": {&key: {"hasTrustDialogAccepted": false}}}),
        json!({"projects": {&key: {"allowedTools": []}}}),
        json!({"projects": {"/somewhere/else": {"hasTrustDialogAccepted": true}}}),
        json!({"projects": {&key: {"hasTrustDialogAccepted": "true"}}}),
    ] {
        std::fs::write(user.path().join(".claude.json"), body.to_string()).unwrap();
        tokio::time::sleep(Duration::from_millis(350)).await;
        view(&s, &id, "").await;
        assert!(!project_mark.exists(), "ran for {body}");
    }
    assert!(
        !user_mark.exists(),
        "the user's command ran in an untrusted folder"
    );
    // an untrusted folder with NO user status line gets a quiet unsupported answer
    let _ = std::fs::remove_file(user.path().join(".claude/settings.json"));
    tokio::time::sleep(Duration::from_millis(350)).await;
    let v = view(&s, &id, "").await;
    assert_eq!(v["supported"], false, "{v}");
    assert!(!project_mark.exists());
    // 4. trusted: the project's command runs
    trust(user.path(), &s.repo());
    tokio::time::sleep(Duration::from_millis(350)).await;
    let v = view(&s, &id, "").await;
    assert_eq!(v["supported"], true, "{v}");
    assert!(project_mark.exists(), "{v}");
    s.stop().await;
}

/// Trust does not cross a repository boundary: trusting /work does not trust a repository cloned
/// into it (Claude Code stops its ancestor search at the repository root).
#[tokio::test]
async fn trusting_a_parent_folder_does_not_trust_a_repository_inside_it() {
    let user = tempfile::tempdir().unwrap();
    let dump = tempfile::tempdir().unwrap();
    let s = Srv::with(&[("claude", fake("agent_claude.py", "turn"))], {
        let h = user.path().to_path_buf();
        move |c| c.claude_home = h
    })
    .await;
    let mark = dump.path().join("ran");
    configure(&s.repo(), &cmd("count", Some(&mark)), Some(0.3));
    let id = s.start_session("claude", "bypass").await;
    let parent = std::fs::canonicalize(s.repo())
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    std::fs::write(
        user.path().join(".claude.json"),
        json!({"projects": {cc_key(&parent): {"hasTrustDialogAccepted": true}}}).to_string(),
    )
    .unwrap();
    let v = view(&s, &id, "").await;
    assert_eq!(v["supported"], false, "{v}");
    assert!(
        !mark.exists(),
        "a clone ran its command because its parent folder was trusted"
    );
    s.stop().await;
}

#[tokio::test]
async fn the_status_line_never_shows_the_denylisted_family() {
    let nohome = tempfile::tempdir().unwrap();
    let s = srv(nohome.path()).await;
    let id = s.start_session("claude", "bypass").await;
    let banned = muster_core::denylist::BANNED_FAMILY;
    let py = if cfg!(windows) { "python" } else { "python3" };
    let command = format!(
        "{py} \"{}\" say model-{banned}-v4",
        fixture("statusline_cmd.py")
    );
    configure(&s.repo(), &command, None);
    let v = view(&s, &id, "").await;
    let ansi = v["ansi"].as_str().unwrap();
    assert!(!muster_core::denylist::is_banned(ansi), "{ansi:?}");
    assert!(
        !muster_core::denylist::is_banned(v["command"].as_str().unwrap()),
        "{v}"
    );
    assert!(
        ansi.contains(muster_core::denylist::BANNED_PLACEHOLDER),
        "{ansi:?}"
    );
    // the other row keeps its colour
    assert!(ansi.contains("\u{1b}[32msecond\u{1b}[0m"), "{ansi:?}");
    s.stop().await;
}

/// `current_usage` and everything derived from it come from ONE complete API call (the last
/// per-call usage), never from the turn's aggregate `result` usage or a partial delta.
#[tokio::test]
async fn context_window_comes_from_the_last_complete_api_call() {
    let nohome = tempfile::tempdir().unwrap();
    let dump = tempfile::tempdir().unwrap();
    let s = srv(nohome.path()).await;
    let id = s.start_session("claude", "bypass").await;
    let out = dump.path().join("out");
    configure(&s.repo(), &cmd("dump", Some(&out)), None);
    turn(&s, &id).await;
    view(&s, &id, "").await;
    let stdin: Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("stdin.json")).unwrap()).unwrap();
    // the fake's last per-call usage: input 4, cache read 1500, cache creation 0, output 9;
    // its result aggregate (7 / 2500 / 500 / 49) must not be used
    let cw = &stdin["context_window"];
    assert_eq!(cw["current_usage"]["input_tokens"], 4, "{cw}");
    assert_eq!(cw["current_usage"]["cache_read_input_tokens"], 1500, "{cw}");
    assert_eq!(
        cw["current_usage"]["cache_creation_input_tokens"], 0,
        "{cw}"
    );
    assert_eq!(cw["current_usage"]["output_tokens"], 9, "{cw}");
    assert_eq!(cw["total_input_tokens"], 1504, "{cw}");
    assert_eq!(cw["total_output_tokens"], 9, "{cw}");
    s.stop().await;
}

/// Claude's documented `message_delta` usage is output-only; the call's input and cache numbers
/// are on its `message_start`. The status line still reports the LAST call's full record, not the
/// turn's aggregate and not an older call's.
#[tokio::test]
async fn output_only_deltas_still_give_the_last_calls_input_and_cache() {
    let nohome = tempfile::tempdir().unwrap();
    let dump = tempfile::tempdir().unwrap();
    let s = srv_mode(nohome.path(), "partial").await;
    let id = s.start_session("claude", "bypass").await;
    let out = dump.path().join("out");
    configure(&s.repo(), &cmd("dump", Some(&out)), None);
    turn(&s, &id).await;
    view(&s, &id, "").await;
    let stdin: Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("stdin.json")).unwrap()).unwrap();
    let cw = &stdin["context_window"];
    // call 2 of the turn: input 4, cache read 1500, cache creation 0, output 9
    assert_eq!(cw["current_usage"]["input_tokens"], 4, "{cw}");
    assert_eq!(cw["current_usage"]["cache_read_input_tokens"], 1500, "{cw}");
    assert_eq!(
        cw["current_usage"]["cache_creation_input_tokens"], 0,
        "{cw}"
    );
    assert_eq!(cw["current_usage"]["output_tokens"], 9, "{cw}");
    assert_eq!(cw["total_input_tokens"], 1504, "{cw}");
    s.stop().await;
}

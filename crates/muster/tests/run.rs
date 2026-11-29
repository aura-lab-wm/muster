//! `muster run`, `muster chat`, `muster undo` and `muster sessions`, the binary against fake agents.
//! Each child gets its fixture arguments and its own MUSTER_HOME; nothing is process-global.

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

/// The interpreter of the fixture agents: `python3` on Unix, `python` on Windows runners.
fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

fn argv(script: &str, mode: &str) -> String {
    serde_json::json!([python(), fixture(script), mode]).to_string()
}

fn muster(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_muster"));
    c.env("MUSTER_HOME", home);
    // never read the real Codex account from a test (no app-server is started)
    c.env("MUSTER_CODEX_RATE_LIMITS", "off");
    c
}

fn events(stdout: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(stdout)
        .lines()
        .map(|l| {
            serde_json::from_str(l).unwrap_or_else(|e| panic!("not an event line: {l:?}: {e}"))
        })
        .collect()
}

fn types(evs: &[Value]) -> Vec<&str> {
    evs.iter().map(|e| e["type"].as_str().unwrap()).collect()
}

fn run_fake(
    home: &Path,
    agent: &str,
    script: &str,
    mode: &str,
    extra: &[&str],
) -> std::process::Output {
    muster(home)
        .args([
            "run",
            agent,
            "--json",
            "--prompt",
            "Reply with exactly: pong",
            "--cwd",
        ])
        .arg(home)
        .args(["--test-argv", &argv(script, mode)])
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn run_json_streams_a_whole_turn_for_every_driver() {
    for (agent, script) in [
        ("grok", "agent_acp.py"),
        ("claude", "agent_claude.py"),
        ("codex", "agent_codex.py"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let o = run_fake(home.path(), agent, script, "turn", &[]);
        assert!(
            o.status.success(),
            "{agent}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        let evs = events(&o.stdout);
        let t = types(&evs);
        for want in ["session_started", "chunk", "usage", "turn_end", "exited"] {
            assert!(t.contains(&want), "{agent} lacks {want}: {t:?}");
        }
        assert_eq!(t.last(), Some(&"exited"));
        let sid = evs[0]["session"].as_str().unwrap();
        assert!(evs.iter().all(|e| e["session"] == sid && e["t"].is_u64()));
        // a summary with the event counts goes to stderr, never stdout
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(
            err.contains("muster: summary") && err.contains("\"turn_end\":1"),
            "{err}"
        );
        // one turn row, no conversation text
        let turns = std::fs::read_to_string(home.path().join("turns.jsonl")).unwrap();
        assert_eq!(turns.lines().count(), 1);
        assert!(!turns.contains("pong"));
    }
}

#[test]
fn plain_mode_prints_the_agent_text_on_stdout_only() {
    let home = tempfile::tempdir().unwrap();
    let o = muster(home.path())
        .args(["run", "grok", "--prompt", "x", "--cwd"])
        .arg(home.path())
        .args(["--test-argv", &argv("agent_acp.py", "turn")])
        .output()
        .unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "pong\nline2\ndone\n");
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("[tool] ls -la") && err.contains("[turn end: end_turn"),
        "{err}"
    );
}

#[test]
fn bypass_auto_allows_and_logs_the_policy_decision() {
    let home = tempfile::tempdir().unwrap();
    let o = run_fake(home.path(), "grok", "agent_acp.py", "perm", &[]);
    assert!(o.status.success());
    let evs = events(&o.stdout);
    let d = evs
        .iter()
        .find(|e| e["type"] == "permission_decided")
        .unwrap();
    assert_eq!(
        (d["by"].as_str(), d["option"].as_str()),
        (Some("policy"), Some("allow_once"))
    );
}

struct Live {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Live {
    fn spawn(mut c: Command) -> Live {
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        Live { child, lines: rx }
    }

    fn send(&mut self, line: &str) {
        let i = self.child.stdin.as_mut().unwrap();
        writeln!(i, "{line}").unwrap();
        i.flush().unwrap();
    }

    /// Lines until one is an event of this type.
    fn until(&mut self, ty: &str) -> Vec<Value> {
        let mut v = Vec::new();
        loop {
            let l = self
                .lines
                .recv_timeout(Duration::from_secs(20))
                .unwrap_or_else(|_| panic!("timeout waiting for {ty}; got {v:?}"));
            let e: Value = serde_json::from_str(&l).unwrap();
            let hit = e["type"] == ty;
            v.push(e);
            if hit {
                return v;
            }
        }
    }

    fn wait(&mut self, within: Duration) -> std::process::ExitStatus {
        let end = Instant::now() + within;
        loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                return s;
            }
            assert!(
                Instant::now() < end,
                "muster did not exit within {within:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn ask_waits_for_a_permission_response_on_stdin() {
    let home = tempfile::tempdir().unwrap();
    let mut c = muster(home.path());
    c.args(["run", "grok", "--json", "--ask", "--prompt", "x", "--cwd"])
        .arg(home.path())
        .args(["--test-argv", &argv("agent_acp.py", "perm")]);
    let mut l = Live::spawn(c);
    let seen = l.until("permission_request");
    let id = seen.last().unwrap()["id"].as_str().unwrap().to_string();
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        l.child.try_wait().unwrap().is_none(),
        "muster must wait for the answer"
    );
    assert!(
        l.lines.try_recv().is_err(),
        "nothing moves while the request is open"
    );
    l.send(&format!(
        r#"{{"type":"permission","id":"{id}","option":"reject_once"}}"#
    ));
    let rest = l.until("exited");
    let d = rest
        .iter()
        .find(|e| e["type"] == "permission_decided")
        .unwrap();
    assert_eq!(
        (d["by"].as_str(), d["option"].as_str()),
        (Some("user"), Some("reject_once"))
    );
    assert!(rest.iter().any(|e| e["text"] == "chose:no-once"));
    assert!(l.wait(Duration::from_secs(5)).success());
}

#[test]
fn a_child_that_dies_mid_turn_fails_the_run_within_two_seconds() {
    // The clock starts at the agent's one chunk (it dies right after it), so the budget
    // measures how fast muster notices the death, not how long muster and Python take to start
    // (over 2 s on a cold Windows runner).
    let home = tempfile::tempdir().unwrap();
    let mut c = muster(home.path());
    c.args(["run", "grok", "--json", "--prompt", "x", "--cwd"])
        .arg(home.path())
        .args(["--test-argv", &argv("agent_acp.py", "crash")]);
    let mut l = Live::spawn(c);
    let mut evs = l.until("chunk");
    let t = Instant::now();
    evs.extend(l.until("exited"));
    let st = l.wait(Duration::from_secs(2));
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert_eq!(st.code(), Some(1));
    let t = types(&evs);
    assert!(
        t.contains(&"error") && t.last() == Some(&"exited") && !t.contains(&"turn_end"),
        "{t:?}"
    );
}

// Unix: `kill -9` of the exact recorded pid; the exit event carries signal 9.
#[cfg(unix)]
#[test]
fn killing_the_child_from_outside_mid_turn_does_not_hang_the_run() {
    let home = tempfile::tempdir().unwrap();
    let mut c = muster(home.path());
    c.args(["run", "grok", "--json", "--prompt", "x", "--cwd"])
        .arg(home.path())
        .args(["--test-argv", &argv("agent_acp.py", "hang")]);
    let mut l = Live::spawn(c);
    l.until("chunk"); // the turn is under way
    let rows = std::fs::read_to_string(home.path().join("launches.jsonl")).unwrap();
    let pid = serde_json::from_str::<Value>(rows.lines().next().unwrap()).unwrap()["pid"]
        .as_u64()
        .unwrap();
    let t = Instant::now();
    // the exact pid muster recorded, nothing else
    assert!(Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .unwrap()
        .success());
    let rest = l.until("exited");
    let st = l.wait(Duration::from_secs(2));
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert!(!st.success());
    let exited = rest.last().unwrap();
    assert_eq!(exited["signal"], 9);
    assert!(rest.iter().any(|e| e["type"] == "error"));
}

// Windows counterpart: `taskkill /F` of the exact recorded pid (no signals exist; the exit
// code is 1), and the run must still end quickly with an error event.
#[cfg(windows)]
#[test]
fn killing_the_child_from_outside_mid_turn_does_not_hang_the_run() {
    let home = tempfile::tempdir().unwrap();
    let mut c = muster(home.path());
    c.args(["run", "grok", "--json", "--prompt", "x", "--cwd"])
        .arg(home.path())
        .args(["--test-argv", &argv("agent_acp.py", "hang")]);
    let mut l = Live::spawn(c);
    l.until("chunk");
    let rows = std::fs::read_to_string(home.path().join("launches.jsonl")).unwrap();
    let pid = serde_json::from_str::<Value>(rows.lines().next().unwrap()).unwrap()["pid"]
        .as_u64()
        .unwrap();
    let t = Instant::now();
    assert!(Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .status()
        .unwrap()
        .success());
    let rest = l.until("exited");
    let st = l.wait(Duration::from_secs(5));
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    assert!(!st.success());
    assert!(rest.iter().any(|e| e["type"] == "error"));
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{args:?}");
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn read(p: PathBuf) -> Option<String> {
    std::fs::read_to_string(p).ok()
}

#[test]
fn edit_then_undo_then_redo_through_the_cli() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(repo.path().join("a.txt"), "one\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);

    let o = muster(home.path())
        .args(["run", "grok", "--json", "--prompt", "edit", "--cwd"])
        .arg(repo.path())
        .args(["--test-argv", &argv("agent_acp.py", "edit")])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let sid = events(&o.stdout)[0]["session"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(read(repo.path().join("a.txt")).unwrap(), "agent edit\n");

    let o = muster(home.path())
        .args(["sessions", "--json"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let s = &v["sessions"][0];
    assert_eq!(s["session"], sid.as_str());
    assert_eq!(s["turns"].as_array().unwrap().len(), 1);
    let labels: Vec<_> = s["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["1", "1-end"]);
    assert!(s["snapshots"][0]["ref"]
        .as_str()
        .unwrap()
        .starts_with(&format!("refs/muster/{sid}/")));

    // undo: back to the state before the turn
    let o = muster(home.path())
        .args(["undo", &sid, "1", "--json"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let u: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(read(repo.path().join("a.txt")).unwrap(), "one\n");
    assert!(read(repo.path().join("new.txt")).is_none());
    // redo
    let redo = u["redo_with"].as_str().unwrap().to_string();
    assert_eq!(redo, format!("muster undo {sid} undo-1"));
    let o = muster(home.path())
        .args(["undo", &sid, "undo-1"])
        .output()
        .unwrap();
    assert!(o.status.success());
    assert_eq!(read(repo.path().join("a.txt")).unwrap(), "agent edit\n");
    assert_eq!(read(repo.path().join("new.txt")).unwrap(), "created\n");

    // the user's own edit is protected unless forced
    std::fs::write(repo.path().join("a.txt"), "mine\n").unwrap();
    let o = muster(home.path())
        .args(["undo", &sid, "1"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("--force"));
    assert_eq!(read(repo.path().join("a.txt")).unwrap(), "mine\n");
    assert!(muster(home.path())
        .args(["undo", &sid, "1", "--force"])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(git(repo.path(), &["log", "--oneline"]).lines().count(), 1);
}

#[test]
fn chat_runs_two_turns_over_stdin_and_closes() {
    let home = tempfile::tempdir().unwrap();
    let mut c = muster(home.path());
    c.args(["chat", "claude", "--json", "--cwd"])
        .arg(home.path())
        .args(["--test-argv", &argv("agent_claude.py", "turn")]);
    let mut l = Live::spawn(c);
    l.send(r#"{"type":"prompt","text":"one"}"#);
    l.until("turn_end");
    l.send(r#"{"type":"prompt","text":"two"}"#);
    l.until("turn_end");
    l.send(r#"{"type":"close"}"#);
    let rest = l.until("exited");
    assert_eq!(rest.last().unwrap()["code"], 0);
    assert!(l.wait(Duration::from_secs(5)).success());
    let turns = std::fs::read_to_string(home.path().join("turns.jsonl")).unwrap();
    assert_eq!(turns.lines().count(), 2);
    let rows: Vec<Value> = turns
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        (rows[0]["turn"].clone(), rows[1]["turn"].clone()),
        (1.into(), 2.into())
    );
}

#[test]
fn chat_ends_when_stdin_closes() {
    let home = tempfile::tempdir().unwrap();
    let mut c = muster(home.path());
    c.args(["chat", "codex", "--json", "--cwd"])
        .arg(home.path())
        .args(["--test-argv", &argv("agent_codex.py", "turn")]);
    let mut l = Live::spawn(c);
    l.until("session_started");
    drop(l.child.stdin.take());
    l.until("exited");
    assert!(l.wait(Duration::from_secs(5)).success());
}

#[test]
fn refusals_exit_2_and_never_print_a_banned_name() {
    let home = tempfile::tempdir().unwrap();
    let banned = format!("claude-nearai-{}-v4", muster_core::denylist::BANNED_FAMILY);
    for args in [
        vec!["run", "grok", "--prompt", "x", "--route", &banned],
        vec!["run", "no-such-agent", "--prompt", "x"],
        vec!["run", "grok", "--prompt", "x", "--build", "nope"],
        vec!["chat", "grok"],
    ] {
        let o = muster(home.path()).args(&args).output().unwrap();
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(!muster_core::denylist::is_banned(&all), "{args:?}: {all}");
    }
}

#[test]
fn a_credential_in_a_protocol_error_reaches_neither_output_nor_records() {
    let home = tempfile::tempdir().unwrap();
    let o = run_fake(home.path(), "grok", "agent_acp.py", "leak", &[]);
    assert_eq!(o.status.code(), Some(1));
    let mut all =
        String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    for f in ["launches.jsonl", "turns.jsonl"] {
        all += &std::fs::read_to_string(home.path().join(f)).unwrap_or_default();
    }
    assert!(!all.contains("0123456789abcdef"), "{all}");
    assert!(all.contains("401 from upstream") && all.contains("[redacted]"));
}

#[test]
fn a_retryable_prompt_failure_ends_the_run_at_once_not_at_the_deadline() {
    let home = tempfile::tempdir().unwrap();
    let t = Instant::now();
    let o = run_fake(
        home.path(),
        "grok",
        "agent_acp.py",
        "promptfail",
        &["--timeout", "60"],
    );
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    assert_eq!(o.status.code(), Some(1));
    let evs = events(&o.stdout);
    let e = evs.iter().find(|e| e["type"] == "error").unwrap();
    assert_eq!(
        (e["kind"].as_str(), e["retryable"].as_bool()),
        (Some("rate_limit"), Some(true))
    );
    let end = evs.iter().find(|e| e["type"] == "turn_end").unwrap();
    assert_eq!(end["stop_reason"], "error");
    assert!(!evs.iter().any(|e| e["message"]
        .as_str()
        .is_some_and(|m| m.contains("no turn end after"))));
}

#[test]
fn thousands_of_events_after_the_turn_end_do_not_wedge_shutdown() {
    let home = tempfile::tempdir().unwrap();
    let mut c = muster(home.path());
    c.args(["run", "grok", "--json", "--prompt", "x", "--cwd"])
        .arg(home.path())
        .args(["--test-argv", &argv("agent_acp.py", "flood")]);
    let mut l = Live::spawn(c);
    // the reader thread keeps reading; wait for the process, then count what it printed
    let st = l.wait(Duration::from_secs(30));
    assert!(st.success(), "{st:?}");
    // Chunks that run together are delivered coalesced (the last word of a piece waits for the
    // next one, see EventMasker), and the run `f0f1f2...` is one long letters-and-digits word,
    // so it reads as a credential and arrives masked: check that the flood arrived at all.
    let mut all = String::new();
    while let Ok(line) = l.lines.recv_timeout(Duration::from_millis(200)) {
        if line.contains("\"type\":\"chunk\"") {
            all.push_str(&line);
        }
    }
    assert!(
        all.contains("[redacted]") && !all.contains("f4999"),
        "the flood was not delivered: {} bytes",
        all.len()
    );
}

#[cfg(unix)]
fn alive(pid: u64) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

// Unix only by nature (signals). The Windows counterpart follows: the Job Object.
#[cfg(unix)]
#[test]
fn sigint_and_sigterm_to_muster_close_and_reap_the_agents_process_group() {
    for (sig, code) in [("-INT", 130), ("-TERM", 143)] {
        let home = tempfile::tempdir().unwrap();
        let mut c = muster(home.path());
        c.args(["run", "grok", "--json", "--prompt", "x", "--cwd"])
            .arg(home.path())
            .args(["--test-argv", &argv("agent_acp.py", "hang")]);
        let mut l = Live::spawn(c);
        l.until("chunk");
        let rows = std::fs::read_to_string(home.path().join("launches.jsonl")).unwrap();
        let agent = serde_json::from_str::<Value>(rows.lines().next().unwrap()).unwrap()["pid"]
            .as_u64()
            .unwrap();
        assert!(alive(agent));
        // the exact pid of the muster we started
        assert!(Command::new("kill")
            .args([sig, &l.child.id().to_string()])
            .status()
            .unwrap()
            .success());
        let st = l.wait(Duration::from_secs(10));
        assert_eq!(st.code(), Some(code), "{sig}");
        let end = Instant::now() + Duration::from_secs(3);
        while alive(agent) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!alive(agent), "the agent outlived muster after {sig}");
    }
}

/// Windows counterpart of the process-group test: when muster is killed outright (no handler can
/// run, as when its console window is closed), the agent's Job Object closes with it and Windows
/// ends the agent. This is the whole "close muster, the tree dies" guarantee.
#[cfg(windows)]
#[test]
fn killing_muster_takes_the_agents_whole_tree_with_it() {
    let home = tempfile::tempdir().unwrap();
    let mut c = muster(home.path());
    c.args(["run", "grok", "--json", "--prompt", "x", "--cwd"])
        .arg(home.path())
        .args(["--test-argv", &argv("agent_acp.py", "hang")]);
    let mut l = Live::spawn(c);
    l.until("chunk");
    let rows = std::fs::read_to_string(home.path().join("launches.jsonl")).unwrap();
    let agent = serde_json::from_str::<Value>(rows.lines().next().unwrap()).unwrap()["pid"]
        .as_u64()
        .unwrap() as u32;
    assert!(muster_core::proc::pid_exists(agent));
    l.child.kill().unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while muster_core::proc::pid_exists(agent) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !muster_core::proc::pid_exists(agent),
        "the agent outlived muster"
    );
}

#[test]
fn sessions_show_prints_the_stored_transcript_and_refuses_what_is_missing() {
    let home = tempfile::tempdir().unwrap();
    let o = run_fake(home.path(), "claude", "agent_claude.py", "turn", &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let sid = events(&o.stdout)[0]["session"]
        .as_str()
        .unwrap()
        .to_string();

    // the file is private and holds the run's events
    let f = home.path().join("sessions").join(&sid).join("events.jsonl");
    let stored = std::fs::read_to_string(&f).expect("a run keeps its transcript");
    assert!(stored.contains("\"type\":\"turn_end\""), "{stored}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(f.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    // plain: a readable transcript, found by a unique prefix
    let o = muster(home.path())
        .args(["sessions", "show", &sid[..8]])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let t = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(t.contains(&format!("session {sid}")), "{t}");
    assert!(t.contains("== turn 01 =="), "{t}");
    assert!(t.contains("you: "), "{t}");
    assert!(t.contains("-- turn 01 ended"), "{t}");
    assert!(t.contains("\n  ["), "tool steps are listed: {t}");

    // --json: the stored events, one per line
    let o = muster(home.path())
        .args(["sessions", "show", &sid, "--json"])
        .output()
        .unwrap();
    assert!(o.status.success());
    let evs = events(&o.stdout);
    assert_eq!(evs[0]["seq"], 1);
    assert!(types(&evs).contains(&"user_prompt"));
    assert!(types(&evs).contains(&"turn_end"));

    // a session with no transcript: one clear line, non-zero
    let legacy = "11111111-1111-4111-8111-111111111111";
    let row = serde_json::json!({"schema": "aura.launch.v1", "phase": "end", "session": legacy,
        "agent": "claude", "build": "default", "start": "2026-11-01T10:00:00Z"});
    let mut l = std::fs::OpenOptions::new()
        .append(true)
        .open(home.path().join("launches.jsonl"))
        .unwrap();
    writeln!(l, "{row}").unwrap();
    let o = muster(home.path())
        .args(["sessions", "show", legacy])
        .output()
        .unwrap();
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(err.trim().lines().count(), 1, "{err}");
    assert!(err.contains("no transcript was recorded"), "{err}");
    // an unknown id or a non-id is refused too
    for bad in ["ffffffff", "../../etc", ""] {
        let o = muster(home.path())
            .args(["sessions", "show", bad])
            .output()
            .unwrap();
        assert!(!o.status.success(), "{bad:?}");
    }
}

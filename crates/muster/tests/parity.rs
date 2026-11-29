//! CLI ↔ API parity: each `muster` command that mirrors an `/api/v1` read prints the endpoint's
//! document. The binary runs twice over the same fixture: once as the command, once as
//! `muster web --port 0` answering the endpoint, and the two documents are compared.

use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// A server started by this test; dropped = killed (this exact child) and reaped.
struct Web {
    child: Child,
    port: u16,
    token: String,
}

impl Web {
    fn start(envs: &[(&str, &Path)], removes: &[&str], cwd: &Path) -> Web {
        let mut c = {
            // never read the real Codex account during tests
            let mut c = Command::new(env!("CARGO_BIN_EXE_muster"));
            c.env("MUSTER_CODEX_RATE_LIMITS", "off");
            c
        };
        c.args(["web", "--port", "0", "--cwd"]).arg(cwd);
        for (k, v) in envs {
            c.env(k, v);
        }
        for k in removes {
            c.env_remove(k);
        }
        let mut child = c
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let rest = line
            .trim()
            .strip_prefix("http://127.0.0.1:")
            .expect(&line)
            .to_string();
        let (port, token) = rest.split_once("/?t=").expect(&rest);
        Web {
            port: port.parse().unwrap(),
            token: token.to_string(),
            child,
        }
    }

    /// GET an endpoint with the session cookie; the JSON body of a 200.
    fn get(&self, path: &str) -> Value {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: muster_session_{}={}\r\nConnection: close\r\n\r\n",
            self.port, self.port, self.token
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 200"), "{path}: {out}");
        let body = out.split_once("\r\n\r\n").map(|x| x.1).unwrap_or("");
        serde_json::from_str(body).unwrap_or_else(|e| panic!("{path}: not JSON: {e}: {body}"))
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn out_json(o: &std::process::Output) -> Value {
    assert!(
        o.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("not JSON: {e}\n{}", String::from_utf8_lossy(&o.stdout)))
}

fn text(o: &std::process::Output) -> String {
    assert!(
        o.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

// ---- doctor, routes, fleet: a fake HOME where Claude is installed but its sign-in was refused --

#[cfg(unix)]
mod agents {
    use super::*;
    use muster_core::accounts::{current_scope, note_start, Env};
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    const SECRETS: [&str; 3] = ["FAKE-COOKIE-123", "FAKE-BEARER-456", "FAKE-REFRESH-789"];

    /// A fake HOME (an installed `claude` signed in as a@example.test) and an MUSTER_HOME holding
    /// probe sheets (one with credential-shaped text, one of an agent muster no longer runs), a
    /// refused start of that Claude account, and one recent Claude session.
    struct Fixture {
        _d: tempfile::TempDir,
        home: PathBuf,
        muster_home: PathBuf,
        nothing: PathBuf,
    }

    impl Fixture {
        fn new() -> Fixture {
            let d = tempfile::tempdir().unwrap();
            let home = d.path().join("home");
            let muster_home = d.path().join("muster-home");
            let bin = home.join(".local/bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::create_dir_all(muster_home.join("probe")).unwrap();
            let claude = bin.join("claude");
            std::fs::write(&claude, "#!/bin/sh\necho '2.1.325 (Claude Code)'\n").unwrap();
            std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(
                home.join(".claude.json"),
                r#"{"oauthAccount":{"emailAddress":"a@example.test","displayName":"Zed"}}"#,
            )
            .unwrap();
            std::fs::write(
                muster_home.join("probe/agy.json"),
                serde_json::json!({
                    "agent": "agy", "driver": "acp", "status": "ok", "probed_at": "2026-11-15T10:00:00Z",
                    "error": "initialize failed: Cookie: session=FAKE-COOKIE-123; Authorization: Bearer FAKE-BEARER-456",
                    "detail": {"refresh_token": "FAKE-REFRESH-789"}
                })
                .to_string(),
            )
            .unwrap();
            std::fs::write(
                muster_home.join("probe/gemini.json"),
                r#"{"agent": "gemini", "driver": "acp", "status": "ok"}"#,
            )
            .unwrap();
            // a real start of this account was refused: recorded the way a session start records it
            let reg = muster_core::registry::Registry::builtin().unwrap();
            let m = reg.get("claude").unwrap();
            let scope = current_scope(m, None, &home, &Env::default());
            note_start(
                &muster_home,
                "claude",
                &scope,
                Err("Authentication required: run claude login"),
            );
            // one Claude session an hour ago, on its Haiku plan route
            let start = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                - 3600;
            let at = rfc3339(start);
            std::fs::write(
                muster_home.join("launches.jsonl"),
                format!(
                    "{}\n",
                    serde_json::json!({"session": "11111111-2222-3333-4444-555555555555", "agent": "claude",
                        "build": "standard", "route": "haiku-5.5", "billing": "subscription", "cwd": home,
                        "start": at, "end": at, "exit": {"code": 0}})
                ),
            )
            .unwrap();
            Fixture {
                nothing: d.path().join("no-such-tool"),
                _d: d,
                home,
                muster_home,
            }
        }

        fn envs(&self) -> Vec<(&'static str, &Path)> {
            vec![
                ("HOME", self.home.as_path()),
                ("MUSTER_HOME", self.muster_home.as_path()),
                ("PATH", Path::new("/usr/bin:/bin")),
                ("MUSTER_ROCCO_AGENTS", self.nothing.as_path()),
                ("MUSTER_AGENT_PATCHER", self.nothing.as_path()),
            ]
        }

        fn muster(&self, args: &[&str]) -> std::process::Output {
            let mut c = {
                // never read the real Codex account during tests
                let mut c = Command::new(env!("CARGO_BIN_EXE_muster"));
                c.env("MUSTER_CODEX_RATE_LIMITS", "off");
                c
            };
            for (k, v) in self.envs() {
                c.env(k, v);
            }
            for k in REMOVES {
                c.env_remove(k);
            }
            c.args(args).output().unwrap()
        }

        fn web(&self) -> Web {
            Web::start(&self.envs(), &REMOVES, &self.muster_home)
        }
    }

    const REMOVES: [&str; 3] = ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "GH_CONFIG_DIR"];

    fn rfc3339(secs: u64) -> String {
        let (d, s) = (secs / 86400, secs % 86400);
        // civil date from days since 1970-01-01 (Howard Hinnant's algorithm)
        let z = d as i64 + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
            s / 3600,
            s % 3600 / 60,
            s % 60
        )
    }

    fn agent<'a>(v: &'a Value, name: &str) -> &'a Value {
        v.as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == name || a["agent"] == name)
            .unwrap_or_else(|| panic!("no {name} in {v}"))
    }

    #[test]
    fn doctor_json_is_the_endpoint_document_with_probe_sheets_and_sign_in_state() {
        let f = Fixture::new();
        let v = out_json(&f.muster(&["doctor", "--json"]));
        let raw = v.to_string();
        for s in SECRETS {
            assert!(!raw.contains(s), "{s} leaked: {raw}");
        }
        // the saved sheets, without the one of an agent muster no longer runs
        let probes: Vec<&str> = v["probes"]
            .as_array()
            .expect("probes")
            .iter()
            .map(|p| p["agent"].as_str().unwrap())
            .collect();
        assert_eq!(probes, ["agy"]);
        // installed, but its sign-in was refused: not ready, with the fix
        let c = agent(&v["agents"], "claude");
        assert_eq!(c["binary_found"], true);
        assert_eq!(c["account"]["state"], "not_signed_in");
        assert_eq!(c["account"]["confirmed_failure"], true);
        assert_eq!(c["ready"], false);
        assert_eq!(c["headline"], "Not signed in");
        // neither of Antigravity's sign-in files is in this home: its sign-in is not known, which
        // fails nothing (no fix line, no "Not signed in"; ready whenever it can start)
        let g = agent(&v["agents"], "agy");
        assert_eq!(g["account"]["state"], "unknown");
        assert!(g["account"]["fix"].is_null(), "{g}");
        assert_ne!(g["headline"], "Not signed in");
        assert_eq!(
            g["ready"],
            g["binary_found"] == true && g["start_allowed"] == true,
            "{g}"
        );

        let api = f.web().get("/api/v1/doctor");
        for k in ["agents", "probes", "summary", "agent_patcher"] {
            assert_eq!(v[k], api[k], "doctor.{k} differs from the endpoint");
        }

        let plain = text(&f.muster(&["doctor"]));
        assert!(plain.contains("claude: Not signed in"), "{plain}");
        assert!(!plain.contains("agy: Not signed in"), "{plain}");
        assert!(
            plain.contains("probe sheets") && plain.contains("agy"),
            "{plain}"
        );
    }

    #[test]
    fn routes_rows_carry_the_endpoints_health_price_and_account() {
        let f = Fixture::new();
        let v = out_json(&f.muster(&["routes", "claude", "--json"]));
        let c = agent(&v["agents"], "claude");
        assert_eq!(c["account"]["confirmed_failure"], true);
        assert_eq!(c["installed"], true);
        let plan: Vec<&Value> = c["routes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["kind"] == "plan")
            .collect();
        assert!(!plan.is_empty());
        for r in &plan {
            // the refused sign-in makes every plan route unavailable, as the Routes page says
            assert_eq!(r["health"], "down", "{r}");
            assert!(r["note"].as_str().unwrap().contains("Sign in again"), "{r}");
            assert_eq!(r["billing"], "plan");
            assert!(r["plan_use"].is_string(), "{r}");
            assert!(r["billing_raw"].is_string(), "{r}");
        }

        let api = f.web().get("/api/v1/routes?agent=claude");
        for (k, x) in api.as_object().unwrap() {
            if k != "routes" {
                assert_eq!(&c[k], x, "routes.{k} differs from the endpoint");
            }
        }
        let rows = c["routes"].as_array().unwrap();
        let api_rows = api["routes"].as_array().unwrap();
        assert_eq!(rows.len(), api_rows.len());
        for (r, a) in rows.iter().zip(api_rows) {
            for (k, x) in a.as_object().unwrap() {
                assert_eq!(&r[k], x, "route {} field {k} differs", a["id"]);
            }
        }

        let plain = text(&f.muster(&["routes", "claude"]));
        assert!(
            plain.contains("down: ") && plain.contains("Sign in again"),
            "{plain}"
        );
        assert!(plain.contains("account Zed (not signed in)"), "{plain}");
    }

    #[test]
    fn routes_build_needs_its_agent_and_reads_that_builds_account() {
        let f = Fixture::new();
        // a launcher build of one machine comes from the user's overlay: the CLI and the
        // endpoint read the same one
        std::fs::write(
            f.muster_home.join("agents.local.toml"),
            "[[agents.claude.builds]]\nname = \"max\"\ndescription = \"Lean launcher, full tool set\"\nexec = [\"~/no-such-launcher.sh\", \"--auth\", \"account\"]\nprobe = false\n",
        )
        .unwrap();
        let o = f.muster(&["routes", "--build", "max"]);
        assert_eq!(o.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&o.stderr).contains("give the agent"));
        let v = out_json(&f.muster(&["routes", "claude", "--build", "max", "--json"]));
        assert_eq!(agent(&v["agents"], "claude")["account"]["build"], "max");
        let api = f.web().get("/api/v1/routes?agent=claude&build=max");
        assert_eq!(agent(&v["agents"], "claude")["account"], api["account"]);
    }

    #[test]
    fn fleet_json_is_the_endpoint_document() {
        let f = Fixture::new();
        let v = out_json(&f.muster(&["fleet", "--json"]));
        let c = agent(&v, "claude");
        assert_eq!(c["sessions_7d"], 1);
        assert_eq!(c["last_route"], "haiku-5.5");
        assert_eq!(c["account"]["state"], "not_signed_in");
        // Antigravity's sign-in is not in this home's files: not known, never "not signed in"
        let g = &agent(&v, "agy")["account"];
        assert_eq!(g["state"], "unknown");
        assert_eq!(g["label"], "sign-in not checked");
        assert_eq!(v, f.web().get("/api/v1/fleet"));

        let plain = text(&f.muster(&["fleet"]));
        let row = plain
            .lines()
            .find(|l| l.starts_with("claude "))
            .unwrap_or_else(|| panic!("{plain}"));
        assert!(row.contains("Ready") && row.contains("Haiku"), "{row}");
        assert!(row.contains("Zed (not signed in)"), "{row}");
        let row = plain
            .lines()
            .find(|l| l.starts_with("agy "))
            .unwrap_or_else(|| panic!("{plain}"));
        assert!(
            row.contains("sign-in not checked") && !row.contains("not signed in"),
            "{row}"
        );
    }
}

// ---- sessions: a real turn of a fake agent that edits a git work tree ------------------------

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn git(dir: &Path, args: &[&str]) {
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
}

fn muster(home: &Path, args: &[&str]) -> std::process::Output {
    {
        // never read the real Codex account during tests
        let mut c = Command::new(env!("CARGO_BIN_EXE_muster"));
        c.env("MUSTER_CODEX_RATE_LIMITS", "off");
        c
    }
    .env("MUSTER_HOME", home)
    .args(args)
    .output()
    .unwrap()
}

#[test]
fn sessions_info_changes_and_diff_are_the_endpoint_documents() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(repo.path().join("a.txt"), "one\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);
    let py = if cfg!(windows) { "python" } else { "python3" };
    let argv = serde_json::json!([py, fixture("agent_acp.py"), "edit"]).to_string();
    let o = {
        // never read the real Codex account during tests
        let mut c = Command::new(env!("CARGO_BIN_EXE_muster"));
        c.env("MUSTER_CODEX_RATE_LIMITS", "off");
        c
    }
    .env("MUSTER_HOME", home.path())
    .args(["run", "grok", "--json", "--prompt", "edit", "--cwd"])
    .arg(repo.path())
    .args(["--test-argv", &argv])
    .output()
    .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let first: Value =
        serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().next().unwrap()).unwrap();
    let sid = first["session"].as_str().unwrap().to_string();
    let short = &sid[..8];
    let h = home.path();

    let changes = out_json(&muster(h, &["sessions", "changes", short, "--json"]));
    let files: Vec<&str> = changes["turns"][0]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert!(
        files.contains(&"a.txt") && files.contains(&"new.txt"),
        "{changes}"
    );
    assert_eq!(changes["session"]["files"], 2);

    let diff = out_json(&muster(
        h,
        &["sessions", "diff", short, "1", "a.txt", "--json"],
    ));
    let unified = diff["unified"].as_str().unwrap();
    assert!(
        unified.contains("-one") && unified.contains("+agent edit"),
        "{unified}"
    );

    let info = out_json(&muster(h, &["sessions", "info", short, "--json"]));
    assert_eq!(info["id"], sid.as_str());
    assert_eq!(info["status"], "done");
    assert_eq!(info["turns"].as_array().unwrap().len(), 1);
    assert_eq!(info["branch"], "main");

    let list = out_json(&muster(h, &["sessions", "--json"]));
    let row = &list["sessions"][0];
    assert_eq!(row["session"], sid.as_str());
    assert_eq!(row["summary"]["id"], sid.as_str());

    // the same documents from the endpoints
    let web = Web::start(&[("MUSTER_HOME", h)], &[], repo.path());
    assert_eq!(changes, web.get(&format!("/api/v1/sessions/{sid}/changes")));
    assert_eq!(
        diff,
        web.get(&format!("/api/v1/sessions/{sid}/diff?turn=1&path=a.txt"))
    );
    assert_eq!(info, web.get(&format!("/api/v1/sessions/{sid}")));
    let api_list = web.get("/api/v1/sessions");
    let api_row = api_list
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == sid.as_str())
        .unwrap();
    assert_eq!(&row["summary"], api_row);
    drop(web);

    // plain output, and the plain refusals
    let plain = text(&muster(h, &["sessions", "changes", short]));
    assert!(
        plain.contains("turn 1: 2 file(s)") && plain.contains("a.txt"),
        "{plain}"
    );
    let plain = text(&muster(h, &["sessions", "diff", short, "1", "a.txt"]));
    assert!(plain.contains("+agent edit"), "{plain}");
    let plain = text(&muster(h, &["sessions"]));
    assert!(plain.contains(&sid) && plain.contains("done"), "{plain}");
    let o = muster(h, &["sessions", "diff", short, "9", "a.txt"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("no finished turn"));
    let o = muster(h, &["sessions", "changes", "ffffffff"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("no session matches"));
}

/// `muster sessions context` prints the endpoint's document, for Claude (its own breakdown) and for
/// another agent (built by muster), and the plain output shows the stack, MCP and tool calls.
#[test]
fn sessions_context_is_the_endpoint_document_for_every_agent() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let py = if cfg!(windows) { "python" } else { "python3" };
    let mut ids = vec![];
    for (agent, script, mode) in [
        ("claude", "agent_claude.py", "ctx"),
        ("codex", "agent_codex.py", "tools"),
    ] {
        let argv = serde_json::json!([py, fixture(script), mode]).to_string();
        let o = Command::new(env!("CARGO_BIN_EXE_muster"))
            .env("MUSTER_HOME", home.path())
            .env("MUSTER_CODEX_RATE_LIMITS", "off")
            .args(["run", agent, "--json", "--prompt", "go", "--cwd"])
            .arg(repo.path())
            .args(["--test-argv", &argv])
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{agent}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        let first: Value =
            serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().next().unwrap())
                .unwrap();
        ids.push((agent, first["session"].as_str().unwrap().to_string()));
    }
    let h = home.path();
    // the agents' own config folders are read from the user's home: an empty one here
    let user = tempfile::tempdir().unwrap();
    let u = user.path();
    let muster = |h: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_muster"))
            .env("MUSTER_CODEX_RATE_LIMITS", "off")
            .env("MUSTER_HOME", h)
            .env("HOME", u)
            .env("USERPROFILE", u)
            .args(args)
            .output()
            .unwrap()
    };
    let web = Web::start(
        &[("MUSTER_HOME", h), ("HOME", u), ("USERPROFILE", u)],
        &[],
        repo.path(),
    );
    for (agent, sid) in &ids {
        let cli = out_json(&muster(h, &["sessions", "context", &sid[..8], "--json"]));
        assert_eq!(
            cli,
            web.get(&format!("/api/v1/sessions/{sid}/context")),
            "{agent}"
        );
        assert_eq!(cli["agent"], *agent);
        assert_eq!(cli["live"], false);
        assert_eq!(cli["supported"], true);
    }
    drop(web);
    // Claude: the agent's own breakdown, with the server's tool calls
    let c = out_json(&muster(
        h,
        &["sessions", "context", &ids[0].1[..8], "--json"],
    ));
    assert_eq!(
        (c["origin"].clone(), c["latest"]["turn"].clone()),
        (serde_json::json!("agent"), serde_json::json!(1))
    );
    assert_eq!(c["latest"]["tool_calls"][0]["name"], "Bash");
    let plain = text(&muster(h, &["sessions", "context", &ids[0].1[..8]]));
    for want in [
        "System prompt",
        "[deferred]",
        "MCP: 3 servers",
        "claude.ai Fake Docs",
        "tool calls: 1",
        "Bash",
    ] {
        assert!(plain.contains(want), "{want}: {plain}");
    }
    // Codex: built by muster (its own total, muster's fill-in), with each section's source and what
    // nobody reports
    let x = text(&muster(h, &["sessions", "context", &ids[1].1[..8]]));
    for want in [
        "built by Muster",
        "System, tools, rest",
        "tool calls: 5",
        "mcp__fake_docs__read_page",
        "memory files: 0",
        "skills 0 (0) · commands 0 (0)",
        "sources: total agent · window agent · compaction muster · categories muster · memory muster",
        "not reported by codex: system_prompt",
    ] {
        assert!(x.contains(want), "{want}: {x}");
    }
    // --refresh needs a live session: a plain note, the recorded breakdown still printed
    let o = muster(h, &["sessions", "context", &ids[0].1[..8], "--refresh"]);
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("live session"));
    // a session nobody recorded
    let o = muster(h, &["sessions", "context", "ffffffff"]);
    assert!(
        !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("no session matches")
    );
}

// ---- chat: `set_model` is the endpoint's validated switch, not a raw model for the agent ------

#[test]
fn chat_set_model_runs_the_endpoints_switch_checks() {
    let home = tempfile::tempdir().unwrap();
    let log = home.path().join("agent.jsonl");
    let py = if cfg!(windows) { "python" } else { "python3" };
    let argv = serde_json::json!([py, fixture("agent_claude.py"), "ctlok", log]).to_string();
    let banned = format!("{}-v9", muster_core::denylist::BANNED_FAMILY);
    let lines = [
        serde_json::json!({"type": "set_model", "model": banned}),
        serde_json::json!({"type": "set_model", "model": "no-such-route"}),
        serde_json::json!({"type": "set_model", "model": "sonnet"}),
        // already on it: nothing more is sent
        serde_json::json!({"type": "set_model", "model": "sonnet"}),
    ];
    let mut child = {
        // never read the real Codex account during tests
        let mut c = Command::new(env!("CARGO_BIN_EXE_muster"));
        c.env("MUSTER_CODEX_RATE_LIMITS", "off");
        c
    }
    .env("MUSTER_HOME", home.path())
    .env("MUSTER_ROCCO_AGENTS", home.path().join("no-such-tool"))
    .args(["chat", "claude", "--json", "--route", "haiku-5.5", "--cwd"])
    .arg(home.path())
    .args(["--test-argv", &argv])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for l in &lines {
            writeln!(stdin, "{l}").unwrap();
        }
    } // EOF closes the session after the commands
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(!muster_core::denylist::is_banned(&out), "{out}");
    let events: Vec<Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let errors: Vec<&str> = events
        .iter()
        .filter(|e| e["type"] == "error")
        .map(|e| e["message"].as_str().unwrap())
        .collect();
    assert_eq!(errors.len(), 2, "{out}");
    assert_eq!(errors[0], "not a usable model id");
    assert!(errors[1].contains("no-such-route"), "{}", errors[1]);
    // only the one valid switch reached the agent
    let sent: Vec<Value> = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| m["type"] == "control_request")
        .collect();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(!muster_core::denylist::is_banned(&sent[0].to_string()));
    // and the session's record follows the confirmed route
    let rows = std::fs::read_to_string(home.path().join("launches.jsonl")).unwrap();
    let last: Value = serde_json::from_str(rows.lines().last().unwrap()).unwrap();
    assert_eq!(last["route"], "sonnet", "{rows}");
}

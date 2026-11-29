//! A real muster-server bound on 127.0.0.1:<free port>, with fake agents per child.

#![allow(dead_code)]

use futures_util::StreamExt;
use muster_server::{start, ServerConfig, ServerHandle};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

pub fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

/// `true`, after saying why on the test's stderr, when the calling test cannot run here: it forces
/// a write failure by making a folder read-only (`0o500`), and this process ignores file modes
/// (root, euid 0, or a process holding CAP_DAC_OVERRIDE). The message is written to the stderr
/// stream itself, so it shows even when the harness captures the test's output.
#[cfg(unix)]
pub fn skip_where_modes_do_not_bind(test: &str) -> bool {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let euid = unsafe { libc::geteuid() };
    let binds = euid != 0 && {
        let d = tempfile::tempdir().unwrap();
        std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let refused = std::fs::File::create(d.path().join("probe")).is_err();
        std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        refused
    };
    if binds {
        return false;
    }
    let why = if euid == 0 {
        "it runs as root (euid 0)".to_string()
    } else {
        format!("euid {euid} may write into a read-only folder")
    };
    let _ = writeln!(
        std::io::stderr(),
        "SKIPPED {test}: it forces a write failure with a read-only file mode, which this process ignores: {why}"
    );
    true
}

pub fn fake(script: &str, mode: &str) -> Vec<String> {
    // `python3` on Unix, `python` on the Windows runners
    let py = if cfg!(windows) { "python" } else { "python3" };
    vec![py.into(), fixture(script), mode.into()]
}

pub struct Srv {
    pub port: u16,
    pub token: String,
    pub home: tempfile::TempDir,
    pub repo: tempfile::TempDir,
    pub http: reqwest::Client,
    handle: Option<ServerHandle>,
}

pub fn git(dir: &Path, args: &[&str]) {
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

impl Srv {
    pub async fn new(overrides: &[(&str, Vec<String>)]) -> Srv {
        Srv::with(overrides, |_| {}).await
    }

    /// A server whose config the test may adjust (caps, ...).
    pub async fn with(
        overrides: &[(&str, Vec<String>)],
        tweak: impl FnOnce(&mut ServerConfig),
    ) -> Srv {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(repo.path().join("a.txt"), "one\n").unwrap();
        git(repo.path(), &["add", "-A"]);
        git(
            repo.path(),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        );
        let mut cfg = ServerConfig::new(repo.path().to_path_buf());
        cfg.port = 0;
        cfg.home = home.path().to_path_buf();
        // the user's home is a fresh folder: no test reads the real agents' config folders
        cfg.claude_home = home.path().join("user");
        cfg.external_tools = false;
        cfg.warm = false; // a test that needs the start-up read turns it on (cold.rs)
        for (a, v) in overrides {
            cfg.argv_overrides.insert(a.to_string(), v.clone());
        }
        tweak(&mut cfg);
        // The fake agents write their config only inside the temporary folder they know (Python's
        // `tempfile.gettempdir()`): give them the one this test's folders are in. With TMPDIR unset
        // the two differ on macOS (Rust falls back to the per-user temporary folder, Python to
        // /tmp), and the fake Claude would then keep nothing it is asked to switch off.
        if !cfg.child_env.iter().any(|(k, _)| k == "TMPDIR") {
            let tmp = std::env::temp_dir().to_string_lossy().into_owned();
            cfg.child_env.push(("TMPDIR".into(), tmp));
        }
        let (addr, token, handle) = start(cfg).await.unwrap();
        assert!(addr.ip().is_loopback());
        Srv {
            port: addr.port(),
            token,
            home,
            repo,
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            handle: Some(handle),
        }
    }

    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn url(&self, p: &str) -> String {
        format!("{}{p}", self.origin())
    }

    pub fn cookie(&self) -> String {
        format!("{}={}", muster_server::cookie_name(self.port), self.token)
    }

    /// A GET as the page itself would send it.
    pub async fn get(&self, p: &str) -> reqwest::Response {
        self.http
            .get(self.url(p))
            .header("Cookie", self.cookie())
            .send()
            .await
            .unwrap()
    }

    pub async fn get_json(&self, p: &str) -> Value {
        let r = self.get(p).await;
        let s = r.status();
        let v: Value = r.json().await.unwrap();
        assert!(s.is_success(), "GET {p}: {s} {v}");
        v
    }

    pub async fn post(&self, p: &str, body: Value) -> reqwest::Response {
        self.http
            .post(self.url(p))
            .header("Cookie", self.cookie())
            .header("Origin", self.origin())
            .header("X-Muster", "1")
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    pub async fn post_json(&self, p: &str, body: Value) -> Value {
        let r = self.post(p, body).await;
        let s = r.status();
        let v: Value = r.json().await.unwrap();
        assert!(s.is_success(), "POST {p}: {s} {v}");
        v
    }

    pub async fn ws(&self) -> Ws {
        let mut req = format!("ws://127.0.0.1:{}/ws", self.port)
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("Origin", HeaderValue::from_str(&self.origin()).unwrap());
        req.headers_mut()
            .insert("Cookie", HeaderValue::from_str(&self.cookie()).unwrap());
        let (s, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        Ws(s)
    }

    pub async fn start_session(&self, agent: &str, permission: &str) -> String {
        let v = self
            .post_json(
                "/api/v1/sessions",
                json!({"agent": agent, "cwd": self.repo.path(), "permission": permission}),
            )
            .await;
        v["id"].as_str().unwrap().to_string()
    }

    /// The in-process counts the desktop menu bar item polls.
    pub fn tray_summary(&self) -> muster_server::TraySummary {
        self.handle.as_ref().unwrap().tray_summary()
    }

    pub fn repo(&self) -> PathBuf {
        self.repo.path().to_path_buf()
    }

    /// Stop this server and start a new one on the same home and repo (a new process, as far
    /// as the session records go): new port, new token, nothing live.
    pub async fn restart(mut self, overrides: &[(&str, Vec<String>)]) -> Srv {
        if let Some(h) = self.handle.take() {
            h.stop().await;
        }
        let mut cfg = ServerConfig::new(self.repo.path().to_path_buf());
        cfg.port = 0;
        cfg.home = self.home.path().to_path_buf();
        cfg.claude_home = self.home.path().join("user");
        cfg.external_tools = false;
        cfg.warm = false;
        for (a, v) in overrides {
            cfg.argv_overrides.insert(a.to_string(), v.clone());
        }
        let (addr, token, handle) = start(cfg).await.unwrap();
        self.port = addr.port();
        self.token = token;
        self.handle = Some(handle);
        self
    }

    pub async fn stop(mut self) {
        if let Some(h) = self.handle.take() {
            h.stop().await;
        }
    }
}

pub struct Ws(
    pub tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
);

impl Ws {
    /// The next JSON text message (30 s at most).
    pub async fn next(&mut self) -> Value {
        loop {
            let m = tokio::time::timeout(Duration::from_secs(30), self.0.next())
                .await
                .expect("no WebSocket message in 30 s")
                .expect("WebSocket closed")
                .expect("WebSocket error");
            if let tokio_tungstenite::tungstenite::Message::Text(t) = m {
                return serde_json::from_str(t.as_str()).unwrap();
            }
        }
    }

    /// Read until `pred` holds; every message read comes back, the last one matching.
    pub async fn until(&mut self, mut pred: impl FnMut(&Value) -> bool) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let m = self.next().await;
            let done = pred(&m);
            seen.push(m);
            if done {
                return seen;
            }
        }
    }
}

impl Ws {
    /// Read until every one of `preds` has matched a message, in whatever order they come (two
    /// events the server emits from different tasks, such as a version committed at a turn's
    /// init and that turn's end, have no fixed order); every message read comes back.
    #[allow(dead_code)]
    pub async fn until_all(&mut self, preds: &[&dyn Fn(&Value) -> bool]) -> Vec<Value> {
        let mut seen = Vec::new();
        let mut left: Vec<usize> = (0..preds.len()).collect();
        while !left.is_empty() {
            let m = self.next().await;
            left.retain(|&i| !preds[i](&m));
            seen.push(m);
        }
        seen
    }
}

pub fn is_event(m: &Value, session: &str, ty: &str) -> bool {
    m["type"] == "event" && m["session"] == session && m["event"]["type"] == ty
}

/// The key Claude Code files a folder under in its config `projects`: the canonical path, on
/// Windows without the `\\?\` prefix and with `/` separators (as the server writes it).
#[allow(dead_code)]
pub fn claude_folder_key(p: &Path) -> String {
    let c = std::fs::canonicalize(p)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    if !cfg!(windows) {
        return c;
    }
    let plain = if let Some(rest) = c.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = c.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        c
    };
    plain.replace('\\', "/")
}

/// A server whose Claude is the fake in `mode`, with its OWN config folder (the child's
/// CLAUDE_CONFIG_DIR: no test shares a config file with another).
#[allow(dead_code)]
pub async fn claude_srv(mode: &str) -> (Srv, tempfile::TempDir) {
    let cfg = tempfile::tempdir().unwrap();
    let dir = cfg.path().to_string_lossy().into_owned();
    let mut argv = fake("agent_claude.py", mode);
    argv.push(String::new());
    let s = Srv::with(&[("claude", argv)], move |c| {
        c.child_env = vec![("CLAUDE_CONFIG_DIR".into(), dir)];
    })
    .await;
    (s, cfg)
}

/// The folder's `disabledMcpServers` in a config folder (`null` when not there).
#[allow(dead_code)]
pub fn folder_key_in(cfg: &Path, repo: &Path) -> Value {
    let c: Value = serde_json::from_str(
        &std::fs::read_to_string(cfg.join(".claude.json")).unwrap_or_default(),
    )
    .unwrap_or(Value::Null);
    c["projects"][claude_folder_key(repo).as_str()]["disabledMcpServers"].clone()
}

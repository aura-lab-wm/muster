//! Inspect an agent and its advertised models without sending a prompt.
//!
//! No prompt is ever sent (no user message, no `thread/start`). The handshake itself creates no
//! session; eligible ACP probes reuse that connection for one `session/new` to read the
//! models the agent offers. Muster advertises no file-system or terminal capability, so an agent that
//! asks for either gets method-not-found. Every child runs in its own process group, has a hard
//! timeout, and is killed and reaped at the end. The environment is passed through unchanged.

use crate::manifest::{Build, Driver, Manifest};
use crate::registry::{self, Registry};
use crate::rpc::{self, Frame, LineBuf};
use crate::{paths, proc, sanitize};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

pub const MAX_LINE: usize = 4 << 20;

#[derive(Debug, Clone)]
pub struct ProbeOpts {
    /// Hard limit for the handshake of one agent.
    pub timeout: Duration,
    /// How long Claude's stream-json gets to emit an init event with no user message written.
    pub claude_init_wait: Duration,
    /// How long a child gets to exit by itself after its stdin is closed.
    pub grace: Duration,
}

impl Default for ProbeOpts {
    fn default() -> Self {
        ProbeOpts {
            timeout: Duration::from_secs(20),
            claude_init_wait: Duration::from_secs(5),
            grace: Duration::from_secs(2),
        }
    }
}

enum Ev {
    Line(Vec<u8>, Instant),
    Eof,
}

/// Reads stdout in a thread, splits it into lines, sends them with their arrival time.
fn spawn_reader<R: Read + Send + 'static>(mut r: R) -> Receiver<Ev> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut lb = LineBuf::new(MAX_LINE);
        let mut buf = [0u8; 16 * 1024];
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    for l in lb.push(&buf[..n]) {
                        if tx.send(Ev::Line(l, Instant::now())).is_err() {
                            return;
                        }
                    }
                }
            }
        }
        if let Some(t) = lb.finish() {
            let _ = tx.send(Ev::Line(t, Instant::now()));
        }
        let _ = tx.send(Ev::Eof);
    });
    rx
}

/// What came out of the child's stdout, as the probe saw it.
#[derive(Debug, Default)]
struct Stream {
    frames: usize,
    junk_before_first_frame: usize,
    junk_after_first_frame: usize,
    junk_lines: usize,
    first_junk_sample: Option<String>,
    first_byte: Option<Duration>,
    eof: bool,
}

impl Stream {
    fn note_junk(&mut self, line: &[u8]) {
        self.junk_lines += 1;
        if self.frames == 0 {
            self.junk_before_first_frame += line.len() + 1;
        } else {
            self.junk_after_first_frame += line.len() + 1;
        }
        if self.first_junk_sample.is_none() {
            self.first_junk_sample =
                Some(sanitize::clean_trunc(&String::from_utf8_lossy(line), 80));
        }
    }
    fn to_json(&self) -> Value {
        json!({
            "clean": self.junk_before_first_frame == 0,
            "junk_before_first_frame_bytes": self.junk_before_first_frame,
            "junk_after_first_frame_bytes": self.junk_after_first_frame,
            "junk_lines": self.junk_lines,
            "first_junk_sample": self.first_junk_sample,
            "frames": self.frames,
            "eof_seen": self.eof,
        })
    }
}

struct Session {
    child: Child,
    stdin: Option<std::process::ChildStdin>,
    rx: Receiver<Ev>,
    stderr_rx: Receiver<usize>,
    started: Instant,
    stream: Stream,
    /// Methods the agent called on us, and what we answered.
    agent_requests: Vec<String>,
    notifications: usize,
    deadline: Instant,
}

impl Session {
    /// Start the agent with the manifest's launch environment, as muster's sessions do.
    fn spawn(
        argv: &[String],
        env: &std::collections::BTreeMap<String, String>,
        timeout: Duration,
    ) -> std::io::Result<Session> {
        let started = Instant::now();
        let mut child = proc::spawn(
            proc::command(argv)
                .envs(env)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )?;
        let rx = spawn_reader(child.stdout.take().expect("piped"));
        let mut err = child.stderr.take().expect("piped");
        let (etx, stderr_rx) = mpsc::channel();
        thread::spawn(move || {
            let mut n = 0usize;
            let mut b = [0u8; 8192];
            while let Ok(k) = err.read(&mut b) {
                if k == 0 {
                    break;
                }
                n += k;
            }
            let _ = etx.send(n);
        });
        let stdin = child.stdin.take();
        Ok(Session {
            child,
            stdin,
            rx,
            stderr_rx,
            started,
            stream: Stream::default(),
            agent_requests: vec![],
            notifications: 0,
            deadline: started + timeout,
        })
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn send(&mut self, line: &str) -> bool {
        match self.stdin.as_mut() {
            Some(w) => w.write_all(line.as_bytes()).and_then(|_| w.flush()).is_ok(),
            None => false,
        }
    }

    /// Next line of stdout before `until` (capped by the session deadline).
    fn next_line(&mut self, until: Instant) -> Result<Option<Vec<u8>>, Wait> {
        let limit = until.min(self.deadline);
        loop {
            let now = Instant::now();
            if now >= limit {
                return Err(if limit >= self.deadline {
                    Wait::Deadline
                } else {
                    Wait::Until
                });
            }
            match self.rx.recv_timeout(limit - now) {
                Ok(Ev::Line(l, at)) => {
                    if self.stream.first_byte.is_none() {
                        self.stream.first_byte = Some(at - self.started);
                    }
                    return Ok(Some(l));
                }
                Ok(Ev::Eof) => {
                    self.stream.eof = true;
                    return Ok(None);
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    self.stream.eof = true;
                    return Ok(None);
                }
            }
        }
    }

    /// Read lines until `want` accepts a frame. Agent-initiated requests get method-not-found.
    fn read_until<F: FnMut(&Frame) -> bool>(
        &mut self,
        until: Instant,
        mut want: F,
    ) -> Result<Option<(Frame, Duration)>, Wait> {
        loop {
            let Some(line) = self.next_line(until)? else {
                return Ok(None);
            };
            let at = self.started.elapsed();
            match rpc::parse_line(&line) {
                Err(_) => self.stream.note_junk(&line),
                Ok(frame) => {
                    self.stream.frames += 1;
                    match &frame {
                        Frame::Request { id, method, .. } => {
                            self.agent_requests.push(sanitize::clean_trunc(method, 60));
                            let reply = rpc::error_response(
                                id,
                                rpc::METHOD_NOT_FOUND,
                                "method not found: muster advertises no client capabilities",
                            );
                            let _ = self.send(&reply);
                        }
                        Frame::Notification { .. } => self.notifications += 1,
                        _ => {}
                    }
                    if want(&frame) {
                        return Ok(Some((frame, at)));
                    }
                }
            }
        }
    }

    /// Close stdin, give the child `grace` to exit by itself, then kill the group and reap.
    fn shutdown(mut self, grace: Duration) -> (Value, usize, Stream, Vec<String>, usize) {
        let pid = self.pid();
        let t = Instant::now();
        drop(self.stdin.take());
        let status = proc::wait_grace(&mut self.child, grace);
        let (how, code, signal) = match status {
            Some(s) => ("exited_on_stdin_close", s.code(), proc::exit_signal(&s)),
            None => {
                proc::kill_group(pid);
                let s = self.child.wait().ok();
                (
                    "killed_after_grace",
                    s.as_ref().and_then(|s| s.code()),
                    s.as_ref().and_then(proc::exit_signal),
                )
            }
        };
        // Stragglers (children of the agent) die with the group either way.
        proc::kill_group(pid);
        let after_ms = t.elapsed().as_millis() as u64;
        let stderr_bytes = self
            .stderr_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap_or(0);
        let exit = json!({"behaviour": how, "code": code, "signal": signal, "after_stdin_close_ms": after_ms, "pid": pid, "reaped": !proc::pid_exists(pid)});
        (
            exit,
            stderr_bytes,
            self.stream,
            self.agent_requests,
            self.notifications,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    Deadline,
    Until,
}

pub(crate) fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // civil-from-days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

pub fn client_info() -> Value {
    json!({"name": "muster", "title": "muster", "version": env!("CARGO_PKG_VERSION")})
}

/// The ACP `initialize` request params. All client capabilities are off.
pub fn acp_initialize_params() -> Value {
    json!({
        "protocolVersion": 1,
        "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
        "clientInfo": client_info(),
    })
}

fn keys_containing(v: &Value, needle: &str, path: &str, out: &mut Vec<String>) {
    if let Value::Object(m) = v {
        for (k, x) in m {
            let p = if path.is_empty() {
                k.clone()
            } else {
                format!("{path}.{k}")
            };
            if k.to_lowercase().contains(needle) {
                out.push(sanitize::clean_trunc(&p, 80));
            }
            keys_containing(x, needle, &p, out);
        }
    }
}

/// Facts read from an ACP `initialize` result. Anything the handshake does not say is `null`,
/// never guessed.
pub fn acp_facts(result: &Value) -> Value {
    let caps = result
        .get("agentCapabilities")
        .cloned()
        .unwrap_or(Value::Null);
    let auth: Vec<Value> = result
        .get("authMethods")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|m| json!({"id": m.get("id"), "name": m.get("name")}))
                .collect()
        })
        .unwrap_or_default();
    let mut resume = vec![];
    keys_containing(&caps, "resume", "", &mut resume);
    let mut list = vec![];
    keys_containing(&caps, "list", "", &mut list);
    let mut usage = vec![];
    keys_containing(&caps, "usage", "", &mut usage);
    json!({
        "protocol_version": result.get("protocolVersion"),
        "agent_info": result.get("agentInfo"),
        "load_session": caps.get("loadSession"),
        "prompt_capabilities": caps.get("promptCapabilities"),
        "mcp_capabilities": caps.get("mcpCapabilities"),
        "session_capabilities": caps.get("sessionCapabilities"),
        "session_resume_keys": resume,
        "session_list_keys": list,
        "usage_keys_in_handshake": usage,
        "auth_methods": auth,
    })
}

fn base_sheet(m: &Manifest, build: Option<&Build>, argv: &[String]) -> Value {
    json!({
        "agent": m.name, "display": m.display, "driver": m.driver.as_str(),
        "build": build.map(|b| b.name.as_str()).unwrap_or("default"),
        "argv": argv.iter().map(|a| sanitize::clean_trunc(a, 200)).collect::<Vec<_>>(),
        "probed_at": now_rfc3339(), "muster_version": env!("CARGO_PKG_VERSION"),
        "prompt_sent": false, "session_created": false,
        "client_capabilities_advertised": {"fs": false, "terminal": false},
    })
}

fn finish(
    mut sheet: Value,
    status: &str,
    s: Session,
    opts: &ProbeOpts,
    extra: Vec<(&str, Value)>,
) -> Value {
    let (exit, stderr_bytes, stream, reqs, notes) = s.shutdown(opts.grace);
    sheet["status"] = json!(status);
    sheet["stdout"] = stream.to_json();
    sheet["latency_ms"] =
        json!({"first_stdout_byte": stream.first_byte.map(|d| d.as_millis() as u64)});
    sheet["exit"] = exit;
    sheet["stderr_bytes"] = json!(stderr_bytes);
    sheet["agent_requests_to_muster"] = json!(reqs);
    sheet["notifications_seen"] = json!(notes);
    for (k, v) in extra {
        sheet[k] = v;
    }
    sheet
}

/// A sheet with every string and every credential-named field masked: what may be shown or kept.
/// An agent's own text (errors, initialize results, notices) can echo a cookie or a token; this
/// is applied where a sheet is returned, saved and printed, to the complete sheet.
pub fn sanitize_sheet(sheet: &Value) -> Value {
    let mut out = sanitize::mask_value(&sanitize::clean_value(sheet));
    // The models an agent offers are identifiers: the generic credential shape rule (a long run
    // of letters and digits) would turn `gemini-4-hydrogen-medium` into "[redacted]", a route
    // that cannot start. An id that is a valid route id and a display name within bounds skip
    // that one rule (`mask_identifier`); credential headers, assignments, known prefixes and
    // email addresses in them are masked all the same. Any other id or name keeps every rule,
    // and loses its email addresses too.
    // (a display name is shown, never run: the gateway's own names use middle dots,
    // "rocco · rocco · <model>")
    let plain_name = |s: &str| s.chars().count() <= 120;
    if let (Some(src), Some(dst)) = (
        sheet.get("models_offered").and_then(Value::as_array),
        out.get_mut("models_offered").and_then(Value::as_array_mut),
    ) {
        for (s, d) in src.iter().zip(dst.iter_mut()) {
            for (key, ok) in [
                ("id", &crate::routes::valid_id as &dyn Fn(&str) -> bool),
                ("name", &plain_name),
            ] {
                if let Some(v) = s.get(key).and_then(Value::as_str) {
                    let c = sanitize::clean(v);
                    d[key] = json!(if ok(&c) {
                        sanitize::mask_identifier(&c)
                    } else {
                        sanitize::mask_emails(&sanitize::mask_secrets(&c))
                    });
                }
            }
        }
    }
    out
}

/// Probe one agent build. Never panics on agent behaviour; every outcome is a sheet.
pub fn probe_one(m: &Manifest, build: Option<&Build>, argv: &[String], opts: &ProbeOpts) -> Value {
    sanitize_sheet(&probe_one_raw(m, build, argv, opts, false))
}

fn probe_one_raw(
    m: &Manifest,
    build: Option<&Build>,
    argv: &[String],
    opts: &ProbeOpts,
    read_models: bool,
) -> Value {
    let sheet = base_sheet(m, build, argv);
    let session = match Session::spawn(argv, &m.launch_env, opts.timeout) {
        Ok(s) => s,
        Err(e) => {
            let mut sheet = sheet;
            sheet["status"] = json!("spawn_failed");
            sheet["error"] = json!(sanitize::mask_trunc(&e.to_string(), 160));
            return sheet;
        }
    };
    match m.driver {
        Driver::Acp => probe_acp(sheet, session, opts, read_models.then_some(m)),
        Driver::CodexAppServer => probe_codex(sheet, session, opts),
        Driver::ClaudeStream => probe_claude(sheet, session, opts),
    }
}

fn response_to(id: u64) -> impl FnMut(&Frame) -> bool {
    move |f| matches!(f, Frame::Response { id: rid, .. } if rid.as_u64() == Some(id) || rid.as_str() == Some(&id.to_string()))
}

/// The models an ACP agent offers, read with `initialize` + `session/new` and nothing else: no
/// prompt, no model switch. Returns the sheet fields to merge: `session_created` and
/// `models_offered` (banned models dropped) on success, `models_offered_error` otherwise (the
/// field is then absent, so an earlier catalogue is never replaced by a failure).
pub fn capture_models(
    m: &Manifest,
    argv: &[String],
    opts: &ProbeOpts,
) -> Vec<(&'static str, Value)> {
    let mut s = match Session::spawn(argv, &m.launch_env, opts.timeout) {
        Ok(s) => s,
        Err(e) => return model_read_error(e.to_string()),
    };
    if !s.send(&rpc::request(1, "initialize", acp_initialize_params())) {
        let _ = s.shutdown(opts.grace);
        return model_read_error("the agent closed its input".into());
    }
    match s.read_until(s.deadline, response_to(1)) {
        Ok(Some((
            Frame::Response {
                result: Some(_), ..
            },
            _,
        ))) => {}
        Ok(Some((Frame::Response { error, .. }, _))) => {
            let why = error
                .as_ref()
                .and_then(|e| e.get("message").and_then(Value::as_str))
                .unwrap_or("initialize failed")
                .to_string();
            let _ = s.shutdown(opts.grace);
            return model_read_error(format!("initialize: {why}"));
        }
        Ok(_) => {
            let _ = s.shutdown(opts.grace);
            return model_read_error("no answer to initialize".into());
        }
        Err(_) => {
            let _ = s.shutdown(opts.grace);
            return model_read_error("initialize timed out".into());
        }
    }
    let fields = read_session_models(m, &mut s);
    let _ = s.shutdown(opts.grace);
    fields
}

fn model_read_error(why: String) -> Vec<(&'static str, Value)> {
    vec![(
        "models_offered_error",
        json!(sanitize::mask_trunc(&why, 160)),
    )]
}

fn read_session_models(m: &Manifest, s: &mut Session) -> Vec<(&'static str, Value)> {
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let _ = s.send(&rpc::request(
        2,
        "session/new",
        json!({"cwd": cwd, "mcpServers": []}),
    ));
    match s.read_until(s.deadline, response_to(2)) {
        Ok(Some((
            Frame::Response {
                result: Some(r), ..
            },
            _,
        ))) => {
            // where each model runs: what session/new says, else what the agent's own model
            // config says (Grok's `base_url`; read for that field only)
            let models = crate::catalogue::with_endpoints(
                crate::catalogue::parse_session_new(&r),
                &crate::catalogue::config_endpoints(&m.name, &paths::home()),
            );
            vec![
                ("session_created", json!(true)),
                ("models_offered", crate::catalogue::to_json(&models)),
            ]
        }
        Ok(Some((Frame::Response { error, .. }, _))) => {
            let why = error
                .as_ref()
                .and_then(|e| e.get("message").and_then(Value::as_str))
                .unwrap_or("session/new failed")
                .to_string();
            model_read_error(format!("session/new: {why}"))
        }
        Ok(_) => model_read_error("no answer to session/new".into()),
        Err(_) => model_read_error("session/new timed out".into()),
    }
}

fn probe_acp(
    sheet: Value,
    mut s: Session,
    opts: &ProbeOpts,
    catalogue: Option<&Manifest>,
) -> Value {
    if !s.send(&rpc::request(1, "initialize", acp_initialize_params())) {
        return finish(sheet, "stdin_closed_early", s, opts, vec![]);
    }
    let deadline = s.deadline;
    match s.read_until(deadline, response_to(1)) {
        Ok(Some((
            Frame::Response {
                result: Some(r), ..
            },
            at,
        ))) => {
            let facts = acp_facts(&sanitize::clean_value(&r));
            let raw = sanitize::clean_value(&r);
            let mut fields = vec![
                ("latency_initialize_ms", json!(at.as_millis() as u64)),
                ("initialize", raw),
                ("facts", facts),
            ];
            if let Some(manifest) = catalogue {
                fields.extend(read_session_models(manifest, &mut s));
            }
            finish(sheet, "ok", s, opts, fields)
        }
        Ok(Some((Frame::Response { error, .. }, at))) => finish(
            sheet,
            "error_response",
            s,
            opts,
            vec![
                ("latency_initialize_ms", json!(at.as_millis() as u64)),
                (
                    "error",
                    sanitize::clean_value(&error.unwrap_or(Value::Null)),
                ),
            ],
        ),
        Ok(Some(_)) | Ok(None) => finish(sheet, "no_response_before_eof", s, opts, vec![]),
        Err(_) => finish(sheet, "timeout", s, opts, vec![]),
    }
}

/// The most `model/list` pages a probe reads (Codex answers with one).
const MODEL_LIST_PAGES: u64 = 10;

fn probe_codex(sheet: Value, mut s: Session, opts: &ProbeOpts) -> Value {
    let init = json!({"clientInfo": client_info(), "capabilities": {}});
    if !s.send(&rpc::request(1, "initialize", init)) {
        return finish(sheet, "stdin_closed_early", s, opts, vec![]);
    }
    let deadline = s.deadline;
    let (init_result, at) = match s.read_until(deadline, response_to(1)) {
        Ok(Some((
            Frame::Response {
                result: Some(r), ..
            },
            at,
        ))) => (sanitize::clean_value(&r), at),
        Ok(Some((Frame::Response { error, .. }, at))) => {
            return finish(
                sheet,
                "error_response",
                s,
                opts,
                vec![
                    ("latency_initialize_ms", json!(at.as_millis() as u64)),
                    (
                        "error",
                        sanitize::clean_value(&error.unwrap_or(Value::Null)),
                    ),
                ],
            )
        }
        Ok(_) => return finish(sheet, "no_response_before_eof", s, opts, vec![]),
        Err(_) => return finish(sheet, "timeout", s, opts, vec![]),
    };
    let mut extra = vec![
        ("latency_initialize_ms", json!(at.as_millis() as u64)),
        ("initialize", init_result),
    ];
    // model/list needs the `initialized` notification first. It lists models; it starts no thread.
    // Its pages are followed (at most MODEL_LIST_PAGES) so the catalogue is the whole list.
    let _ = s.send(&rpc::notification("initialized", json!({})));
    let mut status = "ok";
    let mut failed = false;
    let mut pages: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut first_at = None;
    for page in 0..MODEL_LIST_PAGES {
        let id = 2 + page;
        let params = match &cursor {
            Some(c) => json!({"cursor": c}),
            None => json!({}),
        };
        let _ = s.send(&rpc::request(id, "model/list", params));
        match s.read_until(deadline, response_to(id)) {
            Ok(Some((
                Frame::Response {
                    result: Some(r), ..
                },
                at,
            ))) => {
                first_at.get_or_insert(at);
                let r = sanitize::clean_value(&r);
                cursor = r
                    .get("nextCursor")
                    .and_then(Value::as_str)
                    .filter(|c| !c.is_empty())
                    .map(str::to_string);
                pages.push(r);
                if cursor.is_none() {
                    break;
                }
            }
            Ok(Some((Frame::Response { error, .. }, _))) => {
                extra.push((
                    "model_list_error",
                    sanitize::clean_value(&error.unwrap_or(Value::Null)),
                ));
                failed = true;
                break;
            }
            Ok(_) => {
                status = "model_list_no_response";
                failed = true;
                break;
            }
            Err(_) => {
                status = "model_list_timeout";
                failed = true;
                break;
            }
        }
    }
    if let Some(at) = first_at {
        let models: Vec<Value> = pages
            .iter()
            .flat_map(|r| {
                r.get("data")
                    .or_else(|| r.get("models"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            })
            .collect();
        let ids: Vec<Value> = models
            .iter()
            .take(200)
            .map(|m| {
                m.get("id")
                    .or_else(|| m.get("model"))
                    .cloned()
                    .unwrap_or(Value::Null)
            })
            .collect();
        extra.push(("latency_model_list_ms", json!(at.as_millis() as u64)));
        extra.push((
            "model_list",
            json!({"count": models.len(), "ids": ids, "next_cursor": cursor}),
        ));
        // The models Codex offers, kept as an ACP agent's catalogue: Codex's routes are built from
        // them (see `routes::lists_offered_models`). A list that failed part way is not kept, so
        // an earlier catalogue is never replaced by a partial one.
        if !failed {
            extra.push((
                "models_offered",
                crate::catalogue::to_json(&crate::catalogue::parse_model_list_pages(&pages)),
            ));
        }
    }
    finish(sheet, status, s, opts, extra)
}

/// The result of one request, or why there is none (an agent's error text is masked and cut).
fn result_of(r: Result<Option<(Frame, Duration)>, Wait>, what: &str) -> Result<Value, String> {
    match r {
        Ok(Some((
            Frame::Response {
                result: Some(v), ..
            },
            _,
        ))) => Ok(v),
        Ok(Some((Frame::Response { error, .. }, _))) => Err(format!(
            "{what}: {}",
            sanitize::mask_trunc(
                error
                    .as_ref()
                    .and_then(|e| e.get("message").and_then(Value::as_str))
                    .unwrap_or("error"),
                160
            )
        )),
        Ok(_) => Err(format!("{what}: no answer")),
        Err(_) => Err(format!("{what}: timed out")),
    }
}

/// The plan windows Codex itself reports for the account it is signed in with: its app-server
/// started as a session of the agent's first build would be (same argv, same launch env), then
/// `initialize`, `initialized` and `account/rateLimits/read` and nothing else. No thread is
/// started and no prompt is sent. Returns the `account/rateLimits/read` result (strings cleaned),
/// or why there is none. The child is killed and reaped either way.
pub fn codex_rate_limits(m: &Manifest, opts: &ProbeOpts) -> Result<Value, String> {
    if m.driver != Driver::CodexAppServer {
        return Err(format!(
            "{} does not speak the Codex app-server protocol",
            m.name
        ));
    }
    let resolved = registry::resolve(m).ok_or_else(|| format!("{} is not installed", m.display))?;
    let b = m.builds.first();
    if b.is_some_and(|b| !b.probe) {
        return Err("its first build may not be started without a person".into());
    }
    let argv = registry::headless_argv(m, b, &resolved);
    let mut s = Session::spawn(&argv, &m.launch_env, opts.timeout)
        .map_err(|e| sanitize::mask_trunc(&e.to_string(), 160))?;
    let deadline = s.deadline;
    let init = json!({"clientInfo": client_info(), "capabilities": {}});
    let out = if s.send(&rpc::request(1, "initialize", init)) {
        result_of(s.read_until(deadline, response_to(1)), "initialize").and_then(|_| {
            let _ = s.send(&rpc::notification("initialized", json!({})));
            // a background read: the reset-credit detail lookup is skipped (the count stays)
            let _ = s.send(&rpc::request(
                2,
                "account/rateLimits/read",
                json!({"excludeResetCreditDetails": true}),
            ));
            result_of(
                s.read_until(deadline, response_to(2)),
                "account/rateLimits/read",
            )
        })
    } else {
        Err("the agent closed its input".into())
    };
    let _ = s.shutdown(opts.grace);
    out.map(|v| sanitize::clean_value(&v))
}

fn probe_claude(sheet: Value, mut s: Session, opts: &ProbeOpts) -> Value {
    // No user message is written. We only watch for an init event.
    let until = Instant::now() + opts.claude_init_wait;
    let mut first_types: Vec<String> = vec![];
    let r = s.read_until(until, |f| {
        if let Frame::Other(v) = f {
            let t = format!(
                "{}/{}",
                v.get("type").and_then(Value::as_str).unwrap_or("?"),
                v.get("subtype").and_then(Value::as_str).unwrap_or("")
            );
            if first_types.len() < 20 {
                first_types.push(sanitize::clean_trunc(&t, 60));
            }
            return v.get("type").and_then(Value::as_str) == Some("system")
                && v.get("subtype").and_then(Value::as_str) == Some("init");
        }
        false
    });
    match r {
        Ok(Some((Frame::Other(v), at))) => {
            let v = sanitize::clean_value(&v);
            let count = |k: &str| v.get(k).and_then(Value::as_array).map(Vec::len);
            let facts = json!({
                "init_before_first_message": true,
                "init_event_keys": v.as_object().map(|m| m.keys().cloned().collect::<Vec<_>>()),
                "model": v.get("model"), "permission_mode": v.get("permissionMode"),
                "claude_code_version": v.get("claude_code_version"), "output_style": v.get("output_style"),
                "tools": count("tools"), "mcp_servers": count("mcp_servers"), "slash_commands": count("slash_commands"),
                "has_session_id": v.get("session_id").is_some(),
            });
            finish(
                sheet,
                "ok",
                s,
                opts,
                vec![
                    ("latency_init_ms", json!(at.as_millis() as u64)),
                    ("facts", facts),
                    ("first_event_types", json!(first_types)),
                ],
            )
        }
        Ok(_) => {
            let facts = json!({"init_before_first_message": false, "note": "stdout closed before any init event"});
            finish(
                sheet,
                "no_init_before_first_message",
                s,
                opts,
                vec![("facts", facts), ("first_event_types", json!(first_types))],
            )
        }
        Err(Wait::Deadline) => finish(
            sheet,
            "timeout",
            s,
            opts,
            vec![("first_event_types", json!(first_types))],
        ),
        Err(Wait::Until) => {
            let facts = json!({"init_before_first_message": false, "note": format!("no init event within {} ms with no user message written", opts.claude_init_wait.as_millis())});
            finish(
                sheet,
                "no_init_before_first_message",
                s,
                opts,
                vec![("facts", facts), ("first_event_types", json!(first_types))],
            )
        }
    }
}

/// Where sheets live: `<muster home>/probe/<agent>.json`.
pub fn sheet_path(agent: &str) -> PathBuf {
    paths::muster_home()
        .join("probe")
        .join(format!("{agent}.json"))
}

/// Write a sheet atomically: directory 0700, file 0600.
pub fn save_sheet(agent: &str, sheet: &Value) -> std::io::Result<PathBuf> {
    let path = sheet_path(agent);
    // An agent's text can echo a credential: whatever the caller did, the complete sheet is
    // masked on the way to disk (the carried-forward list included, below).
    let mut masked_sheet = sanitize_sheet(sheet);
    if let Some(e) = masked_sheet
        .get("models_offered_error")
        .and_then(Value::as_str)
    {
        masked_sheet["models_offered_error"] = json!(sanitize::mask_trunc(e, 160));
    }
    let sheet = &masked_sheet;
    // A probe that could not read the model list does not erase the list an earlier one saved.
    let mut carried;
    let mut sheet = sheet;
    if sheet.get("models_offered").is_none() && sheet.get("models_offered_error").is_some() {
        if let Some(old) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.get("models_offered").cloned())
        {
            carried = sheet.clone();
            carried["models_offered"] = old;
            carried = sanitize_sheet(&carried);
            sheet = &carried;
        }
    }
    let dir = path.parent().expect("has parent");
    let home = paths::muster_home();
    for d in [home.as_path(), dir] {
        if !d.exists() {
            crate::fsx::create_private_dir_all(d)?;
        }
        crate::fsx::set_private_dir(d)?;
    }
    let tmp = dir.join(format!(".{agent}.json.tmp{}", std::process::id()));
    let mut f = crate::fsx::private_open_options()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    f.write_all(
        serde_json::to_string_pretty(sheet)
            .unwrap_or_default()
            .as_bytes(),
    )?;
    f.write_all(b"\n")?;
    f.sync_all()?;
    drop(f);
    crate::fsx::set_private_file(&tmp)?;
    // Windows: rename over an existing file replaces it (std uses MOVEFILE_REPLACE_EXISTING).
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Read the model list of every installed agent that reports one (the ACP agents' `session/new`,
/// Codex's `model/list`; see [`crate::routes::lists_offered_models`]), or just `only`, again and
/// save it in the agent's probe sheet. Agents are independent children, probed side by side.
/// Returns one row per agent: its name and how many models it offered, or why it could not say.
pub fn refresh_catalogues(
    reg: &Registry,
    only: Option<&str>,
    opts: &ProbeOpts,
) -> Vec<(String, Result<usize, String>)> {
    let names: Vec<&str> = reg
        .agents
        .iter()
        .filter(|m| crate::routes::lists_offered_models(m))
        .filter(|m| only.is_none_or(|o| o == m.name))
        .map(|m| m.name.as_str())
        .collect();
    std::thread::scope(|sc| {
        let hs: Vec<_> = names
            .iter()
            .map(|n| (*n, sc.spawn(move || probe_agent(reg, n, None, opts))))
            .collect();
        hs.into_iter()
            .map(|(n, h)| {
                let sheet = h
                    .join()
                    .unwrap_or_else(|_| json!({"status": "internal_error"}));
                let st = sheet["status"].as_str().unwrap_or("?").to_string();
                if st == "not_installed" || st == "not_probed" {
                    return (n.to_string(), Err(format!("{n} is not installed")));
                }
                let r = match sheet.get("models_offered").and_then(Value::as_array) {
                    Some(a) => Ok(a.len()),
                    None => Err(sheet["models_offered_error"]
                        .as_str()
                        .map(|e| sanitize::mask_trunc(e, 160))
                        .unwrap_or_else(|| format!("probe {st}"))),
                };
                let _ = save_sheet(n, &sheet);
                let acp = reg.get(n).is_some_and(|m| m.driver == Driver::Acp);
                if r.is_ok() && acp {
                    // the agent just opened a session: an old sign-in failure no longer holds
                    // (Codex's model/list opens none, so it proves nothing about its sign-in)
                    let build = reg
                        .get(n)
                        .and_then(|m| m.builds.first())
                        .map_or("", |b| b.name.as_str());
                    crate::accounts::clear_start_error(&paths::muster_home(), n, build);
                }
                (n.to_string(), r)
            })
            .collect()
    })
}

/// Probe an agent through the registry: install check, launch gate, build choice.
pub fn probe_agent(reg: &Registry, name: &str, build: Option<&str>, opts: &ProbeOpts) -> Value {
    let Some(m) = reg.get(name) else {
        return json!({"agent": name, "status": "unknown_agent"});
    };
    let b = match build {
        Some(bn) => match m.builds.iter().find(|b| b.name == bn) {
            Some(b) => Some(b),
            None => return json!({"agent": name, "build": bn, "status": "unknown_build"}),
        },
        None => m.builds.first(),
    };
    let Some(resolved) = registry::resolve(m) else {
        let mut s = base_sheet(m, b, &[]);
        s["status"] = json!("not_installed");
        return s;
    };
    let argv = registry::headless_argv(m, b, &resolved);
    if let Some(b) = b {
        if !b.probe {
            let mut s = base_sheet(m, Some(b), &argv);
            s["status"] = json!("not_probed");
            s["reason"] = json!(format!(
                "build {} is not probed: {}",
                b.name,
                sanitize::clean(&b.via)
            ));
            return s;
        }
        let exec0 = if b.exec.is_empty() {
            resolved.path.clone()
        } else {
            paths::expand(&b.exec[0])
        };
        if !paths::is_executable(&exec0) {
            let mut s = base_sheet(m, Some(b), &argv);
            s["status"] = json!("not_installed");
            s["reason"] = json!(format!("build {} executable is missing", b.name));
            return s;
        }
    }
    // DSH is pinned to the gateway. Its handshake must never start a default session.
    sanitize_sheet(&probe_one_raw(m, b, &argv, opts, !m.route_required))
}

pub fn summary_line(sheet: &Value) -> String {
    let st = sheet["status"].as_str().unwrap_or("?");
    let get = |p: &[&str]| {
        p.iter()
            .try_fold(sheet, |v, k| v.get(*k))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let clean = get(&["stdout", "clean"]);
    let lat = get(&["latency_initialize_ms"])
        .as_u64()
        .or_else(|| get(&["latency_init_ms"]).as_u64());
    let exit = get(&["exit", "behaviour"]);
    let model_error = sheet["models_offered_error"]
        .as_str()
        .map(|reason| {
            format!(
                "; model list unavailable ({})",
                sanitize::mask_trunc(reason, 160)
            )
        })
        .unwrap_or_default();
    format!(
        "{:8} {:30} stdout_clean={} latency={} exit={}{}",
        sheet["agent"].as_str().unwrap_or("?"),
        st,
        clean,
        lat.map(|l| format!("{l}ms")).unwrap_or_else(|| "-".into()),
        exit,
        model_error
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_explains_a_refused_session_after_a_successful_handshake() {
        let sheet = json!({"agent": "kimi", "status": "ok", "models_offered_error": "session/new: Authentication required"});
        assert!(summary_line(&sheet).contains("Authentication required"));
    }

    #[test]
    fn rfc3339_is_well_formed() {
        let t = now_rfc3339();
        assert_eq!(t.len(), 20);
        assert!(t.starts_with("20") && t.ends_with('Z'));
    }

    #[test]
    fn initialize_params_advertise_nothing() {
        let p = acp_initialize_params();
        assert_eq!(p["protocolVersion"], 1);
        assert_eq!(p["clientCapabilities"]["fs"]["readTextFile"], false);
        assert_eq!(p["clientCapabilities"]["fs"]["writeTextFile"], false);
        assert_eq!(p["clientCapabilities"]["terminal"], false);
    }

    #[test]
    fn facts_read_only_what_the_handshake_says() {
        let r = json!({"protocolVersion": 1, "agentInfo": {"name": "x"}, "authMethods": [{"id": "login", "name": "Log in"}],
            "agentCapabilities": {"loadSession": true, "promptCapabilities": {"image": true}, "sessionCapabilities": {"resume": {}, "list": {}}}});
        let f = acp_facts(&r);
        assert_eq!(f["load_session"], true);
        assert_eq!(f["auth_methods"][0]["id"], "login");
        assert_eq!(f["session_resume_keys"][0], "sessionCapabilities.resume");
        assert_eq!(f["usage_keys_in_handshake"], json!([]));
        let none = acp_facts(&json!({}));
        assert!(none["load_session"].is_null());
    }
}

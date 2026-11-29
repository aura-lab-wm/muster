//! muster-drivers: one `Driver` trait over three protocols.
//!
//! * `acp`: Agent Client Protocol over stdio (grok, qwen, kimi, agy, muse, copilot)
//! * `claude_stream`: Claude Code's `-p --output-format stream-json` (both directions)
//! * `codex_app_server`: `codex app-server` JSON-RPC over stdio
//!
//! Each driver is a small state machine ([`proto::Proto`]) that turns the agent's frames into
//! [`muster_core::event::Event`]s and turns [`Command`]s into the agent's frames. A shared actor
//! owns the child (own process group, one task per stream, one writer) and always reaps it.

pub mod acp;
mod acp_context;
pub mod claude_context;
pub mod claude_stream;
pub mod codex_app_server;
mod codex_context;
pub mod grokhome;
pub mod hooks;
pub mod host;
pub mod launch;
pub mod proto;
pub mod session;
pub mod timing;

use anyhow::Result;
use muster_core::event::{Event, PermKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;

/// What muster does with a permission request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    /// muster answers `allow_once` and logs `PermissionDecided{by: policy}`. The default.
    #[default]
    Bypass,
    /// The request is emitted and the driver waits for a `PermissionResponse`.
    Ask,
}

/// A command into a session. These are the JSON lines `muster chat` reads from stdin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    Prompt {
        text: String,
    },
    Steer {
        text: String,
    },
    Cancel,
    #[serde(rename = "permission")]
    PermissionResponse {
        id: String,
        option: PermKind,
    },
    SetModel {
        model: String,
    },
    /// Ask the agent for a breakdown of its context window now (the answer arrives as a
    /// `context_usage` event): Claude Code's own, an ACP agent's own report (qwen) or what it has
    /// reported so far. The Codex driver ignores it.
    ContextUsage,
    /// [`Command::ContextUsage`] asked by id: the snapshot that answers it carries the id
    /// (Claude); a context edit accepts only that answer.
    ContextRequest {
        id: String,
    },
    Close,
}

/// Everything a driver needs to start one agent session. Its `Debug` output names the extra
/// environment variables but never prints their values (one of them carries the gateway key).
#[derive(Clone)]
pub struct LaunchSpec {
    pub agent: String,
    pub build: String,
    /// The route asked for (`None` = the agent's own default).
    pub route: Option<String>,
    pub cwd: PathBuf,
    pub policy: Policy,
    /// muster's own session id.
    pub session: String,
    /// The complete command, launcher included when the route needs one.
    pub argv: Vec<String>,
    /// Extra environment for this child only (never process-global).
    pub env: Vec<(String, String)>,
    /// The model the driver itself must select (Codex `thread/start`), when the route names one.
    pub model: Option<String>,
    /// What the route asked for (the planned expected model), for a driver that reads the model
    /// of every turn itself: Claude checks each turn's `system/init` against it, the first turn
    /// included, and ends the session on any other model. `None` = no route: the first turn's
    /// model is the one later turns are checked against.
    pub expect_model: Option<String>,
    /// A model the agent itself offered, which the ACP driver must select by its plain id before
    /// the session is ready (not DSH's provider-pinned pair). It fails the start when the agent
    /// cannot switch to it.
    pub select_model: Option<String>,
    /// No model is asked for (the Default route): the ACP driver reads the agent's live model
    /// before ready and fails the start when it is missing or not allowed.
    pub verify_default: bool,
    /// Model ids the ACP driver refuses for the whole session, whatever the agent advertises: the
    /// agent's own config sends them to an endpoint of the denylisted family (Grok's `base_url`,
    /// see `catalogue::config_endpoints`). The Default the agent picks, a selected model and a
    /// later switch are all checked against them.
    pub rejected_ids: Vec<String>,
    /// Emit unmapped agent payloads as `Raw` events.
    pub raw: bool,
    pub handshake_timeout: Duration,
    /// After `Close`, how long the child gets to exit before its process group is killed.
    pub grace: Duration,
    /// Turns the session already ran before this process (a restart with `--resume`): the
    /// driver numbers its context snapshots after them.
    pub turns_before: u32,
    /// The session's clock: event times count from this instant (a restarted agent keeps the
    /// session's clock). `None`: from the spawn.
    pub clock: Option<std::time::Instant>,
    /// The conversation a restart resumes (`--resume <id>`): the agent must name this id when it
    /// starts, or it did not resume and the session is stopped.
    pub resume_id: Option<String>,
}

impl std::fmt::Debug for LaunchSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let env_names: Vec<&str> = self.env.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("LaunchSpec")
            .field("agent", &self.agent)
            .field("build", &self.build)
            .field("route", &self.route)
            .field("cwd", &self.cwd)
            .field("policy", &self.policy)
            .field("session", &self.session)
            .field("argv", &self.argv)
            .field("env (names only)", &env_names)
            .field("model", &self.model)
            .field("expect_model", &self.expect_model)
            .field("select_model", &self.select_model)
            .field("verify_default", &self.verify_default)
            .field("rejected_ids (count)", &self.rejected_ids.len())
            .field("raw", &self.raw)
            .field("handshake_timeout", &self.handshake_timeout)
            .field("grace", &self.grace)
            .field("turns_before", &self.turns_before)
            .field("resume_id", &self.resume_id)
            .finish()
    }
}

impl LaunchSpec {
    pub fn new(agent: &str, build: &str, session: &str, cwd: PathBuf, argv: Vec<String>) -> Self {
        LaunchSpec {
            agent: agent.into(),
            build: build.into(),
            route: None,
            cwd,
            policy: Policy::Bypass,
            session: session.into(),
            argv,
            env: Vec::new(),
            model: None,
            expect_model: None,
            select_model: None,
            verify_default: false,
            rejected_ids: Vec::new(),
            raw: false,
            handshake_timeout: Duration::from_secs(30),
            grace: Duration::from_secs(3),
            turns_before: 0,
            clock: None,
            resume_id: None,
        }
    }
}

/// What the handshake learned.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SessionInfo {
    pub pid: Option<u32>,
    pub model_reported: Option<String>,
    pub agent_session_id: Option<String>,
    pub capabilities: Value,
}

/// How the child ended, and what the driver could not map.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    /// The leader's exit could not be observed safely, so its process group was not signalled:
    /// whatever it left running is not confirmed ended.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub group_unconfirmed: bool,
    /// The process group had to be killed (it did not exit within the grace period).
    pub killed: bool,
    /// Payloads seen but not mapped to an event, by name. Counted, never silently dropped.
    pub unmapped: BTreeMap<String, u64>,
}

/// The driver contract. Events arrive on the `Sender` given at construction.
pub trait Driver: Send {
    /// Spawn the child (through the launcher when the spec's argv has one), perform the
    /// handshake and open a session.
    fn start(&mut self, spec: &LaunchSpec) -> impl Future<Output = Result<SessionInfo>> + Send;
    /// Send one command.
    fn send(&mut self, cmd: Command) -> impl Future<Output = Result<()>> + Send;
    /// Switch the session to another model and wait for the agent to confirm it. `Ok` carries the
    /// model the agent confirmed, as it named it, when its answer names one (Claude resolves an
    /// alias: `sonnet` -> `claude-sonnet-5-5`). `Err` (a plain reason) means the session's
    /// recorded model stands: after an explicit refusal the session carries on, and after any
    /// uncertain outcome (no answer in time, an answer that does not confirm the model) the
    /// session has been ended. The caller has already checked that `model` is a plan route of
    /// this session's agent and build.
    fn switch_model(
        &mut self,
        model: String,
        expect: Option<String>,
    ) -> impl Future<Output = Result<Option<String>>> + Send;
    /// One control request of muster's context edits (Claude's `mcp_toggle`), waited for: `Ok` is
    /// the agent's response object. Agents with no such request refuse it.
    fn control(&mut self, req: Value) -> impl Future<Output = Result<Value>> + Send;
    /// Kill the agent's process group at once (no grace) and reap it.
    fn kill(&mut self) -> impl Future<Output = Result<ExitInfo>> + Send;
    /// Graceful close, then kill the process group after the grace period; always reaps.
    fn close(&mut self) -> impl Future<Output = Result<ExitInfo>> + Send;
}

pub type AcpDriver = proto::ProtoDriver<acp::Acp>;
pub type ClaudeStreamDriver = proto::ProtoDriver<claude_stream::ClaudeStream>;
pub type CodexAppServerDriver = proto::ProtoDriver<codex_app_server::CodexAppServer>;

/// The driver for a manifest's `driver` kind.
pub enum AnyDriver {
    Acp(AcpDriver),
    ClaudeStream(ClaudeStreamDriver),
    CodexAppServer(CodexAppServerDriver),
}

impl AnyDriver {
    pub(crate) fn termination(&self) -> Option<proto::Termination> {
        match self {
            Self::Acp(d) => d.termination.clone(),
            Self::ClaudeStream(d) => d.termination.clone(),
            Self::CodexAppServer(d) => d.termination.clone(),
        }
    }

    pub fn new(kind: muster_core::manifest::Driver, tx: mpsc::Sender<Event>) -> AnyDriver {
        use muster_core::manifest::Driver as K;
        match kind {
            K::Acp => AnyDriver::Acp(proto::ProtoDriver::new(tx)),
            K::ClaudeStream => AnyDriver::ClaudeStream(proto::ProtoDriver::new(tx)),
            K::CodexAppServer => AnyDriver::CodexAppServer(proto::ProtoDriver::new(tx)),
        }
    }
}

impl Driver for AnyDriver {
    async fn start(&mut self, spec: &LaunchSpec) -> Result<SessionInfo> {
        match self {
            AnyDriver::Acp(d) => d.start(spec).await,
            AnyDriver::ClaudeStream(d) => d.start(spec).await,
            AnyDriver::CodexAppServer(d) => d.start(spec).await,
        }
    }
    async fn send(&mut self, cmd: Command) -> Result<()> {
        match self {
            AnyDriver::Acp(d) => d.send(cmd).await,
            AnyDriver::ClaudeStream(d) => d.send(cmd).await,
            AnyDriver::CodexAppServer(d) => d.send(cmd).await,
        }
    }
    async fn switch_model(
        &mut self,
        model: String,
        expect: Option<String>,
    ) -> Result<Option<String>> {
        match self {
            AnyDriver::Acp(d) => d.switch_model(model, expect).await,
            AnyDriver::ClaudeStream(d) => d.switch_model(model, expect).await,
            AnyDriver::CodexAppServer(d) => d.switch_model(model, expect).await,
        }
    }
    async fn control(&mut self, req: Value) -> Result<Value> {
        match self {
            AnyDriver::Acp(d) => d.control(req).await,
            AnyDriver::ClaudeStream(d) => d.control(req).await,
            AnyDriver::CodexAppServer(d) => d.control(req).await,
        }
    }
    async fn kill(&mut self) -> Result<ExitInfo> {
        match self {
            AnyDriver::Acp(d) => d.kill().await,
            AnyDriver::ClaudeStream(d) => d.kill().await,
            AnyDriver::CodexAppServer(d) => d.kill().await,
        }
    }
    async fn close(&mut self) -> Result<ExitInfo> {
        match self {
            AnyDriver::Acp(d) => d.close().await,
            AnyDriver::ClaudeStream(d) => d.close().await,
            AnyDriver::CodexAppServer(d) => d.close().await,
        }
    }
}

#[cfg(test)]
mod launch_spec_debug_tests {
    use super::LaunchSpec;

    #[test]
    fn debug_output_names_env_vars_but_never_prints_their_values() {
        let mut spec = LaunchSpec::new(
            "dsh",
            "default",
            "s1",
            std::path::PathBuf::from("/tmp"),
            vec!["dsh".into()],
        );
        spec.env
            .push(("GATEWAY_MASTER_KEY".into(), "not-a-real-value-123".into()));
        let shown = format!("{spec:?}");
        assert!(shown.contains("GATEWAY_MASTER_KEY"));
        assert!(!shown.contains("not-a-real-value-123"));
    }
}

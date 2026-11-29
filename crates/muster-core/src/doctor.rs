//! `muster agents` and `muster doctor`: what is installed, what resolves, what is healthy.

use crate::manifest::Manifest;
use crate::registry::{self, AgentInfo, Registry};
use crate::{denylist, patcher, sanitize};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

pub const HUB_ADDR: &str = "127.0.0.1:8185";
pub const METER_ADDR: &str = "127.0.0.1:4110";
pub const METER_HEALTH_PATH: &str = "/__meter/health";

/// The optional companion tools whose services the doctor checks. A service is checked only
/// when its tool is installed: without the tool the service is not set up, which is no fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Companions {
    /// The DSH hub's CLI (`dsh-hub`): the hub answers on [`HUB_ADDR`].
    pub hub: bool,
    /// The gateway launcher (`rocco-agents`): the gateway's meter front door answers on
    /// [`METER_ADDR`].
    pub gateway: bool,
}

impl Companions {
    /// What is installed here.
    pub fn detect() -> Companions {
        Companions {
            hub: crate::plan_windows::locate_dsh_hub().is_some(),
            gateway: crate::routes::locate_rocco_agents().is_some(),
        }
    }
}

/// Everything `agents` and `doctor` share: resolved binaries and patch state, gathered in parallel.
pub struct Inventory {
    pub infos: Vec<AgentInfo>,
    pub patch: patcher::PatchStatus,
}

pub fn inventory(reg: &Registry) -> Inventory {
    let known: Vec<&str> = reg.agents.iter().map(|m| m.name.as_str()).collect();
    std::thread::scope(|s| {
        let handles: Vec<_> = reg
            .agents
            .iter()
            .map(|m| s.spawn(move || registry::inspect(m)))
            .collect();
        let patch = s.spawn(|| patcher::status(&known));
        Inventory {
            infos: handles
                .into_iter()
                .map(|h| h.join().expect("inspect thread"))
                .collect(),
            patch: patch.join().expect("patcher thread"),
        }
    })
}

/// [`inventory`], saving what it read under `muster_home` for the server's next start (see
/// `invcache`): what `muster agents`, `muster doctor`, `muster fleet` and `muster routes` read. The saved
/// file is never taken as exact, so a one-shot process asks every binary (as `inventory` does).
pub fn inventory_saved(reg: &Registry, muster_home: &std::path::Path) -> Inventory {
    crate::invcache::read(reg, Some(muster_home), crate::invcache::Reuse::Exact).inventory
}

/// `footer footer wired` -> `footer wired`: agent-patcher repeats the word it just printed in its
/// state column. Repeated neighbours collapse; control bytes were already stripped.
pub fn tidy_words(s: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for w in s.split_whitespace() {
        if out.last().is_none_or(|l| !l.eq_ignore_ascii_case(w)) {
            out.push(w);
        }
    }
    out.join(" ")
}

/// A patch state with its detail tidied.
fn patch_json(p: &patcher::PatchState) -> Value {
    let mut v = p.to_json();
    v["detail"] = json!(tidy_words(&p.detail));
    v
}

pub fn agents_json(inv: &Inventory) -> Value {
    let agents: Vec<Value> = inv
        .infos
        .iter()
        .map(|i| {
            let patch = inv.patch.by_agent.get(&i.name).map(patch_json);
            json!({
                "name": i.name, "display": i.display, "installed": i.installed, "path": i.path,
                "resolved_via": i.resolved_via, "version": i.version, "version_error": i.version_error,
                "driver": i.driver, "builds": i.builds, "patch": patch,
            })
        })
        .collect();
    json!({
        "agents": agents,
        "installed": inv.infos.iter().filter(|i| i.installed).count(),
        "total": inv.infos.len(),
        "agent_patcher": {"path": inv.patch.binary.as_ref().map(|p| p.to_string_lossy().into_owned()), "error": inv.patch.error},
    })
}

/// TCP connect to a loopback address. No bytes are sent.
pub fn tcp_reachable(addr: &str, timeout: Duration) -> bool {
    addr.parse::<SocketAddr>()
        .ok()
        .is_some_and(|a| TcpStream::connect_timeout(&a, timeout).is_ok())
}

/// One plain GET to a loopback address, no credentials. Returns (status, body prefix).
pub fn http_get_loopback(
    addr: &str,
    path: &str,
    timeout: Duration,
) -> Result<(u16, String), String> {
    let a: SocketAddr = addr.parse().map_err(|_| "bad address".to_string())?;
    if !a.ip().is_loopback() {
        return Err("refusing a non-loopback address".into());
    }
    let mut s = TcpStream::connect_timeout(&a, timeout).map_err(|e| e.kind().to_string())?;
    s.set_read_timeout(Some(timeout)).ok();
    s.set_write_timeout(Some(timeout)).ok();
    write!(
        s,
        "GET {path} HTTP/1.0\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .map_err(|e| e.kind().to_string())?;
    let mut buf = Vec::new();
    let _ = s.take(64 * 1024).read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or("no HTTP status")?;
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    Ok((status, sanitize::clean_trunc(body, 200)))
}

pub fn doctor_agent(m: &Manifest, i: &AgentInfo, patch: Option<&patcher::PatchState>) -> Value {
    let headless_resolved = i.headless.is_some();
    let start_allowed = headless_resolved;
    let (headline, fix) = verdict(m, i, headless_resolved);
    json!({
        "name": m.name,
        "display": m.display,
        "ready": i.installed && start_allowed,
        "headline": headline,
        "fix": fix,
        "binary_found": i.installed,
        "path": i.path,
        "version": i.version,
        "version_error": i.version_error,
        "driver": i.driver,
        "headless_resolved": headless_resolved,
        "headless_command": i.headless,
        "start_allowed": start_allowed,
        "patch": patch.map(patch_json),
        "drift": patch.and_then(|p| p.drift.clone()),
    })
}

/// One short human line for an agent's row, and what to do about it when the fix is known.
fn verdict(m: &Manifest, i: &AgentInfo, headless_resolved: bool) -> (String, Option<String>) {
    if !i.installed {
        return (
            "Not installed".into(),
            Some(format!("Install {}, then run the check again.", m.display)),
        );
    }
    if !headless_resolved {
        return ("No headless command found".into(), None);
    }
    ("Ready to start".into(), None)
}

pub fn doctor_json(reg: &Registry, inv: &Inventory) -> Value {
    doctor_json_with(reg, inv, Companions::detect())
}

/// [`doctor_json`] for the companion tools `companions` says are installed: `services` holds a
/// check for each of them only, and `agent_patcher.found` says whether `agent-patcher` is.
pub fn doctor_json_with(reg: &Registry, inv: &Inventory, companions: Companions) -> Value {
    let agents: Vec<Value> = reg
        .agents
        .iter()
        .zip(&inv.infos)
        .map(|(m, i)| doctor_agent(m, i, inv.patch.by_agent.get(&m.name)))
        .collect();
    let (hub, meter) = std::thread::scope(|s| {
        let h = companions
            .hub
            .then(|| s.spawn(|| tcp_reachable(HUB_ADDR, Duration::from_secs(2))));
        let m = companions.gateway.then(|| {
            s.spawn(|| http_get_loopback(METER_ADDR, METER_HEALTH_PATH, Duration::from_secs(3)))
        });
        (
            h.map(|h| h.join().unwrap_or(false)),
            m.map(|m| m.join().unwrap_or(Err("panic".into()))),
        )
    });
    let mut services = serde_json::Map::new();
    if let Some(hub) = hub {
        services.insert("hub".into(), json!({"addr": HUB_ADDR, "reachable": hub}));
    }
    if let Some(meter) = meter {
        services.insert(
            "meter_front_door".into(),
            json!({
                "addr": METER_ADDR, "path": METER_HEALTH_PATH,
                "reachable": meter.is_ok(),
                "http_status": meter.as_ref().ok().map(|m| m.0),
                "healthy": meter.as_ref().is_ok_and(|m| m.0 == 200),
                "error": meter.as_ref().err(),
            }),
        );
    }
    let drifted: Vec<&str> = reg
        .agents
        .iter()
        .filter(|m| {
            inv.patch
                .by_agent
                .get(&m.name)
                .is_some_and(|p| p.drift.is_some())
        })
        .map(|m| m.name.as_str())
        .collect();
    let resolved = agents
        .iter()
        .filter(|a| a["headless_resolved"] == true)
        .count();
    let ready = agents.iter().filter(|a| a["ready"] == true).count();
    let refused: Vec<&str> = agents
        .iter()
        .filter(|a| a["binary_found"] == true && a["start_allowed"] == false)
        .filter_map(|a| a["name"].as_str())
        .collect();
    let mut v = json!({
        "agents": agents,
        "services": services,
        "agent_patcher": {
            "found": inv.patch.binary.is_some(),
            "path": inv.patch.binary.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "error": inv.patch.error,
            "drift": drifted,
        },
        "summary": {
            "agents_total": reg.agents.len(),
            "headless_resolved": resolved,
            "ready": ready,
            "need_attention": reg.agents.len() - ready,
            "start_refused": refused,
            "banned_ids": 0,
        },
    });
    v["summary"]["banned_ids"] = json!(count_banned(&v));
    v
}

/// Count strings in a JSON value that name the banned family. Output built through `sanitize`
/// should always give 0; this is the check that says so.
pub fn count_banned(v: &Value) -> usize {
    match v {
        Value::String(s) => usize::from(denylist::is_banned(s)),
        Value::Array(a) => a.iter().map(count_banned).sum(),
        Value::Object(m) => m
            .iter()
            .map(|(k, v)| usize::from(denylist::is_banned(k)) + count_banned(v))
            .sum(),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn dsh_is_ready_when_installed_and_never_called_blocked_or_banned() {
        let reg = Registry::builtin().unwrap();
        let m = reg.get("dsh").unwrap();
        let info = AgentInfo {
            name: "dsh".into(),
            display: "DSH".into(),
            driver: "acp",
            installed: true,
            path: Some("/x/dsh".into()),
            resolved_via: Some("path"),
            version: Some("1".into()),
            version_error: None,
            headless: Some(vec!["/x/dsh".into(), "--profile".into(), "acp".into()]),
            builds: vec![],
        };
        let v = doctor_agent(m, &info, None);
        assert_eq!(v["ready"], true);
        assert_eq!(v["start_allowed"], true);
        assert_eq!(v["headline"], "Ready to start");
        assert!(v.get("guard").is_none());
        let t = v.to_string().to_lowercase();
        assert!(
            !t.contains("blocked") && !t.contains("banned") && !t.contains("guard"),
            "{t}"
        );
    }

    #[test]
    fn tcp_check_sees_a_listener_and_its_absence() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        assert!(tcp_reachable(&addr, Duration::from_secs(1)));
        drop(l);
        // a freed port can be taken at once by another test's listener (the suite binds port 0 in
        // parallel), so absence is checked on a few freshly freed ports: one must be unreachable
        let absent = std::iter::once(addr)
            .chain((0..4).map(|_| {
                let l = TcpListener::bind("127.0.0.1:0").unwrap();
                l.local_addr().unwrap().to_string()
            }))
            .any(|a| !tcp_reachable(&a, Duration::from_millis(300)));
        assert!(absent, "every freed port answered");
    }

    #[test]
    fn http_get_reads_status_and_body_and_refuses_non_loopback() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let t = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut req = String::new();
            let mut b = [0u8; 512];
            while !req.contains("\r\n\r\n") {
                let n = s.read(&mut b).unwrap();
                if n == 0 {
                    break;
                }
                req.push_str(&String::from_utf8_lossy(&b[..n]));
            }
            s.write_all(b"HTTP/1.0 200 OK\r\n\r\n{\"status\":\"ok\"}")
                .unwrap();
            req
        });
        let (code, body) =
            http_get_loopback(&addr, "/__meter/health", Duration::from_secs(2)).unwrap();
        assert_eq!((code, body.as_str()), (200, "{\"status\":\"ok\"}"));
        let req = t.join().unwrap();
        assert!(
            req.starts_with("GET /__meter/health HTTP/1.0")
                && !req.to_lowercase().contains("authorization")
        );
        assert!(http_get_loopback("8.8.8.8:80", "/", Duration::from_millis(100)).is_err());
    }

    #[test]
    fn repeated_words_in_the_patch_detail_collapse() {
        assert_eq!(tidy_words("footer footer wired"), "footer wired");
        assert_eq!(
            tidy_words("stock 2.1.325 binary 2.1.325"),
            "stock 2.1.325 binary 2.1.325"
        );
        assert_eq!(tidy_words("  a   A b "), "a b");
    }

    #[test]
    fn a_missing_agent_says_what_to_do() {
        let text = "name=\"ghost\"\ndisplay=\"Ghost\"\ndriver=\"acp\"\nversion_args=[\"-V\"]\nheadless_args=[\"acp\"]\n[binary]\nname=\"no-such-binary-xyz\"\n";
        let m = Manifest::parse(text).unwrap();
        let i = registry::inspect(&m);
        let v = doctor_agent(&m, &i, None);
        assert_eq!(v["ready"], false);
        assert_eq!(v["headline"], "Not installed");
        assert!(v["fix"].as_str().unwrap().contains("Install Ghost"));
    }

    #[test]
    fn a_companion_service_is_checked_only_when_its_tool_is_installed() {
        let reg = Registry::from_manifests(vec![]);
        let inv = Inventory {
            infos: vec![],
            patch: patcher::PatchStatus {
                error: Some("agent-patcher not found".into()),
                ..Default::default()
            },
        };
        let none = Companions {
            hub: false,
            gateway: false,
        };
        let v = doctor_json_with(&reg, &inv, none);
        assert_eq!(v["services"], json!({}), "nothing to check: {v}");
        assert_eq!(v["agent_patcher"]["found"], false);
        let both = doctor_json_with(
            &reg,
            &inv,
            Companions {
                hub: true,
                gateway: true,
            },
        );
        assert_eq!(both["services"]["hub"]["addr"], HUB_ADDR);
        assert_eq!(both["services"]["meter_front_door"]["addr"], METER_ADDR);
        let hub_only = doctor_json_with(
            &reg,
            &inv,
            Companions {
                hub: true,
                gateway: false,
            },
        );
        assert!(hub_only["services"].get("meter_front_door").is_none());
        assert!(hub_only["services"]["hub"]["reachable"].is_boolean());
    }

    #[test]
    fn count_banned_sees_keys_and_values() {
        let b = denylist::BANNED_FAMILY;
        assert_eq!(count_banned(&json!({"a": [format!("x-{b}")], b: 1})), 2);
        assert_eq!(count_banned(&json!({"a": "fine"})), 0);
    }
}

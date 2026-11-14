//! `aura agents` and `aura doctor`: what is installed, what resolves, what is healthy.

use crate::manifest::Manifest;
use crate::registry::{self, AgentInfo, Registry};
use crate::{denylist, guard, patcher, sanitize};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

pub const HUB_ADDR: &str = "127.0.0.1:8185";
pub const METER_ADDR: &str = "127.0.0.1:4110";
pub const METER_HEALTH_PATH: &str = "/__meter/health";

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

pub fn agents_json(inv: &Inventory) -> Value {
    let agents: Vec<Value> = inv
        .infos
        .iter()
        .map(|i| {
            let patch = inv.patch.by_agent.get(&i.name).map(patcher::PatchState::to_json);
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
    let (guard_json, refused) = match (m.guard.as_deref(), i.installed) {
        (None, _) => (None, false),
        (Some(g), false) => (
            Some(json!({"guard": g, "state": "unknown", "reasons": ["not installed"]})),
            false,
        ),
        (Some("dsh-acp-profile"), true) => {
            let r = registry::resolve(m).expect("installed");
            let gd = guard::dsh_acp_guard(&r.path, &guard::dsh_home());
            let mut v = gd.to_json();
            v["guard"] = json!("dsh-acp-profile");
            (Some(v), !gd.ok())
        }
        (Some(g), true) => (
            Some(json!({"guard": g, "state": "blocked", "reasons": ["unknown guard"]})),
            true,
        ),
    };
    let headless_resolved = i.headless.is_some();
    json!({
        "name": m.name,
        "binary_found": i.installed,
        "path": i.path,
        "version": i.version,
        "version_error": i.version_error,
        "driver": i.driver,
        "headless_resolved": headless_resolved,
        "headless_command": i.headless,
        "start_allowed": headless_resolved && !refused,
        "guard": guard_json,
        "patch": patch.map(patcher::PatchState::to_json),
        "drift": patch.and_then(|p| p.drift.clone()),
    })
}

pub fn doctor_json(reg: &Registry, inv: &Inventory) -> Value {
    let agents: Vec<Value> = reg
        .agents
        .iter()
        .zip(&inv.infos)
        .map(|(m, i)| doctor_agent(m, i, inv.patch.by_agent.get(&m.name)))
        .collect();
    let (hub, meter) = std::thread::scope(|s| {
        let h = s.spawn(|| tcp_reachable(HUB_ADDR, Duration::from_secs(2)));
        let m =
            s.spawn(|| http_get_loopback(METER_ADDR, METER_HEALTH_PATH, Duration::from_secs(3)));
        (
            h.join().unwrap_or(false),
            m.join().unwrap_or(Err("panic".into())),
        )
    });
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
    let refused: Vec<&str> = agents
        .iter()
        .filter(|a| a["binary_found"] == true && a["start_allowed"] == false)
        .filter_map(|a| a["name"].as_str())
        .collect();
    let mut v = json!({
        "agents": agents,
        "services": {
            "hub": {"addr": HUB_ADDR, "reachable": hub},
            "meter_front_door": {
                "addr": METER_ADDR, "path": METER_HEALTH_PATH,
                "reachable": meter.is_ok(),
                "http_status": meter.as_ref().ok().map(|m| m.0),
                "healthy": meter.as_ref().is_ok_and(|m| m.0 == 200),
                "error": meter.as_ref().err(),
            },
        },
        "agent_patcher": {
            "path": inv.patch.binary.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "error": inv.patch.error,
            "drift": drifted,
        },
        "summary": {
            "agents_total": reg.agents.len(),
            "headless_resolved": resolved,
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
    fn tcp_check_sees_a_listener_and_its_absence() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        assert!(tcp_reachable(&addr, Duration::from_secs(1)));
        drop(l);
        assert!(!tcp_reachable(&addr, Duration::from_millis(300)));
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
    fn count_banned_sees_keys_and_values() {
        let b = denylist::BANNED_FAMILY;
        assert_eq!(count_banned(&json!({"a": [format!("x-{b}")], b: 1})), 2);
        assert_eq!(count_banned(&json!({"a": "fine"})), 0);
    }
}

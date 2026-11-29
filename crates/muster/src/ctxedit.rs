//! `muster sessions context versions|apply|restore`: a session's context versions.
//!
//! `versions` reads `~/.muster/sessions/<id>/context-versions.jsonl` (no server needed). `apply`
//! and `restore` change a LIVE session, which only the process that runs it can do: they call that
//! `muster web` through its API (`POST /api/v1/sessions/{id}/context/apply|restore`), given its link
//! (`--server`, or `$MUSTER_WEB_URL`: the `http://127.0.0.1:<port>/?t=<token>` line `muster web`
//! prints). Only a loopback address is accepted, and the link's token is never printed.

use anyhow::{anyhow, bail, Context, Result};
use muster_core::ctxversion::{self as cv, Pending};
use serde_json::{json, Value};
use std::process::ExitCode;
use std::time::Duration;

fn print_json(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

/// A version as the API sends it (`version_json`: the prompt's file name is not in it).
#[derive(Debug, serde::Deserialize)]
struct PublicVersion {
    n: u32,
    at_turn: u32,
    created_at: String,
    reason: String,
    #[serde(default)]
    restored_from: Option<u32>,
    summary: String,
    applied_via: String,
    #[serde(default)]
    claude_folder_key: Option<cv::FolderKey>,
    #[serde(default)]
    key_error: Option<String>,
    #[serde(default)]
    total_before: Option<u64>,
    #[serde(default)]
    total_after: Option<u64>,
}

impl From<&cv::ContextVersion> for PublicVersion {
    fn from(v: &cv::ContextVersion) -> Self {
        PublicVersion {
            n: v.n,
            at_turn: v.at_turn,
            created_at: v.created_at.clone(),
            reason: v.reason.clone(),
            restored_from: v.restored_from,
            summary: v.changes.summary(),
            applied_via: v.applied_via.clone(),
            claude_folder_key: v.claude_folder_key.clone(),
            key_error: v.key_error.clone(),
            total_before: v.total_before,
            total_after: v.total_after,
        }
    }
}

/// The version in an apply/restore answer; a malformed answer is an error, never a made-up version.
fn parse_version(v: &Value) -> Result<PublicVersion> {
    serde_json::from_value(v["version"].clone())
        .map_err(|e| anyhow!("the server's answer has no readable version ({e})"))
}

fn version_line(v: &PublicVersion) -> String {
    let tot =
        |x: Option<u64>| x.map_or("–".to_string(), |n| format!("{:.1}k", n as f64 / 1000.0));
    let from = v
        .restored_from
        .map(|k| format!(" (v{k} brought back)"))
        .unwrap_or_default();
    let key = match (&v.claude_folder_key, &v.key_error) {
        (Some(k), _) => match &k.disabled_mcp_servers {
            None => "  disabledMcpServers: (not set)".to_string(),
            Some(d) => format!("  disabledMcpServers: {d:?}"),
        },
        (None, Some(e)) => format!("  disabledMcpServers: not observed ({e})"),
        (None, None) => String::new(),
    };
    format!(
        "v{}  {}  after turn {}  {}{}  [{}{}]  context {} -> {}{}",
        v.n,
        v.created_at,
        v.at_turn,
        v.summary,
        from,
        v.reason,
        if v.applied_via.is_empty() {
            String::new()
        } else {
            format!(", {}", v.applied_via)
        },
        tot(v.total_before),
        tot(v.total_after),
        key
    )
}

/// `muster sessions context versions <id>`.
pub fn versions(query: &str, json_out: bool) -> Result<ExitCode> {
    let home = muster_core::paths::muster_home();
    let id = crate::sessions::resolve_session(&home, query)?;
    let vs = cv::load(&home, &id);
    if json_out {
        let rows: Vec<Value> = vs
            .iter()
            .map(|v| {
                let mut j = serde_json::to_value(v).unwrap_or(Value::Null);
                j["summary"] = json!(v.changes.summary());
                j
            })
            .collect();
        print_json(&json!({"session": id, "versions": rows}));
        return Ok(ExitCode::SUCCESS);
    }
    if vs.is_empty() {
        println!("{id}: no context changes yet (v1 is how the session started)");
        return Ok(ExitCode::SUCCESS);
    }
    for v in &vs {
        println!("{}", version_line(&PublicVersion::from(v)));
    }
    Ok(ExitCode::SUCCESS)
}

/// The running `muster web` a link names: `(port, token)`; loopback only.
fn server_of(link: Option<String>) -> Result<(u16, String)> {
    let link = link
        .or_else(|| muster_core::env::var("MUSTER_WEB_URL").ok())
        .filter(|l| !l.trim().is_empty())
        .ok_or_else(|| {
            anyhow!("this changes a live session inside `muster web`: pass its link with --server (or set MUSTER_WEB_URL), the line `muster web` printed")
        })?;
    let rest = link
        .trim()
        .strip_prefix("http://")
        .ok_or_else(|| anyhow!("the link must start with http://127.0.0.1"))?;
    let (hostport, query) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = hostport
        .rsplit_once(':')
        .ok_or_else(|| anyhow!("the link has no port"))?;
    if host != "127.0.0.1" && host != "localhost" {
        bail!("only a link to 127.0.0.1 is accepted");
    }
    let port: u16 = port
        .parse()
        .map_err(|_| anyhow!("the link's port is not a number"))?;
    let token = query
        .trim_start_matches('?')
        .split('&')
        .find_map(|kv| kv.strip_prefix("t="))
        .filter(|t| {
            !t.is_empty()
                && t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .ok_or_else(|| anyhow!("the link carries no token (?t=...)"))?;
    Ok((port, token.to_string()))
}

/// One POST to the local server, as the page sends it (cookie, Origin, X-Muster).
fn post(port: u16, token: &str, path: &str, body: &Value) -> Result<(u16, Value)> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let origin = format!("http://127.0.0.1:{port}");
            let client = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(120))
                .build()?;
            let mut response = client
                .post(format!("{origin}{path}"))
                .header("Origin", origin)
                .header("X-Muster", "1")
                .header(
                    "Cookie",
                    format!("{}={token}", muster_server::cookie_name(port)),
                )
                .json(body)
                .send()
                .await
                .context("could not reach muster web")?;
            let status = response.status().as_u16();
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
                    bail!("muster web response exceeded 4 MiB");
                }
                bytes.extend_from_slice(&chunk);
            }
            let value = serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| json!({"error": String::from_utf8_lossy(&bytes).trim()}));
            Ok((status, value))
        })
}

fn report(status: u16, v: &Value, json_out: bool) -> Result<ExitCode> {
    if json_out {
        print_json(v);
    }
    if !(200..300).contains(&status) {
        let why = v["error"].as_str().unwrap_or("refused");
        bail!("{why}");
    }
    let ver = parse_version(v)?;
    if !json_out {
        println!("{}", version_line(&ver));
        if v["confirming"] == true {
            println!("  committed when Claude confirms the conversation at the next turn");
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[allow(clippy::too_many_arguments)]
pub fn apply(
    query: &str,
    server: Option<String>,
    mcp_off: Vec<String>,
    mcp_on: Vec<String>,
    append_prompt: Option<String>,
    replace_prompt: Option<String>,
    clear_prompt: bool,
    no_skills: bool,
    skills: bool,
    json_out: bool,
) -> Result<ExitCode> {
    let home = muster_core::paths::muster_home();
    let id = crate::sessions::resolve_session(&home, query)?;
    let p = Pending {
        mcp_off,
        mcp_on,
        skills_off: if no_skills {
            Some(true)
        } else if skills {
            Some(false)
        } else {
            None
        },
        append_prompt,
        replace_prompt,
        clear_prompt,
    };
    p.check().map_err(|e| anyhow!(e))?;
    let (port, token) = server_of(server)?;
    let (status, v) = post(
        port,
        &token,
        &format!("/api/v1/sessions/{id}/context/apply"),
        &serde_json::to_value(&p)?,
    )?;
    report(status, &v, json_out)
}

/// `muster sessions context reconcile <id>`.
pub fn reconcile(query: &str, server: Option<String>, json_out: bool) -> Result<ExitCode> {
    let home = muster_core::paths::muster_home();
    let id = crate::sessions::resolve_session(&home, query)?;
    let (port, token) = server_of(server)?;
    let (status, v) = post(
        port,
        &token,
        &format!("/api/v1/sessions/{id}/context/reconcile"),
        &json!({}),
    )?;
    report(status, &v, json_out)
}

pub fn restore(query: &str, n: u32, server: Option<String>, json_out: bool) -> Result<ExitCode> {
    let home = muster_core::paths::muster_home();
    let id = crate::sessions::resolve_session(&home, query)?;
    let (port, token) = server_of(server)?;
    let (status, v) = post(
        port,
        &token,
        &format!("/api/v1/sessions/{id}/context/restore"),
        &json!({"n": n}),
    )?;
    report(status, &v, json_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_loopback_link_with_a_token_is_taken() {
        assert_eq!(
            server_of(Some("http://127.0.0.1:4100/?t=abc-DEF_1".into())).unwrap(),
            (4100, "abc-DEF_1".into())
        );
        for bad in [
            "https://127.0.0.1:4100/?t=x",
            "http://evil.example:4100/?t=x",
            "http://127.0.0.1:4100/",
            "http://127.0.0.1/?t=x",
            "http://127.0.0.1:4100/?t=a%20b",
        ] {
            assert!(server_of(Some(bad.into())).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_answer_s_version_is_read_as_the_api_sends_it() {
        // what `POST .../context/apply` answers for a prompt edit: no prompt file name in it
        let ok = json!({"ok": true, "version": {"n": 3, "at_turn": 2, "created_at": "t", "reason": "apply",
            "changes": {"system_prompt": {"mode": "append", "chars": 9, "lines": 1}}, "applied_via": "resume",
            "summary": "prompt +1 line", "claude_folder_key": {"path": "/w", "disabledMcpServers": ["openalex"]}}});
        let line = version_line(&parse_version(&ok).unwrap());
        assert!(
            line.starts_with("v3 ") && line.contains("prompt +1 line"),
            "{line}"
        );
        assert!(line.contains("openalex"));
        assert!(
            parse_version(&json!({"ok": true})).is_err(),
            "no version: an error, not v0"
        );
        assert!(parse_version(&json!({"version": {"n": "x"}})).is_err());
    }

    #[test]
    fn chunked_json_can_split_a_unicode_character() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            let mut buf = [0; 4096];
            peer.read_exact(&mut buf[..1]).unwrap();
            peer.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n\"\xc3\r\n2\r\n\xa9\"\r\n0\r\n\r\n").unwrap();
            peer.shutdown(std::net::Shutdown::Write).unwrap();
            let _ = std::io::copy(&mut peer, &mut std::io::sink());
        });
        assert_eq!(
            post(port, "test", "/", &json!({})).unwrap(),
            (200, json!("é"))
        );
        server.join().unwrap();
    }
}

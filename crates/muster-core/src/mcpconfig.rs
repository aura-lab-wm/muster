//! The MCP servers an agent has configured, by NAME only.
//!
//! Agent config files hold tokens next to the server names (`env`, `headers`, `args`, a URL with a
//! key). This module parses a file, keeps the keys of one table and returns nothing else: no value
//! is ever copied out, logged or put in an error.

use crate::manifest::McpConfig;
use std::collections::BTreeSet;

/// A config file larger than this is not read.
const MAX_BYTES: u64 = 8 << 20;

/// The server names a manifest's config files list, sorted and without duplicates. A file that is
/// missing, too large, unreadable or in another shape contributes nothing.
pub fn server_names(files: &[McpConfig]) -> Vec<String> {
    let mut out = BTreeSet::new();
    for f in files {
        let path = crate::paths::expand(&f.path);
        let Some(text) = read_bounded(&path) else {
            continue;
        };
        out.extend(names_in(&f.format, &text));
    }
    out.into_iter().collect()
}

/// The server names one config file lists (`path` already resolved and confined by the caller).
/// Missing, too large, not a regular file, unreadable or another shape: none.
pub fn names_in_path(path: &std::path::Path, format: &str) -> Vec<String> {
    read_bounded(path)
        .map(|t| names_in(format, &t))
        .unwrap_or_default()
}

/// A config file's text: only a regular file (checked on the opened descriptor, opened without
/// blocking, so a file swapped for a FIFO or a link to a device after any earlier check cannot hang
/// or flood the reader), at most [`MAX_BYTES`] read whatever its size claims, UTF-8.
fn read_bounded(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let f = crate::ctxderive::open_regular(path)?;
    if f.metadata().ok()?.len() > MAX_BYTES {
        return None;
    }
    let mut buf = Vec::new();
    f.take(MAX_BYTES + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > MAX_BYTES {
        return None;
    }
    String::from_utf8(buf).ok()
}

/// JSON with comments (`//`, `/* */`) and trailing commas, as Qwen Code and Copilot accept in
/// their settings files, made plain JSON. Text inside strings is kept as it is.
fn strip_jsonc(text: &str) -> String {
    let b = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let (mut i, mut in_str) = (0, false);
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c);
            if c == b'\\' && i + 1 < b.len() {
                out.push(b[i + 1]);
                i += 1;
            } else if c == b'"' {
                in_str = false;
            }
        } else if c == b'"' {
            in_str = true;
            out.push(c);
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
            continue;
        } else if c == b',' {
            // a comma whose next non-space byte closes an object or array is dropped
            let next = b[i + 1..].iter().find(|x| !x.is_ascii_whitespace());
            if !matches!(next, Some(b'}') | Some(b']')) {
                out.push(c);
            }
        } else {
            out.push(c);
        }
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

/// A server or tool name from outside (a config key, a tool name an agent wrote) made safe to put
/// in a response, a page or a terminal: control sequences stripped, secrets masked, at most 80
/// characters. `None` when nothing is left or it names the denylisted family.
pub fn safe_name(raw: &str) -> Option<String> {
    let n = crate::sanitize::mask_trunc(raw, 80);
    let n = n.trim();
    (!n.is_empty() && !crate::denylist::is_banned(n) && !crate::denylist::is_banned(raw))
        .then(|| n.to_string())
}

/// `codex-toml`: the keys of `[mcp_servers]` (Codex, Grok). `json-mcpServers`: the keys of the
/// top-level `mcpServers` object (Claude, Gemini and Antigravity style). Any other format: none.
pub fn names_in(format: &str, text: &str) -> Vec<String> {
    match format {
        "codex-toml" => text
            .parse::<toml::Table>()
            .ok()
            .and_then(|t| match t.get("mcp_servers") {
                Some(toml::Value::Table(s)) => {
                    Some(s.keys().filter_map(|k| safe_name(k)).collect())
                }
                _ => None,
            })
            .unwrap_or_default(),
        "json-mcpServers" => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .or_else(|| serde_json::from_str::<serde_json::Value>(&strip_jsonc(text)).ok())
            .and_then(|v| {
                v.get("mcpServers")
                    .and_then(|s| s.as_object())
                    .map(|o| o.keys().filter_map(|k| safe_name(k)).collect())
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_names_come_out_never_a_value() {
        let toml = "model='x'\n[mcp_servers.docs]\ncommand='npx'\nargs=['--token','FAKE-TOKEN-1']\n[mcp_servers.docs.env]\nKEY='FAKE-TOKEN-2'\n[mcp_servers.mail]\nurl='https://h.example.test/?key=FAKE-TOKEN-3'\n";
        assert_eq!(names_in("codex-toml", toml), ["docs", "mail"]);
        let json = r#"{"theme":"x","mcpServers":{"b":{"headers":{"Authorization":"FAKE-TOKEN-4"}},"a":{}}}"#;
        let mut n = names_in("json-mcpServers", json);
        n.sort();
        assert_eq!(n, ["a", "b"]);
        let all = format!("{:?}{:?}", names_in("codex-toml", toml), n);
        assert!(!all.contains("FAKE-TOKEN"));
        // wrong shape, bad syntax and unknown formats give nothing
        assert!(names_in("codex-toml", "mcp_servers = 3").is_empty());
        assert!(names_in("json-mcpServers", "{not json").is_empty());
        assert!(names_in("yaml", toml).is_empty());
    }

    /// Qwen Code's and Copilot's settings files may carry comments and trailing commas; a `//` or
    /// `/*` inside a string (a URL) is text, not a comment.
    #[test]
    fn json_with_comments_and_trailing_commas_is_read() {
        let text = "{\n  // user servers\n  \"theme\": \"a//b\",\n  /* block */ \"mcpServers\": {\n    \"web\": {\"url\": \"https://h.example.test/mcp\", \"headers\": {\"X\": \"FAKE-TOKEN-1\"},},\n    \"local\": {},\n  },\n}\n";
        assert!(serde_json::from_str::<serde_json::Value>(text).is_err());
        let sorted = |mut v: Vec<String>| {
            v.sort();
            v
        };
        assert_eq!(sorted(names_in("json-mcpServers", text)), ["local", "web"]);
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        std::fs::write(&p, text).unwrap();
        assert_eq!(
            sorted(names_in_path(&p, "json-mcpServers")),
            ["local", "web"]
        );
        assert!(
            names_in_path(d.path(), "json-mcpServers").is_empty(),
            "a folder is no file"
        );
        assert!(names_in(
            "json-mcpServers",
            "{\"mcpServers\": {\"a\": 1 /* never closed"
        )
        .is_empty());
    }

    #[test]
    fn files_are_merged_and_a_missing_one_is_skipped() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.json");
        std::fs::write(&a, r#"{"mcpServers":{"x":{},"y":{}}}"#).unwrap();
        let b = d.path().join("b.json");
        std::fs::write(&b, r#"{"mcpServers":{"y":{},"z":{}}}"#).unwrap();
        let cfg = |p: &std::path::Path| McpConfig {
            path: p.to_string_lossy().into_owned(),
            format: "json-mcpServers".into(),
        };
        let got = server_names(&[cfg(&a), cfg(&d.path().join("none.json")), cfg(&b)]);
        assert_eq!(got, ["x", "y", "z"]);
    }

    /// A name from a config file is untrusted text: terminal controls are stripped, secrets are
    /// masked, it is bounded, and one of the denylisted family is dropped, in the JSON and TOML
    /// formats alike.
    #[test]
    fn names_are_cleaned_bounded_masked_and_denylist_filtered() {
        use crate::denylist::BANNED_FAMILY;
        let banned = format!("my-{BANNED_FAMILY}-server");
        let long = "x".repeat(500);
        let json = format!(
            r#"{{"mcpServers":{{"a\u001b]0;pwned\u0007b":{{}},"c\u001b[2Jd":{{}},"{banned}":{{}},"{long}":{{}},"tok sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123":{{}},"":{{}}}}}}"#
        );
        let got = names_in("json-mcpServers", &json);
        let all = got.join("|");
        assert!(!all.chars().any(|c| c.is_control()), "{all:?}");
        assert!(!all.contains("pwned") || !all.contains('\u{1b}'));
        assert!(!crate::denylist::is_banned(&all), "{all:?}");
        assert!(
            got.iter().all(|n| !n.is_empty() && n.chars().count() <= 81),
            "{got:?}"
        );
        assert!(!all.contains("abcdefghijklmnopqrstuvwxyz0123"), "{all:?}");
        assert_eq!(
            got.len(),
            4,
            "the banned and the empty name are dropped: {got:?}"
        );
        let toml =
            format!("[mcp_servers.\"a\\u001b[31mred\"]\nx=1\n[mcp_servers.\"{banned}\"]\nx=1\n");
        let t = names_in("codex-toml", &toml);
        assert!(
            t.iter().all(|n| !n.chars().any(|c| c.is_control())),
            "{t:?}"
        );
        assert_eq!(t.len(), 1, "{t:?}");
    }

    /// A FIFO or a device where a config file was is never waited on nor read without bound.
    #[cfg(unix)]
    #[test]
    fn a_fifo_or_device_is_not_read() {
        let d = tempfile::tempdir().unwrap();
        let fifo = d.path().join(".mcp.json");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let t = std::time::Instant::now();
        assert!(super::read_bounded(&fifo).is_none());
        assert!(names_in_path(&fifo, "json-mcpServers").is_empty());
        assert!(super::read_bounded(std::path::Path::new("/dev/zero")).is_none());
        assert!(t.elapsed() < std::time::Duration::from_secs(2));
    }
}

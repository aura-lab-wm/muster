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
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_BYTES {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        out.extend(names_in(&f.format, &text));
    }
    out.into_iter().collect()
}

/// `codex-toml`: the keys of `[mcp_servers]` (Codex, Grok). `json-mcpServers`: the keys of the
/// top-level `mcpServers` object (Claude, Gemini and Antigravity style). Any other format: none.
pub fn names_in(format: &str, text: &str) -> Vec<String> {
    match format {
        "codex-toml" => text
            .parse::<toml::Table>()
            .ok()
            .and_then(|t| match t.get("mcp_servers") {
                Some(toml::Value::Table(s)) => Some(s.keys().cloned().collect()),
                _ => None,
            })
            .unwrap_or_default(),
        "json-mcpServers" => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .and_then(|v| {
                v.get("mcpServers")
                    .and_then(|s| s.as_object())
                    .map(|o| o.keys().cloned().collect())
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
}

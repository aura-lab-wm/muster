//! Claude Code's own account of its context window, mapped into [`ContextSnapshot`].
//!
//! PROVEN on claude 2.1.325 (2026-11-16), through control requests with no prompt and through one
//! real Haiku 5.5 turn (see `docs/design/context-window/CONTRACT.md`):
//! - `get_context_usage {detail:"full"}` answers `response.response` with `categories[{id, name,
//!   tokens, color, kind}]` (every entry has an `id`), `totalTokens`, `maxTokens`,
//!   `autoCompactThreshold`, `isAutoCompactEnabled`, `model`, `memoryFiles[{path, type, tokens}]`,
//!   `mcpTools[{name, serverName, tokens, isLoaded}]`, `mcpInstructions[{serverName, tokens}]`,
//!   `agents[{agentType, source, pluginId, path, tokens}]`, `slashCommands{totalCommands,
//!   includedCommands, tokens}`, `skills{totalSkills, includedSkills, tokens, skillFrontmatter}`
//!   and `messageBreakdown{toolCallTokens, toolResultTokens, attachmentTokens,
//!   assistantMessageTokens, userMessageTokens, redirectedContextTokens, unattributedTokens,
//!   toolCallsByType[{name, callTokens, resultTokens}], attachmentsByType[{name, tokens}]}`.
//! - `mcp_status` answers `{"mcpServers":[{name, status, config, transport, scope, source}]}`:
//!   no tool count and no token count, and `name` is the human name (`claude.ai Claude Data`,
//!   `plugin:stripe:stripe`) while `mcpTools[].serverName` and the `mcp__<server>__<tool>` names
//!   carry it with every character outside `[A-Za-z0-9_-]` replaced by `_` (`claude_ai_Claude_Data`,
//!   `plugin_stripe_stripe`). The two are joined on that normalised form (all 65 of the
//!   operator's servers matched).

use muster_core::event::*;
use serde_json::Value;
use std::collections::BTreeMap;

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn n(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// `snake_case` of a category name: `MCP tools (deferred)` -> `mcp_tools_deferred`.
pub(crate) fn snake(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    out.trim_end_matches('_').to_string()
}

/// How Claude Code writes a server's name inside tool names and `mcpTools[].serverName`.
pub fn mcp_key(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// `~/` for the user's home in a path.
pub(crate) fn tilde(path: &str, home: &str) -> String {
    let home = home.trim_end_matches(['/', '\\']);
    if home.is_empty() || home == "/" {
        return path.to_string();
    }
    match path.strip_prefix(home) {
        Some("") => "~".to_string(),
        Some(rest) if rest.starts_with(['/', '\\']) => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// `ctx`: the inner object of a `get_context_usage` success. `mcp`: the inner object of an
/// `mcp_status` success, when it answered in time.
pub fn snapshot(ctx: &Value, mcp: Option<&Value>, turn: u32, home: &str) -> ContextSnapshot {
    let categories: Vec<ContextCategory> = arr(ctx, "categories")
        .iter()
        .map(|c| {
            let name = s(c, "name").unwrap_or("");
            ContextCategory {
                id: s(c, "id")
                    .filter(|i| !i.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| snake(name)),
                name: name.to_string(),
                tokens: n(c, "tokens"),
                kind: s(c, "kind").unwrap_or("used").to_string(),
            }
        })
        .collect();
    let memory_files = arr(ctx, "memoryFiles")
        .iter()
        .map(|f| ContextFile {
            path: tilde(s(f, "path").unwrap_or(""), home),
            kind: s(f, "type").unwrap_or("").to_string(),
            tokens: n(f, "tokens"),
        })
        .collect();

    let mb = ctx.get("messageBreakdown").unwrap_or(&Value::Null);
    let messages = ContextMessages {
        tool_calls: n(mb, "toolCallTokens"),
        tool_results: n(mb, "toolResultTokens"),
        attachments: n(mb, "attachmentTokens"),
        assistant: n(mb, "assistantMessageTokens"),
        user: n(mb, "userMessageTokens"),
        other: n(mb, "redirectedContextTokens") + n(mb, "unattributedTokens"),
        tools_by_type: arr(mb, "toolCallsByType")
            .iter()
            .map(|t| NamedTokens {
                name: s(t, "name").unwrap_or("").to_string(),
                tokens: n(t, "callTokens") + n(t, "resultTokens"),
            })
            .collect(),
        attachments_by_type: arr(mb, "attachmentsByType")
            .iter()
            .map(|t| NamedTokens {
                name: s(t, "name").unwrap_or("").to_string(),
                tokens: n(t, "tokens"),
            })
            .collect(),
    };

    ContextSnapshot {
        turn,
        source: "claude get_context_usage".into(),
        model: s(ctx, "model").map(str::to_string),
        total: n(ctx, "totalTokens"),
        max: n(ctx, "maxTokens"),
        autocompact_threshold: ctx.get("autoCompactThreshold").and_then(Value::as_u64),
        autocompact_enabled: ctx.get("isAutoCompactEnabled").and_then(Value::as_bool),
        mcp: mcp_state(ctx, mcp, &categories),
        mcp_answered: mcp_complete(ctx, mcp),
        agents: {
            let a = arr(ctx, "agents");
            (!a.is_empty()).then(|| ContextCount {
                count: a.len() as u64,
                tokens: a.iter().map(|x| n(x, "tokens")).sum(),
            })
        },
        skills: ctx
            .get("skills")
            .filter(|k| k.is_object())
            .map(|k| ContextCount {
                count: n(k, "totalSkills"),
                tokens: n(k, "tokens"),
            }),
        slash_commands: ctx
            .get("slashCommands")
            .filter(|k| k.is_object())
            .map(|k| ContextCount {
                count: n(k, "totalCommands"),
                tokens: n(k, "tokens"),
            }),
        categories,
        memory_files,
        messages,
        tool_calls: Vec::new(),
        details: Some(details(ctx, home)),
        request: None,
    }
}

/// The itemised lists of a `get_context_usage` answer: every MCP tool (server, tokens, loaded or
/// deferred), the server instructions, the skills (`skills.skillFrontmatter[{name, source, path,
/// tokens}]`, PROVEN 2.1.326, 2026-11-17: no description in it) and the custom agents
/// (`agents[{agentType, source, path, tokens}]`).
fn details(ctx: &Value, home: &str) -> ContextDetails {
    let item = |name: &str, x: &Value| ContextItem {
        name: name.to_string(),
        source: s(x, "source").unwrap_or("").to_string(),
        path: tilde(s(x, "path").unwrap_or(""), home),
        tokens: x.get("tokens").and_then(Value::as_u64),
        tokens_estimated: false,
        loaded: x.get("loaded").and_then(Value::as_bool),
    };
    ContextDetails {
        mcp_tools: ctx.get("mcpTools").and_then(Value::as_array).map(|rows| {
            rows.iter()
                .map(|t| McpToolTokens {
                    server: s(t, "serverName").unwrap_or("").to_string(),
                    name: s(t, "name").unwrap_or("").to_string(),
                    tokens: n(t, "tokens"),
                    loaded: t.get("isLoaded").and_then(Value::as_bool).unwrap_or(false),
                })
                .collect()
        }),
        mcp_instructions: ctx
            .get("mcpInstructions")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .map(|i| NamedTokens {
                        name: s(i, "serverName").unwrap_or("").to_string(),
                        tokens: n(i, "tokens"),
                    })
                    .collect()
            }),
        skills: ctx
            .pointer("/skills/skillFrontmatter")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .map(|x| item(s(x, "name").unwrap_or(""), x))
                    .collect()
            }),
        agents: ctx.get("agents").and_then(Value::as_array).map(|rows| {
            rows.iter()
                .map(|x| item(s(x, "agentType").unwrap_or(""), x))
                .collect()
        }),
    }
}

/// Whether the `mcp_status` answer is complete, judged on the raw answer: it succeeded, listed
/// its servers, gave every one a name and a status of its own, and named every server whose
/// tools the breakdown lists. An answer that leaves anything out verifies nothing.
fn mcp_complete(ctx: &Value, status: Option<&Value>) -> bool {
    let Some(list) = status
        .and_then(|m| m.get("mcpServers"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    let mut named = std::collections::BTreeSet::new();
    for sv in list {
        match (s(sv, "name"), s(sv, "status")) {
            (Some(n), Some(st)) if !n.is_empty() && !st.is_empty() => {
                named.insert(mcp_key(n));
            }
            _ => return false,
        }
    }
    arr(ctx, "mcpTools")
        .iter()
        .all(|t| named.contains(&mcp_key(s(t, "serverName").unwrap_or(""))))
}

fn mcp_state(ctx: &Value, status: Option<&Value>, categories: &[ContextCategory]) -> ContextMcp {
    struct Acc {
        name: String,
        status: Option<String>,
        tools: u64,
        tokens: u64,
    }
    let mut by_key: BTreeMap<String, Acc> = BTreeMap::new();
    let mut loaded = 0u64;
    let mut deferred_sum = 0u64;
    for t in arr(ctx, "mcpTools") {
        let server = s(t, "serverName").unwrap_or("");
        let tokens = n(t, "tokens");
        if t.get("isLoaded").and_then(Value::as_bool).unwrap_or(false) {
            loaded += tokens;
        } else {
            deferred_sum += tokens;
        }
        let a = by_key.entry(mcp_key(server)).or_insert_with(|| Acc {
            name: server.to_string(),
            status: None,
            tools: 0,
            tokens: 0,
        });
        a.tools += 1;
        a.tokens += tokens;
    }
    if let Some(st) = status {
        for sv in arr(st, "mcpServers") {
            let name = s(sv, "name").unwrap_or("");
            let status = s(sv, "status").map(str::to_string);
            let a = by_key.entry(mcp_key(name)).or_insert_with(|| Acc {
                name: name.to_string(),
                status: None,
                tools: 0,
                tokens: 0,
            });
            // the human name from `mcp_status` wins over the normalised one of the tool list
            a.name = name.to_string();
            a.status = status;
        }
    }
    let by_id = |id: &str| categories.iter().find(|c| c.id == id).map(|c| c.tokens);
    let mut servers: Vec<McpServerState> = by_key
        .into_values()
        .map(|a| McpServerState {
            // a server with tools in the list is connected (Claude lists no tools of any other);
            // with no `mcp_status` answer and no tools, nothing is known
            observed: a.status.is_some(),
            status: a.status.unwrap_or_else(|| {
                if a.tools > 0 {
                    "connected".into()
                } else {
                    "unknown".into()
                }
            }),
            name: a.name,
            tools: a.tools,
            tokens: a.tokens,
        })
        .collect();
    servers.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.name.cmp(&b.name)));
    ContextMcp {
        servers,
        tokens_loaded: loaded,
        tokens_instructions: by_id("mcp_instructions").unwrap_or_else(|| {
            arr(ctx, "mcpInstructions")
                .iter()
                .map(|i| n(i, "tokens"))
                .sum()
        }),
        tokens_deferred: by_id("mcp_tools_deferred").unwrap_or(deferred_sum),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_names_and_paths() {
        assert_eq!(snake("MCP tools (deferred)"), "mcp_tools_deferred");
        assert_eq!(snake("System tools (deferred)"), "system_tools_deferred");
        assert_eq!(snake("Free space"), "free_space");
        // the pairs claude 2.1.325 writes for one server (PROVEN on the operator's 65 servers)
        for (status, tools) in [
            ("claude.ai Claude Data", "claude_ai_Claude_Data"),
            (
                "plugin:browser-use:browser-use",
                "plugin_browser-use_browser-use",
            ),
            ("chrome-devtools", "chrome-devtools"),
        ] {
            assert_eq!(mcp_key(status), tools);
        }
        assert_eq!(
            tilde("/Users/a/.claude/CLAUDE.md", "/Users/a"),
            "~/.claude/CLAUDE.md"
        );
        assert_eq!(tilde("/Users/ab/x", "/Users/a"), "/Users/ab/x");
        assert_eq!(tilde("/Users/a", "/Users/a/"), "~");
        assert_eq!(tilde("/x/y", "/"), "/x/y");
    }

    #[test]
    fn an_older_answer_still_yields_a_snapshot() {
        let s = snapshot(&serde_json::json!({"totalTokens": 7}), None, 3, "/h");
        assert_eq!((s.turn, s.total, s.max), (3, 7, 0));
        assert!(s.categories.is_empty() && s.agents.is_none() && s.skills.is_none());
    }
}

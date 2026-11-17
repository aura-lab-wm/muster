//! An agent's own partial context snapshot in the `/context` view of an agent other than Claude.
//!
//! Contract C1: an ACP driver emits `context_usage` with only what its agent reports (grok's window,
//! commands and MCP state, qwen's whole breakdown, a `usage_update` total). This is the stand-in
//! for contract C2 on the ACP branch (the derive branch owns the real fill-in and the per-section
//! `origins`; at merge its version replaces this one): the agent's fields win, the ones it leaves
//! empty come from the snapshot aura builds, and a section the agent reported is no longer listed
//! as not reported.

use serde_json::{json, Value};

fn empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Array(a) => a.is_empty(),
        Value::Number(n) => n.as_u64() == Some(0),
        Value::String(s) => s.is_empty(),
        _ => false,
    }
}

/// The agent's breakdown has this category (a 0 it reports is a figure too: qwen's "MCP tools 0").
fn has_cat(l: &Value, id: &str) -> bool {
    l["categories"]
        .as_array()
        .is_some_and(|c| c.iter().any(|k| k["id"] == id))
}

/// The view's snapshot and origin when the agent sent one: `agent` is its last `context_usage`
/// snapshot, `aura` the one aura built (or null), `calls` the server's tool-call count.
pub(crate) fn overlay(
    agent: &Value,
    aura: Value,
    calls: Vec<Value>,
    not_reported: &mut Vec<&'static str>,
) -> (&'static str, Value) {
    let mut l = agent.clone();
    let Some(o) = l.as_object_mut() else {
        return ("aura", aura);
    };
    let mut filled = false;
    for k in [
        "total",
        "max",
        "model",
        "autocompact_threshold",
        "autocompact_enabled",
        "memory_files",
        "agents",
        "skills",
        "slash_commands",
    ] {
        if o.get(k).is_none_or(empty) && !aura[k].is_null() && !empty(&aura[k]) {
            o.insert(k.into(), aura[k].clone());
            filled = true;
        }
    }
    // grok says which MCP servers it loaded, an empty list included (the lean build runs none):
    // then the servers its config files name are not what it runs
    let mcp_reported = o
        .get("source")
        .and_then(Value::as_str)
        .is_some_and(|s| s.contains("_x.ai/mcp"));
    if !mcp_reported
        && o.get("mcp")
            .and_then(|m| m["servers"].as_array())
            .is_none_or(Vec::is_empty)
        && aura["mcp"]["servers"]
            .as_array()
            .is_some_and(|s| !s.is_empty())
    {
        o.insert("mcp".into(), aura["mcp"].clone());
        filled = true;
    }
    let breakdown = o
        .get("categories")
        .and_then(Value::as_array)
        .is_some_and(|c| !c.is_empty());
    if !breakdown {
        // no breakdown from the agent: its total and the free rest of its window
        let (total, max) = (
            o.get("total").and_then(Value::as_u64).unwrap_or(0),
            o.get("max").and_then(Value::as_u64).unwrap_or(0),
        );
        let mut cats = Vec::new();
        if total > 0 {
            cats.push(json!({"id": "in_context", "name": "In context (agent total)", "tokens": total, "kind": "used"}));
        }
        if max > total {
            cats.push(json!({"id": "free_space", "name": "Free space", "tokens": max - total, "kind": "free"}));
        }
        o.insert("categories".into(), json!(cats));
    }
    o.insert("tool_calls".into(), json!(calls));
    if filled {
        let src = o
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        o.insert("source".into(), json!(format!("{src} + aura")));
    }
    let m = &l;
    let messages_split = [
        "tool_calls",
        "tool_results",
        "attachments",
        "assistant",
        "user",
    ]
    .iter()
    .any(|k| m["messages"][*k].as_u64() > Some(0));
    not_reported.retain(|s| !match *s {
        "system_prompt" => has_cat(m, "system_prompt"),
        "system_tools" => has_cat(m, "system_tools"),
        "custom_agents" => !m["agents"].is_null(),
        "memory_files" => !empty(&m["memory_files"]) || has_cat(m, "memory_files"),
        "skills" => !m["skills"].is_null(),
        "slash_commands" => !m["slash_commands"].is_null(),
        "messages_split" => messages_split,
        "deferred" => m["mcp"]["tokens_deferred"].as_u64() > Some(0),
        "autocompact" => !m["autocompact_threshold"].is_null(),
        "mcp_tools" => m["mcp"]["tokens_loaded"].as_u64() > Some(0) || has_cat(m, "mcp_tools"),
        _ => false,
    });
    (if breakdown { "agent" } else { "aura" }, l)
}

#[cfg(test)]
mod tests {
    use crate::context::{view, ContextAgg};
    use serde_json::{json, Value};

    fn v(rows: &[Value], agent: &str, conf: &[String]) -> Value {
        let mut a = ContextAgg::default();
        rows.iter().for_each(|r| a.feed(r));
        view(&a, "s", agent, true, conf)
    }

    /// grok's partial snapshot (window, commands, MCP state, its total) is the view; what it left
    /// out stays not reported; the tool calls are the server's count.
    #[test]
    fn a_partial_agent_snapshot_is_the_view() {
        let snap = json!({"turn": 1, "source": "acp: models _meta", "model": "fake-grok-1",
            "total": 1357, "max": 256000, "categories": [], "memory_files": [],
            "mcp": {"servers": [{"name": "fake-mcp", "status": "connected", "tools": 2, "tokens": 0}],
                    "tokens_loaded": 0, "tokens_instructions": 0, "tokens_deferred": 0},
            "agents": null, "skills": null, "slash_commands": {"count": 3, "tokens": 0},
            "messages": {"tool_calls": 0}, "tool_calls": []});
        let rows = [
            json!({"type": "user_prompt"}),
            json!({"type": "tool_call", "tool": "mcp__fake-mcp__echo"}),
            json!({"type": "usage", "context_used": 1350, "context_size": 256000}),
            json!({"type": "turn_end", "t": 5}),
            json!({"type": "context_usage", "snapshot": snap}),
        ];
        let d = v(&rows, "grok", &["configured-one".into()]);
        let l = &d["latest"];
        assert_eq!(
            (l["total"].clone(), l["max"].clone()),
            (json!(1357), json!(256000))
        );
        assert_eq!(l["slash_commands"]["count"], 3);
        assert_eq!(l["mcp"]["servers"][0]["name"], "fake-mcp");
        assert_eq!(
            l["tool_calls"],
            json!([{"name": "mcp__fake-mcp__echo", "calls": 1}])
        );
        let ids: Vec<&str> = l["categories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["in_context", "free_space"]);
        let nr = d["not_reported"].as_array().unwrap();
        assert!(!nr.contains(&json!("slash_commands")), "{nr:?}");
        assert!(nr.contains(&json!("memory_files")));
        assert_eq!(d["origin"], "aura");
    }

    /// An agent's whole breakdown (qwen) is the agent's view, and its sections are reported.
    #[test]
    fn an_agent_breakdown_is_the_agents_view() {
        let snap = json!({"turn": 0, "source": "acp: qwen/status/session/context_usage", "model": "m",
            "total": 20930, "max": 1000000, "autocompact_threshold": 850000,
            "categories": [{"id": "system_prompt", "name": "System prompt", "tokens": 4000, "kind": "used"},
                           {"id": "mcp_tools", "name": "MCP tools", "tokens": 0, "kind": "used"},
                           {"id": "system_tools", "name": "System tools", "tokens": 6000, "kind": "used"},
                           {"id": "memory_files", "name": "Memory files", "tokens": 1600, "kind": "used"}],
            "memory_files": [{"path": "~/w/QWEN.md", "kind": "Instructions", "tokens": 200}],
            "mcp": {"servers": [], "tokens_loaded": 0, "tokens_instructions": 0, "tokens_deferred": 0},
            "agents": null, "skills": {"count": 2, "tokens": 8300}, "slash_commands": {"count": 4, "tokens": 0},
            "messages": {}, "tool_calls": []});
        let usage = json!({"type": "usage", "context_used": 5, "context_size": 256000});
        let d = v(
            &[
                usage.clone(),
                json!({"type": "context_usage", "snapshot": snap}),
            ],
            "qwen",
            &[],
        );
        assert_eq!(d["origin"], "agent");
        assert_eq!(d["latest"]["total"], 20930);
        assert_eq!(
            d["not_reported"],
            json!(["custom_agents", "messages_split", "deferred"])
        );
    }

    /// The agent said it runs no MCP server (grok's lean build): the servers its config files name
    /// are not shown as its servers.
    #[test]
    fn an_empty_mcp_report_is_not_replaced_by_the_config() {
        let snap = json!({"turn": 0, "source": "acp: _x.ai/mcp + models _meta", "total": 0, "max": 256000,
            "categories": [], "memory_files": [],
            "mcp": {"servers": [], "tokens_loaded": 0, "tokens_instructions": 0, "tokens_deferred": 0},
            "messages": {}, "tool_calls": []});
        // aura builds a snapshot of its own (a usage event), with the configured servers in it
        let usage = json!({"type": "usage", "context_used": 5, "context_size": 256000});
        let d = v(
            &[
                usage.clone(),
                json!({"type": "context_usage", "snapshot": snap}),
            ],
            "grok",
            &["from-config".into()],
        );
        assert_eq!(d["latest"]["mcp"]["servers"], json!([]), "{d}");
        // without the agent's report, the configured ones are listed as before
        let snap2 = json!({"turn": 0, "source": "acp: models _meta", "total": 0, "max": 256000,
            "categories": [], "mcp": {"servers": []}, "tool_calls": []});
        let d2 = v(
            &[usage, json!({"type": "context_usage", "snapshot": snap2})],
            "grok",
            &["from-config".into()],
        );
        assert_eq!(d2["latest"]["mcp"]["servers"][0]["name"], "from-config");
    }

    /// No agent snapshot: the view is aura's, exactly as before.
    #[test]
    fn without_an_agent_snapshot_nothing_changes() {
        let rows = [json!({"type": "usage", "context_used": 5, "context_size": 10})];
        let d = v(&rows, "grok", &[]);
        assert_eq!(d["origin"], "aura");
        assert_eq!(d["latest"]["source"], "aura: usage events + tool calls");
        assert_eq!(d["not_reported"].as_array().unwrap().len(), 10);
    }
}

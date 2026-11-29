//! muster's fill-in for the Context window (contract C2): what an agent reports wins, muster fills
//! every section the agent leaves empty from its own derivation, and the view says, per section,
//! where its numbers come from (`origins`: `"agent"`, `"muster"` or `"none"`).
//!
//! muster's sources: the session's own events (`usage` totals, `tool_call` counts, and the text of
//! prompts, replies and tool payloads for token estimates), and what the agent loads by itself in
//! the session's folder ([`muster_core::ctxderive`]: instruction files, skills, agents, commands,
//! MCP config names, the compaction rule). Estimates are labelled: their section's origin is
//! `"muster"`, and a total muster estimated has `source` saying so.

use muster_core::ctxderive::{self, est_tokens, Derived, Places};
use muster_core::event::{ContextCategory, ContextSnapshot, NamedTokens};
use muster_core::registry::Registry;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The sections a view reports an origin for, in the page's order.
pub(crate) const SECTIONS: [&str; 11] = [
    "total",
    "window",
    "compaction",
    "categories",
    "memory",
    "mcp",
    "skills",
    "agents",
    "commands",
    "tools",
    "messages",
];

/// What an agent other than Claude may not report: the same sections stay in the UI and say so.
const NOT_REPORTED: [&str; 10] = [
    "system_prompt",
    "system_tools",
    "custom_agents",
    "memory_files",
    "skills",
    "slash_commands",
    "messages_split",
    "deferred",
    "autocompact",
    "mcp_tools",
];

/// Most distinct tool names a tally keeps (as the call counts do); the rest count together.
const MAX_TOOLS: usize = 256;
const OTHER_TOOLS: &str = "(other tools)";
/// Tool call ids remembered to name the tool of a later `tool_update` (the most recent ones).
const MAX_IDS: usize = 1024;

/// Characters of text the session's events carried since the last compaction, by kind: the base
/// of muster's estimate of the messages in the context window. Bounded like the call counts.
#[derive(Default, Debug)]
pub(crate) struct Tally {
    user: u64,
    assistant: u64,
    calls: u64,
    results: u64,
    /// tool name -> characters of its calls and results
    by_tool: BTreeMap<String, u64>,
    ids: VecDeque<(String, String)>,
    /// The last `usage` event's prompt (its uncached input, cache reads and writes, and output) when
    /// it carried no context size:
    /// the agent's own count of what it sent, for an agent that reports no context total (Grok
    /// over ACP: `input` 83,420 for a "say ok" turn, `context_used` null).
    last_prompt: Option<u64>,
    /// Tool calls since the last prompt: a prompt that ran tools made several model calls, and its
    /// `input` is their sum (Grok: 365,429 over 13 tool calls), not the context's size.
    turn_tools: u64,
}

fn chars(v: &Value) -> u64 {
    v.as_str().map_or(0, |s| s.chars().count() as u64)
}

impl Tally {
    pub(crate) fn feed(&mut self, e: &Value) {
        match e["type"].as_str().unwrap_or("") {
            "user_prompt" => {
                self.user += chars(&e["text"]);
                self.turn_tools = 0;
            }
            // thinking is not kept in the window across turns by the agents muster knows; replies are
            "chunk" if e["role"] == "agent" => self.assistant += chars(&e["text"]),
            "tool_call" => {
                let raw = e["tool"]
                    .as_str()
                    .or_else(|| e["kind"].as_str())
                    .unwrap_or("");
                let name = muster_core::mcpconfig::safe_name(raw).unwrap_or_else(|| "other".into());
                let n = chars(&e["title"])
                    + e["locations"]
                        .as_array()
                        .map_or(0, |a| a.iter().map(chars).sum());
                self.calls += n;
                self.turn_tools += 1;
                let name = self.add(name, n);
                if let Some(id) = e["id"].as_str() {
                    if self.ids.len() >= MAX_IDS {
                        self.ids.pop_front();
                    }
                    self.ids.push_back((id.chars().take(200).collect(), name));
                }
            }
            "tool_update" => {
                let out = chars(&e["output_delta"]);
                // an edit's new text is the call's own input
                let input = chars(&e["diff"]["new"]) + chars(&e["diff"]["unified"]);
                self.results += out;
                self.calls += input;
                let id = e["id"].as_str().unwrap_or("");
                let name = self
                    .ids
                    .iter()
                    .rev()
                    .find(|(i, _)| i == id)
                    .map(|(_, n)| n.clone());
                if let Some(name) = name {
                    self.add(name, out + input);
                }
            }
            "usage" => {
                if e["context_used"].is_u64() || self.turn_tools > 0 {
                    // a context size of its own, or a prompt of several model calls (its input is
                    // their sum): no stand-in
                    self.last_prompt = None;
                } else if let Some(i) = e["input"].as_u64() {
                    // `input` is the uncached input: the prompt is it, what was read from and
                    // written to the cache, and the output
                    let n = |k: &str| e[k].as_u64().unwrap_or(0);
                    self.last_prompt = Some(
                        i.saturating_add(n("cache_read"))
                            .saturating_add(n("cache_write"))
                            .saturating_add(n("output")),
                    );
                }
            }
            // the agent replaced its history with a summary: what was counted is gone
            "compaction" => {
                // the context is gone, the turn is not: its tool calls still make its usage a sum
                let ids = std::mem::take(&mut self.ids);
                *self = Tally {
                    ids,
                    turn_tools: self.turn_tools,
                    ..Tally::default()
                };
            }
            _ => {}
        }
    }

    /// Add `n` characters to a tool; returns the key it was counted under.
    fn add(&mut self, name: String, n: u64) -> String {
        let key = if self.by_tool.contains_key(&name) || self.by_tool.len() < MAX_TOOLS {
            name
        } else {
            OTHER_TOOLS.to_string()
        };
        *self.by_tool.entry(key.clone()).or_insert(0) += n;
        key
    }

    fn any(&self) -> bool {
        self.user + self.assistant + self.calls + self.results > 0
    }
}

/// What the session's events say, from `context::ContextAgg`.
pub(crate) struct Fill {
    pub used: Option<u64>,
    pub size: Option<u64>,
    pub turns: u32,
    pub model: Option<String>,
    /// `[{name, calls}]`, muster's own count.
    pub calls: Vec<Value>,
    /// muster's MCP block (servers from the config and the calls), see `context::mcp_of`.
    pub mcp: Value,
    /// muster knows something about MCP: the agent has a config muster reads, or called an MCP tool.
    pub mcp_known: bool,
}

/// One section's origin.
#[derive(Clone, Copy, PartialEq, Debug)]
enum O {
    Agent,
    Muster,
    None,
}

impl O {
    fn s(self) -> &'static str {
        match self {
            O::Agent => "agent",
            O::Muster => "muster",
            O::None => "none",
        }
    }
}

/// The agent call named in a snapshot's `source` reports this section, an empty one included.
fn source_reports(source: &str, section: &str) -> bool {
    let calls: &[&str] = match section {
        "mcp" => &[
            "_x.ai/mcp",
            "mcpServerStatus/list",
            "mcpServer/startupStatus",
        ],
        "memory" => &["thread/start"],
        _ => &[],
    };
    calls.iter().any(|c| source.contains(c))
}

/// Two spellings of one file: the same path, or the same path once `~` is the user's home.
fn same_file(a: &str, b: &str) -> bool {
    let home = std::env::var("HOME").unwrap_or_default();
    let n = |p: &str| match p.strip_prefix('~') {
        Some(rest) if !home.is_empty() => format!("{home}{rest}"),
        _ => p.to_string(),
    };
    n(a) == n(b)
}

/// The snapshot a view shows, its per-section origins and what is still not reported.
/// `complete`: the agent reports every section itself (Claude Code): its snapshot is kept as it
/// is, with muster's tool call count.
pub(crate) fn merge(
    complete: bool,
    snap: Option<&Value>,
    f: &Fill,
    t: &Tally,
    d: &Derived,
) -> (Value, Value, Vec<&'static str>) {
    let mut o: BTreeMap<&'static str, O> = SECTIONS.iter().map(|s| (*s, O::None)).collect();
    if complete {
        let Some(v) = snap else {
            return (Value::Null, origins_json(&o), Vec::new());
        };
        let mut v = v.clone();
        let tokens = v["messages"]["tools_by_type"]
            .as_array()
            .is_some_and(|a| !a.is_empty());
        if let Some(m) = v.as_object_mut() {
            m.insert("tool_calls".into(), json!(f.calls));
        }
        for s in SECTIONS {
            o.insert(s, O::Agent);
        }
        o.insert("tools", if tokens { O::Agent } else { O::Muster });
        return (v, origins_json(&o), Vec::new());
    }

    let agent: Option<ContextSnapshot> = snap.and_then(|v| serde_json::from_value(v.clone()).ok());
    let mut s = agent.clone().unwrap_or_default();
    let mut filled: Vec<&str> = Vec::new();

    // the window and the total: the agent's snapshot, else its usage events (its own numbers)
    if s.max > 0 {
        o.insert("window", O::Agent);
    } else if let Some(z) = f.size.filter(|z| *z > 0) {
        s.max = z;
        o.insert("window", O::Agent);
    }
    if s.total > 0 {
        o.insert("total", O::Agent);
    } else if let Some(u) = f.used {
        s.total = u;
        o.insert("total", O::Agent);
    }
    if s.model.is_none() {
        s.model = f.model.clone();
    }
    if s.turn == 0 {
        s.turn = f.turns;
    }

    // what the agent loads by itself. A section the agent's own call names is reported even when
    // it is empty (Codex `thread/start` lists the instruction files it loads, none included; grok's
    // `_x.ai/mcp` and Codex's MCP status list the servers it runs, none included).
    let said = |section: &str| {
        agent
            .as_ref()
            .is_some_and(|a| source_reports(&a.source, section))
    };
    if !s.memory_files.is_empty() || said("memory") {
        // the agent's files; a size it leaves at 0 comes from muster's read of the same file
        let mut sized = false;
        if let Some(m) = &d.memory {
            for f in s.memory_files.iter_mut().filter(|f| f.tokens == 0) {
                if let Some(t) = m
                    .iter()
                    .find(|g| same_file(&g.path, &f.path))
                    .map(|g| g.tokens)
                {
                    f.tokens = t;
                    sized |= t > 0;
                }
            }
        }
        if sized {
            filled.push("memory file sizes");
        }
        o.insert("memory", O::Agent);
    } else if let Some(m) = &d.memory {
        s.memory_files = m.clone();
        o.insert("memory", O::Muster);
        filled.push("memory files");
    }
    for (key, mine, theirs, what) in [
        ("skills", &mut s.skills, &d.skills, "skills"),
        ("agents", &mut s.agents, &d.agents, "custom agents"),
        ("commands", &mut s.slash_commands, &d.commands, "commands"),
    ] {
        if let Some(m) = mine.as_mut() {
            // the agent's count; its size, when it gives none, muster's estimate of the same folder
            if m.tokens == 0 {
                if let Some(t) = theirs.as_ref().map(|t| t.tokens).filter(|t| *t > 0) {
                    m.tokens = t;
                    filled.push(what);
                }
            }
            o.insert(key, O::Agent);
        } else if theirs.is_some() {
            *mine = theirs.clone();
            o.insert(key, O::Muster);
            filled.push(what);
        }
    }
    if !s.mcp.servers.is_empty() || said("mcp") {
        o.insert("mcp", O::Agent);
    } else if f.mcp_known {
        if let Ok(m) = serde_json::from_value(f.mcp.clone()) {
            s.mcp = m;
        }
        o.insert("mcp", O::Muster);
        filled.push("MCP config");
    }

    // tool calls: always muster's own count; tokens the agent's, else estimated from the payloads
    s.tool_calls = serde_json::from_value(json!(f.calls)).unwrap_or_default();
    let agent_msgs = {
        let m = &s.messages;
        m.user + m.assistant + m.tool_calls + m.tool_results + m.attachments + m.other > 0
    };
    o.insert(
        "tools",
        if s.messages.tools_by_type.is_empty() {
            O::Muster
        } else {
            O::Agent
        },
    );
    let mut msgs_muster = false;
    if agent_msgs {
        o.insert("messages", O::Agent);
    } else if t.any() || f.turns > 0 {
        let m = &mut s.messages;
        m.user = est_tokens(t.user);
        m.assistant = est_tokens(t.assistant);
        m.tool_calls = est_tokens(t.calls);
        m.tool_results = est_tokens(t.results);
        if m.tools_by_type.is_empty() {
            m.tools_by_type = tools_by_type(t);
        }
        o.insert("messages", O::Muster);
        msgs_muster = true;
        filled.push("message estimates");
    }

    // no context total from the agent: its last prompt's token count, else the parts muster
    // knows, once a turn has run
    let mut measured = o["total"] == O::Agent;
    let mut total_from = "";
    if o["total"] == O::None && f.turns > 0 {
        if let Some(p) = t.last_prompt.filter(|p| *p > 0) {
            s.total = p;
            measured = true;
            total_from =
                "muster: the context total is the agent's last prompt (input, cache and output tokens)";
        } else {
            let parts = fixed_parts(&s) + msgs_sum(&s);
            if parts > 0 {
                s.total = parts;
                total_from = "muster estimate: the agent reports no total";
            }
        }
        if s.total > 0 {
            o.insert("total", O::Muster);
        }
    }
    if o["total"] == O::None && agent.is_none() {
        let o2 = origins_only(&o, d, f);
        return (Value::Null, origins_json(&o2), not_reported(&s, &o2));
    }

    // compaction: switched off by the agent (no point, and no rule in its place), else the agent's
    // point, else the agent's documented rule on its window
    if s.autocompact_enabled == Some(false) {
        s.autocompact_threshold = None;
        o.insert("compaction", O::Agent);
    } else if s.autocompact_threshold.is_some() {
        o.insert("compaction", O::Agent);
    } else if let Some(th) = d.threshold(s.max) {
        s.autocompact_threshold = Some(th);
        s.autocompact_enabled.get_or_insert(true);
        o.insert("compaction", O::Muster);
        filled.push("compaction rule");
    }

    // categories: the agent's, else muster's stack of what it knows plus the rest of the total
    if !s.categories.is_empty() {
        o.insert("categories", O::Agent);
    } else {
        s.categories = categories(&mut s, measured, msgs_muster);
        o.insert("categories", O::Muster);
    }

    s.source = match &agent {
        Some(a) if filled.is_empty() => a.source.clone(),
        Some(a) => format!("{} + muster: {}", a.source, filled.join(", ")),
        None => {
            let mut src = String::from("muster: usage events + tool calls");
            if !total_from.is_empty() {
                src = total_from.to_string();
            }
            for w in &filled {
                src.push_str(", ");
                src.push_str(w);
            }
            src
        }
    };
    let nr = not_reported(&s, &o);
    let v = serde_json::to_value(&s).unwrap_or(Value::Null);
    (v, origins_json(&o), nr)
}

/// With no snapshot yet: the origins muster could already name (what the agent loads by itself).
fn origins_only(o: &BTreeMap<&'static str, O>, d: &Derived, f: &Fill) -> BTreeMap<&'static str, O> {
    let mut o = o.clone();
    for (k, known) in [
        ("memory", d.memory.is_some()),
        ("skills", d.skills.is_some()),
        ("agents", d.agents.is_some()),
        ("commands", d.commands.is_some()),
        ("mcp", f.mcp_known),
    ] {
        if known && o[k] == O::None {
            o.insert(k, O::Muster);
        }
    }
    o
}

fn origins_json(o: &BTreeMap<&'static str, O>) -> Value {
    let mut m = Map::new();
    for s in SECTIONS {
        m.insert(s.into(), json!(o.get(s).copied().unwrap_or(O::None).s()));
    }
    Value::Object(m)
}

/// What neither the agent nor muster can say, by the ids the page knows.
fn not_reported(s: &ContextSnapshot, o: &BTreeMap<&'static str, O>) -> Vec<&'static str> {
    let cat = |id: &str| s.categories.iter().any(|c| c.id == id);
    let mcp_tokens = s.mcp.tokens_loaded + s.mcp.tokens_deferred + s.mcp.tokens_instructions > 0
        || s.mcp.servers.iter().any(|x| x.tokens > 0);
    NOT_REPORTED
        .into_iter()
        .filter(|id| match *id {
            "system_prompt" => !cat("system_prompt"),
            "system_tools" => !cat("system_tools"),
            "custom_agents" => o["agents"] == O::None,
            "memory_files" => o["memory"] == O::None,
            "skills" => o["skills"] == O::None,
            "slash_commands" => o["commands"] == O::None,
            "messages_split" => o["messages"] == O::None,
            "deferred" => !s.categories.iter().any(|c| c.kind == "deferred"),
            "autocompact" => s.autocompact_threshold.is_none(),
            "mcp_tools" => !mcp_tokens,
            _ => true,
        })
        .collect()
}

fn tools_by_type(t: &Tally) -> Vec<NamedTokens> {
    let mut v: Vec<NamedTokens> = t
        .by_tool
        .iter()
        .filter(|(_, n)| **n > 0)
        .map(|(name, n)| NamedTokens {
            name: name.clone(),
            tokens: est_tokens(*n),
        })
        .collect();
    v.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.name.cmp(&b.name)));
    v
}

fn fixed_parts(s: &ContextSnapshot) -> u64 {
    s.memory_files.iter().map(|m| m.tokens).sum::<u64>()
        + s.skills.as_ref().map_or(0, |c| c.tokens)
        + s.agents.as_ref().map_or(0, |c| c.tokens)
}

fn msgs_sum(s: &ContextSnapshot) -> u64 {
    let m = &s.messages;
    m.user + m.assistant + m.tool_calls + m.tool_results + m.attachments + m.other
}

/// `x * num / den` without overflow.
fn scale(x: u64, num: u64, den: u64) -> u64 {
    if den == 0 {
        return 0;
    }
    ((x as u128 * num as u128) / den as u128) as u64
}

/// muster's stack for a snapshot with no categories: memory files, skills, custom agents and the
/// messages it estimated, the rest of the agent's total (system prompt, tool schemas, anything
/// muster cannot see), then free space and the compaction buffer. The estimated parts never exceed
/// a total the agent reported: they shrink to fit it, and so does the messages split.
fn categories(
    s: &mut ContextSnapshot,
    total_reported: bool,
    msgs_muster: bool,
) -> Vec<ContextCategory> {
    let total = s.total;
    let mut parts: Vec<(&str, &str, u64)> = vec![
        (
            "memory_files",
            "Memory files",
            s.memory_files.iter().map(|m| m.tokens).sum(),
        ),
        (
            "skills",
            "Skills",
            s.skills.as_ref().map_or(0, |c| c.tokens),
        ),
        (
            "custom_agents",
            "Custom agents",
            s.agents.as_ref().map_or(0, |c| c.tokens),
        ),
    ];
    let msgs_raw = msgs_sum(s);
    if total_reported {
        // estimates larger than the agent's own total are over-counts (an agent that caps its
        // skills listing, as Codex does): the largest leaves the stack until the rest fits; its
        // section still shows muster's count
        while parts.iter().map(|p| p.2).sum::<u64>() > total {
            if let Some(p) = parts.iter_mut().max_by_key(|p| p.2) {
                p.2 = 0;
            }
        }
    }
    let fixed: u64 = parts.iter().map(|p| p.2).sum();
    let msgs = if total_reported {
        msgs_raw.min(total - fixed)
    } else {
        msgs_raw
    };
    if msgs_muster && msgs < msgs_raw {
        // the agent trimmed or the estimate ran high: the split shrinks with the category
        let m = &mut s.messages;
        for x in [
            &mut m.user,
            &mut m.assistant,
            &mut m.tool_calls,
            &mut m.tool_results,
        ] {
            *x = scale(*x, msgs, msgs_raw);
        }
        for t in m.tools_by_type.iter_mut() {
            t.tokens = scale(t.tokens, msgs, msgs_raw);
        }
    }
    let mut cats: Vec<ContextCategory> = parts
        .into_iter()
        .filter(|p| p.2 > 0)
        .map(|(id, name, tokens)| ContextCategory {
            id: id.into(),
            name: name.into(),
            tokens,
            kind: "used".into(),
        })
        .collect();
    let known: u64 = cats.iter().map(|c| c.tokens).sum::<u64>() + msgs;
    if msgs > 0 {
        cats.push(ContextCategory {
            id: "messages".into(),
            name: "Messages".into(),
            tokens: msgs,
            kind: "used".into(),
        });
    }
    let rest = total.saturating_sub(known);
    if rest > 0 {
        cats.push(ContextCategory {
            id: "unattributed".into(),
            name: "System, tools, rest".into(),
            tokens: rest,
            kind: "used".into(),
        });
    }
    let max = s.max;
    if max > total {
        match s.autocompact_threshold.filter(|th| *th <= max) {
            Some(th) => {
                if th > total {
                    cats.push(free(th - total));
                }
                cats.push(ContextCategory {
                    id: "autocompact_buffer".into(),
                    name: "Autocompact buffer".into(),
                    tokens: max - th.max(total),
                    kind: "buffer".into(),
                });
            }
            None => cats.push(free(max - total)),
        }
    }
    cats
}

fn free(tokens: u64) -> ContextCategory {
    ContextCategory {
        id: "free_space".into(),
        name: "Free space".into(),
        tokens,
        kind: "free".into(),
    }
}

/// How long a derivation is reused: the page asks again on every update, and a skills folder can
/// hold hundreds of entries.
const TTL: Duration = Duration::from_secs(20);
/// Derivations kept at most.
const MAX_CACHED: usize = 64;

type Key = (String, String, PathBuf, PathBuf, PathBuf);
type Slot = OnceLock<(Instant, Arc<Derived>)>;
type Cache = Mutex<HashMap<Key, Arc<Slot>>>;

fn cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// The session pump, a Context view and its drawers can all request the same cold scan. Share
/// that scan while allowing different working directories to be read independently.
fn cached(cache: &Cache, key: Key, read: impl FnOnce() -> Derived) -> Arc<Derived> {
    let slot = {
        let mut entries = cache.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(slot) = entries
            .get(&key)
            .filter(|slot| slot.get().is_none_or(|(at, _)| at.elapsed() < TTL))
        {
            slot.clone()
        } else {
            entries.remove(&key);
            if entries.len() >= MAX_CACHED {
                // Evict a completed scan first. At capacity, distinct concurrent scans can still
                // run, but only the first MAX_CACHED in-flight entries occupy cache slots.
                if let Some(oldest) = entries
                    .iter()
                    .filter_map(|(key, slot)| slot.get().map(|(at, _)| (key, at)))
                    .min_by_key(|(_, at)| *at)
                    .map(|(key, _)| key.clone())
                {
                    entries.remove(&oldest);
                }
            }
            let slot = Arc::new(Slot::new());
            if entries.len() < MAX_CACHED {
                entries.insert(key, slot.clone());
            }
            slot
        }
    };
    slot.get_or_init(|| {
        let d = Arc::new(read());
        (Instant::now(), d)
    })
    .1
    .clone()
}

/// What the agent loads by itself in `cwd`, from its manifest (reused for [`TTL`]). Blocking:
/// it reads the file system.
pub(crate) fn derived(
    reg: &Registry,
    agent: &str,
    build: &str,
    cwd: &Path,
    user_home: &Path,
    muster_home: &Path,
) -> Arc<Derived> {
    let key: Key = (
        agent.to_string(),
        build.to_string(),
        cwd.to_path_buf(),
        user_home.to_path_buf(),
        muster_home.to_path_buf(),
    );
    cached(cache(), key, || match reg.get(agent) {
        Some(m) => ctxderive::derive(
            m.context.as_ref(),
            &m.mcp_config,
            build,
            &Places {
                user_home,
                muster_home,
                cwd,
            },
        ),
        None => Derived::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use muster_core::event::{ContextCount, ContextFile};

    #[test]
    fn simultaneous_context_requests_share_the_scan_until_it_expires() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Barrier,
        };
        let cache = Cache::default();
        let key = Key::default();
        let calls = AtomicUsize::new(0);
        let requests = Barrier::new(8);
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        requests.wait();
                        cached(&cache, key.clone(), || {
                            calls.fetch_add(1, Ordering::SeqCst);
                            Derived::default()
                        })
                    })
                })
                .collect();
            let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
            assert!(results
                .iter()
                .all(|result| Arc::ptr_eq(result, &results[0])));
        });
        assert_eq!(calls.into_inner(), 1);

        let old = Arc::new(Derived::default());
        cache.lock().unwrap().insert(
            key.clone(),
            Arc::new(Slot::from((Instant::now() - TTL, old.clone()))),
        );
        let refreshed = cached(&cache, key.clone(), Derived::default);
        assert!(!Arc::ptr_eq(&refreshed, &old));
        assert!(Arc::ptr_eq(
            &refreshed,
            &cached(&cache, key, || panic!("warm scan"))
        ));
    }

    fn fill(used: Option<u64>, size: Option<u64>, turns: u32) -> Fill {
        Fill {
            used,
            size,
            turns,
            model: Some("m".into()),
            calls: vec![json!({"name": "shell", "calls": 2})],
            mcp: json!({"servers": [{"name": "docs", "status": "configured", "tools": 0, "tokens": 0}],
                        "tokens_loaded": 0, "tokens_instructions": 0, "tokens_deferred": 0}),
            mcp_known: true,
        }
    }

    fn derived_fx() -> Derived {
        Derived {
            memory: Some(vec![ContextFile {
                path: "~/proj/AGENTS.md".into(),
                kind: "Project".into(),
                tokens: 1_000,
            }]),
            skills: Some(ContextCount {
                count: 3,
                tokens: 300,
            }),
            memory_paths: Default::default(),
            skill_items: Vec::new(),
            agent_items: Vec::new(),
            command_items: Vec::new(),
            agents: None,
            commands: Some(ContextCount {
                count: 0,
                tokens: 0,
            }),
            mcp: Some(vec!["docs".into()]),
            compaction: Some((0.85, None)),
        }
    }

    fn tally(rows: &[Value]) -> Tally {
        let mut t = Tally::default();
        rows.iter().for_each(|r| t.feed(r));
        t
    }

    /// No agent snapshot: the agent's usage gives total and window, muster fills memory, skills,
    /// commands, MCP, the compaction line and a message estimate; every number adds up to the
    /// total; origins say which is which; only what nobody knows stays "not reported".
    #[test]
    fn muster_fills_every_section_it_can_and_says_so() {
        let t = tally(&[
            json!({"type": "user_prompt", "text": "x".repeat(400)}),
            json!({"type": "chunk", "role": "agent", "text": "y".repeat(800)}),
            json!({"type": "chunk", "role": "thought", "text": "z".repeat(4000)}),
            json!({"type": "tool_call", "id": "c1", "tool": "shell", "kind": "run", "title": "ls -la", "locations": []}),
            json!({"type": "tool_update", "id": "c1", "status": "completed", "output_delta": "o".repeat(1200)}),
        ]);
        let (l, o, nr) = merge(
            false,
            None,
            &fill(Some(20_000), Some(100_000), 1),
            &t,
            &derived_fx(),
        );
        assert_eq!(
            o,
            json!({"total": "agent", "window": "agent", "compaction": "muster", "categories": "muster",
                   "memory": "muster", "mcp": "muster", "skills": "muster", "agents": "none",
                   "commands": "muster", "tools": "muster", "messages": "muster"})
        );
        assert_eq!(
            (l["total"].clone(), l["max"].clone()),
            (json!(20_000), json!(100_000))
        );
        assert_eq!(l["autocompact_threshold"], 85_000);
        assert_eq!(l["memory_files"][0]["path"], "~/proj/AGENTS.md");
        assert_eq!(l["skills"], json!({"count": 3, "tokens": 300}));
        // the thought is not counted; user 100, assistant 200, calls 2 (6 chars), results 300
        let m = &l["messages"];
        assert_eq!(
            (
                m["user"].clone(),
                m["assistant"].clone(),
                m["tool_calls"].clone(),
                m["tool_results"].clone()
            ),
            (json!(100), json!(200), json!(2), json!(300))
        );
        assert_eq!(
            m["tools_by_type"],
            json!([{"name": "shell", "tokens": 302}])
        );
        let cats: Vec<(String, u64, String)> = l["categories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["id"].as_str().unwrap().into(),
                    c["tokens"].as_u64().unwrap(),
                    c["kind"].as_str().unwrap().into(),
                )
            })
            .collect();
        assert_eq!(
            cats,
            [
                ("memory_files".into(), 1_000, "used".into()),
                ("skills".into(), 300, "used".into()),
                ("messages".into(), 602, "used".into()),
                ("unattributed".into(), 20_000 - 1_902, "used".into()),
                ("free_space".into(), 85_000 - 20_000, "free".into()),
                ("autocompact_buffer".into(), 15_000, "buffer".into()),
            ]
        );
        let used: u64 = cats.iter().filter(|c| c.2 == "used").map(|c| c.1).sum();
        assert_eq!(used, 20_000, "the stack adds up to the agent's total");
        assert_eq!(
            nr,
            [
                "system_prompt",
                "system_tools",
                "custom_agents",
                "deferred",
                "mcp_tools"
            ]
        );
        assert!(l["source"].as_str().unwrap().starts_with("muster:"));
        assert_eq!(l["tool_calls"], json!([{"name": "shell", "calls": 2}]));
    }

    /// Estimates never exceed a total the agent reported: the messages shrink first (and their
    /// split with them), then the fixed parts.
    #[test]
    fn estimates_shrink_to_the_agents_total() {
        let t = tally(&[json!({"type": "user_prompt", "text": "x".repeat(40_000)})]);
        let (l, _, _) = merge(
            false,
            None,
            &fill(Some(1_500), Some(10_000), 1),
            &t,
            &derived_fx(),
        );
        let cats = l["categories"].as_array().unwrap();
        let used: u64 = cats
            .iter()
            .filter(|c| c["kind"] == "used")
            .map(|c| c["tokens"].as_u64().unwrap())
            .sum();
        assert_eq!(used, 1_500, "{cats:?}");
        assert_eq!(
            l["messages"]["user"], 200,
            "the split shrank with the category"
        );
        // a part larger than the total leaves the stack (its section keeps muster's count)
        let (l, _, _) = merge(
            false,
            None,
            &fill(Some(650), Some(10_000), 1),
            &t,
            &derived_fx(),
        );
        let got: Vec<(String, u64)> = l["categories"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["kind"] == "used")
            .map(|c| {
                (
                    c["id"].as_str().unwrap().into(),
                    c["tokens"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(got, [("skills".into(), 300), ("messages".into(), 350)]);
        assert_eq!(l["memory_files"][0]["tokens"], 1_000);
    }

    /// A partial agent snapshot (contract C1) keeps what the agent said and gets the rest from
    /// muster; a complete one (Claude) is kept as it is, with muster's call count.
    #[test]
    fn the_agent_wins_and_muster_fills_the_rest() {
        let snap = json!({"turn": 2, "source": "codex app-server thread/tokenUsage/updated",
                          "total": 5_000, "max": 258_400, "categories": [], "memory_files": [],
                          "mcp": {"servers": [], "tokens_loaded": 0, "tokens_instructions": 0, "tokens_deferred": 0},
                          "messages": {"tool_calls": 0, "tool_results": 0, "attachments": 0, "assistant": 0, "user": 0,
                                       "other": 0, "tools_by_type": [], "attachments_by_type": []},
                          "tool_calls": []});
        let (l, o, _) = merge(
            false,
            Some(&snap),
            &fill(Some(9), Some(9), 2),
            &Tally::default(),
            &derived_fx(),
        );
        assert_eq!(
            (l["total"].clone(), l["max"].clone()),
            (json!(5_000), json!(258_400))
        );
        assert_eq!(
            (o["total"].clone(), o["memory"].clone()),
            (json!("agent"), json!("muster"))
        );
        assert!(l["source"]
            .as_str()
            .unwrap()
            .starts_with("codex app-server thread/tokenUsage/updated + muster: memory files"));
        let claude = json!({"turn": 1, "source": "claude get_context_usage", "total": 7, "categories": [{"id": "system_prompt"}],
                            "messages": {"tools_by_type": [{"name": "Bash", "tokens": 5}]}});
        let (l, o, nr) = merge(
            true,
            Some(&claude),
            &fill(None, None, 1),
            &Tally::default(),
            &derived_fx(),
        );
        assert_eq!(l["categories"], claude["categories"]);
        assert_eq!(l["tool_calls"], json!([{"name": "shell", "calls": 2}]));
        assert_eq!(
            (o["memory"].clone(), o["tools"].clone()),
            (json!("agent"), json!("agent"))
        );
        assert!(nr.is_empty());
        // no snapshot from a complete reporter yet: nothing to show
        assert!(merge(
            true,
            None,
            &fill(Some(1), None, 1),
            &Tally::default(),
            &derived_fx()
        )
        .0
        .is_null());
    }

    /// Rules carried over from the ACP and Codex branches: a section the agent's own call names is
    /// reported even when empty (grok `_x.ai/mcp`: no servers; Codex `thread/start`: no instruction
    /// files), the agent's own breakdown is the agent's view (a 0 in it is a figure), and a count
    /// the agent gives without a size keeps its count and takes muster's size.
    #[test]
    fn agent_sections_win_even_when_empty_and_sizes_are_filled() {
        let empty_msgs = json!({"tool_calls": 0, "tool_results": 0, "attachments": 0, "assistant": 0, "user": 0,
                                "other": 0, "tools_by_type": [], "attachments_by_type": []});
        let none = json!({"servers": [], "tokens_loaded": 0, "tokens_instructions": 0, "tokens_deferred": 0});
        let grok = json!({"turn": 1, "source": "acp: models _meta + _x.ai/mcp", "total": 1_357, "max": 256_000,
                          "categories": [], "memory_files": [], "mcp": none, "messages": empty_msgs,
                          "slash_commands": {"count": 31, "tokens": 0}, "tool_calls": []});
        let (l, o, _) = merge(
            false,
            Some(&grok),
            &fill(Some(9), Some(9), 1),
            &Tally::default(),
            &derived_fx(),
        );
        assert_eq!(o["mcp"], json!("agent"), "grok said it runs no MCP server");
        assert_eq!(
            l["mcp"]["servers"],
            json!([]),
            "config names must not replace what grok runs"
        );
        assert_eq!(l["slash_commands"]["count"], 31);
        let codex = json!({"turn": 1, "source": "codex app-server thread/start", "total": 9_000, "max": 258_400,
                           "categories": [], "memory_files": [{"path": "~/proj/AGENTS.md", "kind": "Project", "tokens": 0}],
                           "mcp": none, "messages": empty_msgs, "skills": {"count": 249, "tokens": 0}, "tool_calls": []});
        let (l, o, _) = merge(
            false,
            Some(&codex),
            &fill(Some(9), Some(9), 1),
            &Tally::default(),
            &derived_fx(),
        );
        assert_eq!(
            l["memory_files"][0]["tokens"], 1_000,
            "the 0 size comes from muster's read of the same file"
        );
        assert_eq!(
            (l["skills"]["count"].clone(), l["skills"]["tokens"].clone()),
            (json!(249), json!(300))
        );
        assert_eq!(
            (o["memory"].clone(), o["skills"].clone()),
            (json!("agent"), json!("agent"))
        );
        let codex_none = json!({"turn": 1, "source": "codex app-server thread/start", "total": 9_000, "max": 258_400,
                                "categories": [], "memory_files": [], "mcp": none, "messages": empty_msgs, "tool_calls": []});
        let (l, o, _) = merge(
            false,
            Some(&codex_none),
            &fill(Some(9), Some(9), 1),
            &Tally::default(),
            &derived_fx(),
        );
        assert_eq!(
            (l["memory_files"].clone(), o["memory"].clone()),
            (json!([]), json!("agent")),
            "Codex loads none"
        );
        let qwen = json!({"turn": 0, "source": "acp: qwen/status/session/context_usage", "total": 20_930, "max": 1_000_000,
                          "categories": [{"id": "system_prompt", "name": "System prompt", "tokens": 4_000, "kind": "used"},
                                         {"id": "mcp_tools", "name": "MCP tools", "tokens": 0, "kind": "used"}],
                          "memory_files": [], "mcp": none, "messages": empty_msgs, "tool_calls": []});
        let (l, o, _) = merge(
            false,
            Some(&qwen),
            &fill(None, None, 0),
            &Tally::default(),
            &derived_fx(),
        );
        assert_eq!(o["categories"], json!("agent"));
        assert_eq!(l["categories"][1]["tokens"], 0);
    }

    /// An agent that reports no total at all gets muster's estimate once a turn ran, marked as
    /// one; before any turn there is no snapshot; a compaction empties the tally.
    #[test]
    fn an_estimated_total_and_the_empty_state() {
        let rows = [
            json!({"type": "user_prompt", "text": "x".repeat(4_000)}),
            json!({"type": "chunk", "role": "agent", "text": "y".repeat(400)}),
        ];
        let t = tally(&rows);
        let (l, o, _) = merge(false, None, &fill(None, None, 1), &t, &derived_fx());
        assert_eq!(o["total"], "muster");
        assert_eq!(l["total"], 1_000 + 300 + 1_000 + 100);
        assert!(l["source"].as_str().unwrap().starts_with("muster estimate"));
        assert_eq!(o["window"], "none");
        assert!(l["autocompact_threshold"].is_null(), "no window, no line");
        let (l, o, nr) = merge(
            false,
            None,
            &fill(None, None, 0),
            &Tally::default(),
            &derived_fx(),
        );
        assert!(l.is_null());
        assert_eq!(
            (o["memory"].clone(), o["total"].clone()),
            (json!("muster"), json!("none"))
        );
        assert!(!nr.contains(&"memory_files") && nr.contains(&"autocompact"));
        let mut t = tally(&rows);
        t.feed(&json!({"type": "compaction", "before": 9, "after": 1}));
        assert!(!t.any());
    }

    /// An agent whose usage carries its prompt tokens but no context total (Grok over ACP): the
    /// last prompt is the total, muster's (the stack fits inside it); a later context total wins.
    #[test]
    fn the_last_prompt_stands_in_for_a_missing_context_total() {
        let mut t = tally(&[
            json!({"type": "user_prompt", "text": "say ok"}),
            json!({"type": "usage", "input": 83_420, "output": 47, "context_used": null}),
        ]);
        let (l, o, _) = merge(false, None, &fill(None, None, 1), &t, &derived_fx());
        assert_eq!(
            (l["total"].clone(), o["total"].clone()),
            (json!(83_467), json!("muster"))
        );
        assert!(l["source"].as_str().unwrap().contains("last prompt"));
        let used: u64 = l["categories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["tokens"].as_u64().unwrap())
            .sum();
        assert_eq!(
            used, 83_467,
            "memory, skills, messages and the rest of the prompt"
        );
        t.feed(&json!({"type": "usage", "input": 9, "context_used": 70_000}));
        assert_eq!(t.last_prompt, None);
        // `input` is the uncached input: the prompt adds what the call read from and wrote to the
        // cache (agy's live turn, 2026-11-28: 48,925 uncached beside 270,204 read)
        let t = tally(&[
            json!({"type": "user_prompt", "text": "say ok"}),
            json!({"type": "usage", "input": 48_925, "cache_read": 270_204, "cache_write": null,
                   "output": 812, "context_used": null}),
        ]);
        assert_eq!(t.last_prompt, Some(48_925 + 270_204 + 812));
        // a prompt that ran tools: its input sums the model calls (his Grok session: 365,429 over 13
        // tool calls), so it is not the context's size
        let t = tally(&[
            json!({"type": "user_prompt", "text": "fix it"}),
            json!({"type": "tool_call", "id": "1", "tool": "other", "title": "read", "locations": []}),
            json!({"type": "usage", "input": 365_429, "output": 2_000, "context_used": null}),
        ]);
        assert_eq!(t.last_prompt, None);
        let (l, _, _) = merge(false, None, &fill(None, None, 1), &t, &derived_fx());
        assert!(l["total"].as_u64().unwrap_or(0) < 365_429, "{}", l["total"]);
        // a compaction in the middle of that turn does not forget its tool calls
        let t = tally(&[
            json!({"type": "user_prompt", "text": "fix it"}),
            json!({"type": "tool_call", "id": "1", "tool": "other", "title": "read", "locations": []}),
            json!({"type": "compaction"}),
            json!({"type": "usage", "input": 365_429, "output": 2_000, "context_used": null}),
        ]);
        assert_eq!(t.last_prompt, None);
    }

    /// Tool names in the tally are cleaned and bounded like the call counts.
    #[test]
    fn tally_names_are_safe_and_bounded() {
        let mut rows = vec![
            json!({"type": "tool_call", "id": "a", "tool": "mcp__x\u{1b}]0;t\u{7}__y", "title": "t"}),
        ];
        for i in 0..(MAX_TOOLS + 10) {
            rows.push(json!({"type": "tool_call", "id": format!("i{i}"), "tool": format!("t{i}"), "title": "abcd"}));
        }
        let t = tally(&rows);
        assert!(t.by_tool.len() <= MAX_TOOLS + 1);
        assert!(t.by_tool.keys().all(|k| !k.chars().any(char::is_control)));
        assert!(t.by_tool.get(OTHER_TOOLS).is_some_and(|n| *n >= 40));
    }
}

//! Recent sessions, from `launches.jsonl` and `turns.jsonl` (no conversation text lives there).

use crate::live::{cost_json, group_of_route_id, map_billing};
use aura_core::record::{launches_path, read_jsonl, turns_path};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

pub struct Rec {
    pub launch: Value,
    pub turns: Vec<Value>,
}

/// The last launch row per session (it holds the whole record) with that session's turn rows.
pub fn load(home: &Path) -> BTreeMap<String, Rec> {
    let mut m: BTreeMap<String, Rec> = BTreeMap::new();
    for r in read_jsonl(&launches_path(home)) {
        if let Some(s) = r["session"].as_str() {
            m.insert(
                s.to_string(),
                Rec {
                    launch: r,
                    turns: vec![],
                },
            );
        }
    }
    for t in read_jsonl(&turns_path(home)) {
        if let Some(rec) = t["session"].as_str().and_then(|s| m.get_mut(s)) {
            rec.turns.push(t);
        }
    }
    m
}

pub fn billing_of(l: &Value) -> &'static str {
    let route = l["route"].as_str();
    map_billing(
        l["billing"].as_str().unwrap_or("default"),
        route.and_then(group_of_route_id),
    )
}

fn status_of(l: &Value) -> &'static str {
    if l["end"].is_null() {
        "exited"
    } else if l["exit"]["error"].is_string() {
        "error"
    } else {
        "done"
    }
}

fn cost_of(rec: &Rec) -> Value {
    let billing = billing_of(&rec.launch);
    let (mut ch, mut es, mut any) = (0.0, 0.0, false);
    for t in &rec.turns {
        if let Some(c) = t["cost_usd"].as_f64() {
            any = true;
            if billing == "metered" && t["est"] != json!(true) {
                ch += c;
            } else {
                es += c;
            }
        }
    }
    cost_json(any.then_some((ch, es)))
}

pub fn summary(id: &str, rec: &Rec) -> Value {
    let l = &rec.launch;
    let ctx = rec
        .turns
        .iter()
        .rev()
        .find(|t| !t["context_used"].is_null() || !t["context_size"].is_null());
    let agent = l["agent"].as_str().unwrap_or("");
    let label = match l["route"].as_str() {
        Some(r) => format!("{agent} · {r}"),
        None => agent.to_string(),
    };
    json!({
        "id": id, "agent": l["agent"], "build": l["build"], "route": l["route"].as_str().unwrap_or("default"), "label": label,
        "billing": billing_of(l), "status": status_of(l), "needs_you": false,
        "context": ctx.map(|t| json!({"used": t["context_used"], "size": t["context_size"]})),
        "cost": cost_of(rec), "started_at": l["start"], "turns": rec.turns.len(),
    })
}

pub fn detail(id: &str, rec: &Rec) -> Value {
    let mut v = summary(id, rec);
    let billing = billing_of(&rec.launch);
    v["cwd"] = rec.launch["cwd"].clone();
    v["permission"] = Value::Null;
    v["turns"] = json!(rec
        .turns
        .iter()
        .map(|t| {
            let c = t["cost_usd"].as_f64().map(|c| {
                if billing == "metered" && t["est"] != json!(true) {
                    (c, 0.0)
                } else {
                    (0.0, c)
                }
            });
            json!({"n": t["turn"], "title": "", "started_at": null, "ended_at": t["ts"],
                   "usage": {"input": t["input"], "output": t["output"], "thought": t["thought"],
                             "cache_read": t["cache_read"], "cache_write": t["cache_write"],
                             "context_used": t["context_used"], "context_size": t["context_size"]},
                   "cost": cost_json(c)})
        })
        .collect::<Vec<_>>());
    v
}

pub fn summaries(home: &Path, limit: usize) -> Vec<Value> {
    let mut v: Vec<Value> = load(home).iter().map(|(id, r)| summary(id, r)).collect();
    v.sort_by(|a, b| b["started_at"].as_str().cmp(&a["started_at"].as_str()));
    v.truncate(limit);
    v
}

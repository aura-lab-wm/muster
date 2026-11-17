//! Recent sessions, from `launches.jsonl` and `turns.jsonl` (no conversation text lives there),
//! with the first prompt and the turn titles read from the session's transcript when it has one.

use crate::live::{cost_json, group_of_route_id, map_billing};
use aura_core::record::{launches_path, read_jsonl, turns_path};
use aura_core::registry::Registry;
use aura_core::{labels, routes, transcript};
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

/// The folder the Start screen offers: where the most recent session ran, if that folder still
/// exists, else the home folder. Never a folder that is gone.
pub fn default_folder(recs: &BTreeMap<String, Rec>, home: &Path) -> std::path::PathBuf {
    recs.values()
        .filter_map(|r| Some((r.launch["start"].as_str()?, r.launch["cwd"].as_str()?)))
        .max_by_key(|(start, _)| *start)
        .map(|(_, cwd)| std::path::PathBuf::from(cwd))
        .filter(|p| p.is_absolute() && p.is_dir())
        .unwrap_or_else(|| home.to_path_buf())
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

/// The display label of a route for a past session: `Claude Code · Haiku 5.5` for a plan route,
/// `Claude Code · Qwen3.8-27b` for a gateway one. Built from the built-in manifests only (no
/// network), so it never waits on the gateway catalogue.
fn label_of(agent: &str, route: Option<&str>) -> String {
    static REG: std::sync::OnceLock<Option<Registry>> = std::sync::OnceLock::new();
    let reg = REG.get_or_init(|| Registry::builtin().ok()).as_ref();
    let m = reg.and_then(|r| r.get(agent));
    let display = m.map_or_else(|| agent.to_string(), |m| m.display.clone());
    let Some(route) = route else {
        return format!("{display} · default");
    };
    let plan = m.and_then(|m| {
        routes::routes_live(m, &[], &aura_core::paths::aura_home())
            .routes
            .into_iter()
            .find(|r| r.id == route)
    });
    match plan {
        Some(r) => r.label,
        None => format!("{display} · {}", labels::model_name(route)),
    }
}

fn status_label(rec: &Rec) -> String {
    label_of(
        rec.launch["agent"].as_str().unwrap_or(""),
        rec.launch["route"].as_str(),
    )
}

/// When a past session ended: its end row, or, when the process is gone and wrote none (the
/// server was killed, or the machine stopped), the time of the last event in its transcript. A
/// session that is not running is never shown as live.
fn ended_at(home: &Path, id: &str, l: &Value) -> Value {
    if !l["end"].is_null() {
        return l["end"].clone();
    }
    transcript::modified(home, id)
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| json!(crate::util::rfc3339(d.as_secs())))
        .unwrap_or(Value::Null)
}

pub fn summary(reg: &aura_core::registry::Registry, home: &Path, id: &str, rec: &Rec) -> Value {
    let l = &rec.launch;
    let ctx = rec
        .turns
        .iter()
        .rev()
        .find(|t| !t["context_used"].is_null() || !t["context_size"].is_null());
    let label = status_label(rec);
    let first = transcript::first_prompt(home, id);
    json!({
        "id": id, "agent": l["agent"], "build": l["build"], "route": l["route"].as_str().unwrap_or("default"), "label": label,
        "billing": billing_of(l), "status": status_of(l), "needs_you": false,
        "context": ctx.map(|t| {
            let agent = l["agent"].as_str().unwrap_or("");
            let rule = crate::compact::rule(reg, agent, l["build"].as_str().unwrap_or(""));
            let at = crate::compact::compact_at(rule, crate::compact::stored_reported(home, id, agent), t["context_size"].as_u64());
            crate::compact::context_json(t["context_used"].clone(), t["context_size"].clone(), at)
        }),
        "cost": cost_of(rec), "started_at": l["start"], "turns": turn_count(rec.turns.len(), first.is_some()),
        "ended_at": ended_at(home, id, l), "cwd": l["cwd"],
        "title": first.map(|p| clip_title(&p)),
    })
}

/// Turn rows are written when a turn ends, so a turn the agent died in has none. A session with a
/// prompt in its transcript but no turn row ran one turn that never finished: count it.
fn turn_count(rows: usize, prompted: bool) -> usize {
    rows.max(usize::from(prompted))
}

/// The prompts of a session in order, from its transcript: one per turn that a prompt started
/// (a steer sent while a turn runs is part of that turn, not a new one).
fn prompts(home: &Path, id: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut from = 0;
    let mut active = false;
    while let Some(page) = transcript::read(home, id, from, 5000) {
        if page.events.is_empty() {
            break;
        }
        for e in &page.events {
            match e["type"].as_str() {
                Some("user_prompt") if !(active && e["steer"] == json!(true)) => {
                    active = true;
                    out.push(e["text"].as_str().unwrap_or("").to_string());
                }
                Some("turn_end") => active = false,
                _ => {}
            }
        }
        from = page.next;
    }
    out
}

pub fn detail(reg: &aura_core::registry::Registry, home: &Path, id: &str, rec: &Rec) -> Value {
    let titles = prompts(home, id);
    let mut v = summary(reg, home, id, rec);
    let billing = billing_of(&rec.launch);
    v["cwd"] = rec.launch["cwd"].clone();
    v["permission"] = Value::Null;
    v["recorded"] = json!(transcript::exists(home, id));
    v["turns"] = json!(rec
        .turns
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let title = titles.get(i).map(|p| clip_title(p)).unwrap_or_default();
            let c = t["cost_usd"].as_f64().map(|c| {
                if billing == "metered" && t["est"] != json!(true) {
                    (c, 0.0)
                } else {
                    (0.0, c)
                }
            });
            json!({"n": t["turn"], "title": title, "started_at": null, "ended_at": t["ts"],
                   "usage": {"input": t["input"], "output": t["output"], "thought": t["thought"],
                             "cache_read": t["cache_read"], "cache_write": t["cache_write"],
                             "context_used": t["context_used"], "context_size": t["context_size"]},
                   "cost": cost_json(c)})
        })
        .collect::<Vec<_>>());
    v
}

/// One line, at most 120 characters (the text is already masked in the transcript).
pub fn clip_title(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    aura_core::sanitize::clean_trunc(&one, 120)
}

pub fn summaries(reg: &aura_core::registry::Registry, home: &Path, limit: usize) -> Vec<Value> {
    let all = load(home);
    let mut order: Vec<(&String, &Rec)> = all.iter().collect();
    order.sort_by(|a, b| {
        b.1.launch["start"]
            .as_str()
            .cmp(&a.1.launch["start"].as_str())
    });
    order.truncate(limit);
    order
        .into_iter()
        .map(|(id, r)| summary(reg, home, id, r))
        .collect()
}

#[cfg(test)]
mod turn_count_tests {
    #[test]
    fn a_turn_the_agent_died_in_still_counts() {
        assert_eq!(super::turn_count(0, true), 1);
        assert_eq!(super::turn_count(0, false), 0);
        assert_eq!(super::turn_count(3, true), 3);
    }
}

#[cfg(test)]
mod default_folder_tests {
    use super::*;

    fn rec(start: &str, cwd: &str) -> Rec {
        Rec {
            launch: json!({"start": start, "cwd": cwd}),
            turns: vec![],
        }
    }

    #[test]
    fn the_folder_of_the_most_recent_session_if_it_still_exists_else_home() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let home = d.path().join("home");
        let mut m = BTreeMap::new();
        m.insert("1".into(), rec("2026-11-15T10:00:00Z", a.to_str().unwrap()));
        m.insert("2".into(), rec("2026-11-15T11:00:00Z", b.to_str().unwrap()));
        assert_eq!(default_folder(&m, &home), b);
        // the most recent folder is gone: home, never a path that no longer exists
        std::fs::remove_dir(&b).unwrap();
        assert_eq!(default_folder(&m, &home), home);
        // no sessions at all
        assert_eq!(default_folder(&BTreeMap::new(), &home), home);
    }
}

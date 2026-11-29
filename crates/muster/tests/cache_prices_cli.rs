//! `muster cache inspect` and `muster cache simulate` price Google, xAI and OpenAI models from the one
//! table. The sessions are written by hand into a private MUSTER_HOME: the Codex numbers are those of
//! the live turn recorded in crates/muster-drivers/tests/drivers.rs (gpt-6.2-astra, 205,218 input of
//! which 168,960 read from the cache, 36,258 uncached); the Antigravity numbers are agy's live turn
//! (gemini-4-neon-high, 48,925 uncached beside 270,204 read). Their timestamps are made up.

use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;

fn muster(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_muster"));
    c.env("MUSTER_HOME", home);
    c.env("MUSTER_CODEX_RATE_LIMITS", "off");
    c
}

/// One session of one usage row at `t_ms`, as the recorder writes it.
fn session(home: &Path, id: &str, agent: &str, model: &str, t_ms: u64, usage: Value) {
    std::fs::create_dir_all(home.join("sessions").join(id)).unwrap();
    let launch = json!({"session": id, "agent": agent, "build": "standard", "route": "default",
        "billing": "subscription", "cwd": home, "start": "2026-11-28T10:00:00Z"});
    let mut launches = std::fs::read_to_string(home.join("launches.jsonl")).unwrap_or_default();
    launches.push_str(&format!("{launch}\n"));
    std::fs::write(home.join("launches.jsonl"), launches).unwrap();
    let rows = [
        json!({"session": id, "t": t_ms, "seq": 1, "type": "session_started", "agent": agent,
            "build": "standard", "route": null, "model_reported": model,
            "agent_session_id": "sid", "capabilities": null}),
        json!({"session": id, "t": t_ms, "seq": 2, "type": "user_prompt", "text": "go"}),
        {
            let mut u = json!({"session": id, "t": t_ms + 1, "seq": 3, "type": "usage"});
            for (k, v) in usage.as_object().unwrap() {
                u[k] = v.clone();
            }
            u
        },
        json!({"session": id, "t": t_ms + 2, "seq": 4, "type": "turn_end"}),
    ];
    std::fs::write(
        home.join("sessions").join(id).join("events.jsonl"),
        rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
}

fn inspect(home: &Path, id: &str) -> Value {
    let o = muster(home)
        .args(["cache", "inspect", id, "--json"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_slice(&o.stdout).unwrap()
}

#[test]
fn the_inspector_prices_a_codex_and_an_antigravity_session_from_the_table() {
    let home = tempfile::tempdir().unwrap();
    let (nov_30, dec_1) = (1_796_040_000_000u64, 1_796_083_200_000u64);
    session(
        home.path(),
        "c0de0000-0000-4000-8000-000000000001",
        "codex",
        "gpt-6.2-astra",
        nov_30,
        json!({"input": 36_258, "output": 1_830, "cache_read": 168_960, "context_used": 207_048,
            "context_size": 258_400, "source": "stream"}),
    );
    session(
        home.path(),
        "a0000000-0000-4000-8000-000000000002",
        "agy",
        "gemini-4-neon-high",
        nov_30,
        json!({"input": 48_925, "output": 812, "cache_read": 270_204, "context_used": 319_129,
            "context_size": 1_000_000, "source": "stream"}),
    );
    // the same turn of Gemini 4 Carbon on each side of the 2026-12-01 price change
    for (id, t) in [
        ("ca000000-0000-4000-8000-00000000000a", nov_30),
        ("ca000000-0000-4000-8000-00000000000b", dec_1),
    ] {
        session(
            home.path(),
            id,
            "agy",
            "gemini-4-carbon-medium",
            t,
            json!({"input": 48_925, "output": 812, "cache_read": 270_204,
                "context_used": 319_129, "context_size": 1_000_000, "source": "stream"}),
        );
    }

    let codex = inspect(home.path(), "c0de0000-0000-4000-8000-000000000001");
    assert_eq!(codex["summary"]["pricing"]["priced_as"], "gpt-6.2-astra");
    assert_eq!(codex["summary"]["pricing"]["provider"], "openai");
    assert_eq!(codex["summary"]["pricing"]["cache_read_per_mtok"], 0.4);
    // 168,960 read x ($8.00 - $0.40) per MTok
    let saved = codex["summary"]["read_savings_usd"].as_f64().unwrap();
    assert!((saved - 168_960.0 * 7.6 / 1e6).abs() < 1e-6, "{saved}");

    let agy = inspect(home.path(), "a0000000-0000-4000-8000-000000000002");
    assert_eq!(agy["summary"]["pricing"]["priced_as"], "gemini-4-neon");
    let saved = agy["summary"]["read_savings_usd"].as_f64().unwrap();
    assert!((saved - 270_204.0 * 2.85 / 1e6).abs() < 1e-6, "{saved}");

    let nov = inspect(home.path(), "ca000000-0000-4000-8000-00000000000a")["summary"]
        ["read_savings_usd"]
        .as_f64()
        .unwrap();
    let dec = inspect(home.path(), "ca000000-0000-4000-8000-00000000000b")["summary"]
        ["read_savings_usd"]
        .as_f64()
        .unwrap();
    assert!((nov - 270_204.0 * 1.9 / 1e6).abs() < 1e-6, "{nov}");
    assert!((dec - 270_204.0 * 3.8 / 1e6).abs() < 1e-6, "{dec}");
}

#[test]
fn simulate_prices_one_model_of_each_vendor_and_refuses_an_unknown_one() {
    let home = tempfile::tempdir().unwrap();
    for (model, input) in [
        ("gemini-4-neon", "3"),
        ("grok-4.7", "2"),
        ("gpt-6.2-astra", "8"),
    ] {
        let o = muster(home.path())
            .args([
                "cache", "simulate", "--prefix", "50000", "--delta", "-8000", "--model", model,
                "--json",
            ])
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{model}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        let v: Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["priced_as"], model);
        assert_eq!(
            v["input_price_per_m"].as_f64().unwrap().to_string(),
            input.to_string(),
            "{model}"
        );
    }
    let o = muster(home.path())
        .args([
            "cache", "simulate", "--prefix", "1", "--delta", "1", "--model", "glm-5.2",
        ])
        .output()
        .unwrap();
    assert!(!o.status.success());
}

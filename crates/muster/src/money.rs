//! `muster money`: the same document as `GET /api/v1/money`, from the same code path.

use anyhow::{bail, Result};
use serde_json::Value;
use std::process::ExitCode;

fn usd(v: &Value) -> String {
    let n = v.as_f64().unwrap_or(0.0);
    if n == 0.0 {
        "$0".into()
    } else if n < 0.01 {
        format!("${n:.3}")
    } else {
        format!("${n:.2}")
    }
}

fn ago(s: u64) -> String {
    if s < 90 {
        format!("{s} s ago")
    } else if s < 5400 {
        format!("{} min ago", s / 60)
    } else {
        format!("{} h ago", s / 3600)
    }
}

/// A readable summary of a money document (every estimate is marked `~`).
pub fn summary(d: &Value) -> String {
    let mut o = String::new();
    let range = if d["since"] == "7d" {
        "last 7 days"
    } else {
        "today"
    };
    let incomplete = d["charged"]["incomplete"] == true;
    o += &format!(
        "Charged {range}: {}{}   (~API value, not billed: ~{})\n",
        usd(&d["charged"]["total_usd"]),
        if incomplete {
            " or more (incomplete)"
        } else {
            ""
        },
        usd(&d["est"]["api_value_usd"])
    );
    if let Some(n) = d["charged"]["incomplete_note"].as_str() {
        o += &format!("  {n}\n");
    }
    for (title, key) in [
        ("By agent", "agent"),
        ("By provider", "provider"),
        ("By billing", "billing"),
    ] {
        o += &format!("\n{title}\n");
        let rows = d["charged"]["rows"][key]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if rows.is_empty() {
            o += "  nothing charged\n";
        }
        for r in rows {
            let note = r["note"]
                .as_str()
                .map(|n| format!("   ({n})"))
                .unwrap_or_default();
            o += &format!(
                "  {:22} {:>9}{note}\n",
                r["label"].as_str().unwrap_or("?"),
                usd(&r["usd"])
            );
        }
    }
    o += "\nPlan windows\n";
    let ws = d["plan_windows"].as_array().cloned().unwrap_or_default();
    for w in &ws {
        let stale = if w["stale"] == true { "   STALE" } else { "" };
        o += &format!(
            "  {:10} {:22} {:>4.0}% used   read {}{stale}\n",
            w["provider_label"].as_str().unwrap_or("?"),
            w["label"].as_str().unwrap_or("?"),
            w["used_pct"].as_f64().unwrap_or(0.0),
            ago(w["age_s"].as_u64().unwrap_or(0))
        );
    }
    for m in d["plan_windows_missing"].as_array().into_iter().flatten() {
        o += &format!(
            "  {:10} {:22} not reported ({})\n",
            m["provider_label"].as_str().unwrap_or("?"),
            m["label"].as_str().unwrap_or("?"),
            m["reason"].as_str().unwrap_or("")
        );
    }
    if ws.is_empty() {
        o += "  none reported\n";
    }
    o += "\nBalances\n";
    let bs = d["balances"].as_array().cloned().unwrap_or_default();
    for b in &bs {
        let cap = b["cap_usd"]
            .as_f64()
            .map(|c| format!(" of ${c:.2}"))
            .unwrap_or_default();
        let stale = if b["stale"] == true { "   STALE" } else { "" };
        o += &format!(
            "  {:16} {}{cap}   read {}{stale}\n",
            b["label"].as_str().unwrap_or("?"),
            usd(&b["usd"]),
            ago(b["age_s"].as_u64().unwrap_or(0))
        );
    }
    if bs.is_empty() {
        o += &format!("  {}\n", d["balances_note"].as_str().unwrap_or("none"));
    }
    o += "\nLast 7 days (charged; ~API value)\n";
    for day in d["history"]["days"].as_array().into_iter().flatten() {
        o += &format!(
            "  {}  {:>9}   ~{}{}\n",
            day["day"].as_str().unwrap_or("?"),
            usd(&day["charged_usd"]),
            usd(&day["api_value_usd"]),
            if day["incomplete"] == true {
                "   incomplete"
            } else {
                ""
            }
        );
    }
    o += "\nSources\n";
    for s in d["source_details"].as_array().into_iter().flatten() {
        o += &format!(
            "  {:38} {:12} {:9} {}\n",
            s["name"].as_str().unwrap_or("?"),
            s["gives"].as_str().unwrap_or(""),
            if s["used"] == true {
                "used"
            } else {
                "not used"
            },
            s["why"].as_str().unwrap_or("")
        );
    }
    o
}

pub fn money(since: &str, json: bool) -> Result<ExitCode> {
    if since != "today" && since != "7d" {
        bail!("--since must be today or 7d");
    }
    let doc = muster_server::money_report(&muster_core::paths::muster_home(), since)
        .map_err(|e| anyhow::anyhow!(e))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&doc)?);
    } else {
        print!("{}", summary(&doc));
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_summary_names_outside_muster_and_marks_estimates() {
        let d = json!({"since": "today",
            "charged": {"total_usd": 1.75, "rows": {
                "agent": [{"label": "Outside Muster", "usd": 1.5, "note": "agent-patcher meter ledger"}, {"label": "claude", "usd": 0.25}],
                "provider": [{"label": "NEAR AI", "usd": 1.75}], "billing": [{"label": "Metered", "usd": 1.75}]}},
            "est": {"api_value_usd": 0.03}, "plan_windows": [], "plan_windows_missing": [],
            "balances": [], "balances_note": "No provider balance is available", "history": {"days": []}, "source_details": []});
        let s = summary(&d);
        assert!(s.contains("Outside Muster") && s.contains("agent-patcher meter ledger"));
        assert!(s.contains("~$0.030") || s.contains("~$0.03"));
        assert!(s.contains("No provider balance is available"));
        assert!(!s.contains("ncomplete"), "{s}");
    }

    #[test]
    fn an_incomplete_total_and_its_days_are_marked() {
        let note = "Incomplete: the meter's ledger was read only from 2026-11-14T12:00 (local). Spend outside Muster before then is not known, so this total may be low.";
        let d = json!({"since": "7d",
            "charged": {"total_usd": 10.5, "incomplete": true, "incomplete_note": note, "rows": {}},
            "est": {"api_value_usd": 0.0}, "plan_windows": [], "balances": [],
            "history": {"days": [
                {"day": "2026-11-14", "charged_usd": 10.0, "api_value_usd": 0.0, "incomplete": true},
                {"day": "2026-11-15", "charged_usd": 0.5, "api_value_usd": 0.0, "incomplete": false}]},
            "source_details": []});
        let s = summary(&d);
        assert!(
            s.contains("Charged last 7 days: $10.50 or more (incomplete)"),
            "{s}"
        );
        assert!(s.contains(note), "{s}");
        assert!(
            s.contains("2026-11-14     $10.00   ~$0   incomplete"),
            "{s}"
        );
        assert!(
            !s.contains("2026-11-15      $0.50   ~$0   incomplete"),
            "{s}"
        );
    }
}

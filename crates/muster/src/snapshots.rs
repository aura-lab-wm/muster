//! `muster snapshots prune`: delete the snapshot refs (`refs/muster/<session>/...`) of sessions that
//! are over, in the repository of `--cwd`. What counts as over is `muster_core::prune`'s rule; this
//! file reads what this Muster home knows of each session and does the deleting.

use anyhow::{bail, Result};
use muster_core::prune::{self, Known};
use muster_core::record::{launches_path, read_jsonl};
use muster_core::{clock, paths, snapshot, transcript};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// What this Muster home knows of session `id`: its end, else whether its process still holds it.
fn known(home: &Path, launches: &BTreeMap<String, Value>, id: &str) -> Known {
    let lock = transcript::live_state(home, id);
    if lock == Some(true) {
        return Known::Live("open: its process still holds it");
    }
    let Some(l) = launches.get(id) else {
        return Known::Unknown;
    };
    if let Some(t) = l["end"].as_str().and_then(clock::parse_rfc3339) {
        return Known::Ended(t);
    }
    if lock == Some(false) {
        // its process is gone and wrote no end: over since its last event (or its start)
        let last = transcript::modified(home, id)
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .or_else(|| l["start"].as_str().and_then(clock::parse_rfc3339));
        if let Some(t) = last {
            return Known::Ended(t);
        }
    }
    Known::Live("not closed: it has no recorded end, and nothing says its process stopped")
}

/// The one session with snapshot refs here whose id is `q` or starts with it.
fn resolve(q: &str, refs: &[snapshot::SnapRef]) -> Result<String> {
    let mut ids: Vec<&str> = refs.iter().map(|r| r.session.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.contains(&q) {
        return Ok(q.to_string());
    }
    let hits: Vec<&str> = ids
        .into_iter()
        .filter(|i| !q.is_empty() && i.starts_with(q))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one.to_string()),
        [] => bail!("no session `{q}` has snapshot refs in this repository"),
        many => bail!(
            "`{q}` matches {} sessions with snapshot refs; give more of the id",
            many.len()
        ),
    }
}

/// The work of `muster snapshots prune`, with the Muster home and the clock given.
pub fn prune_in(
    home: &Path,
    cwd: &Path,
    older_than_days: u64,
    session: Option<&str>,
    dry_run: bool,
    now: u64,
) -> Result<Value> {
    if !snapshot::in_work_tree(cwd) {
        bail!("{} is not inside a git work tree", cwd.display());
    }
    let mut launches = BTreeMap::new();
    for r in read_jsonl(&launches_path(home)) {
        if let Some(s) = r["session"].as_str() {
            launches.insert(s.to_string(), r);
        }
    }
    let refs = snapshot::list(cwd, None)?;
    let only = session.map(|q| resolve(q, &refs)).transpose()?;
    let plan = prune::plan(
        refs,
        &|id| known(home, &launches, id),
        older_than_days.saturating_mul(86_400),
        now,
        only.as_deref(),
    );
    let mut failed = Vec::new();
    if !dry_run {
        for r in &plan.delete {
            if let Err(e) = snapshot::delete(cwd, r) {
                failed.push(json!({"ref": r.ref_name, "error": format!("{e:#}")}));
            }
        }
    }
    Ok(json!({
        "dry_run": dry_run, "older_than_days": older_than_days, "refs": plan.delete.len(),
        "pruned": plan.pruned, "kept": plan.kept, "failed": failed,
    }))
}

/// `muster snapshots prune [--older-than <days>] [--session <id>] [--dry-run] [--cwd <dir>]`
pub fn prune(
    older_than_days: u64,
    session: Option<String>,
    dry_run: bool,
    cwd: Option<PathBuf>,
    json_out: bool,
) -> Result<ExitCode> {
    let cwd = match cwd {
        Some(c) => c,
        None => std::env::current_dir()?,
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let v = prune_in(
        &paths::muster_home(),
        &cwd,
        older_than_days,
        session.as_deref(),
        dry_run,
        now,
    )?;
    let failed = v["failed"].as_array().cloned().unwrap_or_default();
    if json_out {
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        let pruned = v["pruned"].as_array().cloned().unwrap_or_default();
        println!(
            "{} {} snapshot ref(s) of {} session(s) that ended at least {older_than_days} day(s) ago",
            if dry_run { "would delete" } else { "deleted" },
            v["refs"],
            pruned.len()
        );
        for p in &pruned {
            let days = now.saturating_sub(p["ended"].as_u64().unwrap_or(now)) / 86_400;
            println!(
                "  {}  ended {days} day(s) ago  {} ref(s)",
                p["session"].as_str().unwrap_or(""),
                p["refs"].as_array().map_or(0, Vec::len)
            );
        }
        let kept = v["kept"].as_array().cloned().unwrap_or_default();
        if !kept.is_empty() {
            println!("kept the refs of {} session(s):", kept.len());
            for k in &kept {
                println!(
                    "  {}  {} ref(s): {}",
                    k["session"].as_str().unwrap_or(""),
                    k["refs"],
                    k["why"].as_str().unwrap_or("")
                );
            }
        }
        for f in &failed {
            eprintln!(
                "could not delete {}: {}",
                f["ref"].as_str().unwrap_or(""),
                f["error"].as_str().unwrap_or("")
            );
        }
        if !dry_run && v["refs"].as_u64().unwrap_or(0) > 0 {
            println!("Git removes their objects at its next garbage collection (`git gc`).");
        }
    }
    Ok(if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use muster_core::record::append_jsonl;

    fn git(dir: &Path, args: &[&str]) {
        let o = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?}");
    }

    // one per kind of session, as `transcript::is_session_id` wants them
    const OLD: &str = "aa000000-0000-4000-8000-000000000001";
    const RECENT: &str = "ab000000-0000-4000-8000-000000000002";
    const LIVE: &str = "b0000000-0000-4000-8000-000000000003";
    const CRASHED: &str = "c0000000-0000-4000-8000-000000000004";
    const STRANGER: &str = "d0000000-0000-4000-8000-000000000005";
    const LEGACY: &str = "e0000000-0000-4000-8000-000000000006";

    fn labels(repo: &Path, s: &str) -> Vec<String> {
        snapshot::list(repo, Some(s))
            .unwrap()
            .into_iter()
            .map(|r| r.label)
            .collect()
    }

    #[test]
    fn prune_deletes_only_closed_sessions_older_than_the_threshold() {
        let repo = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let (r, h) = (repo.path(), home.path());
        git(r, &["init", "-q", "-b", "main"]);
        std::fs::write(r.join("a.txt"), "one\n").unwrap();
        for s in [OLD, RECENT, LIVE, CRASHED, STRANGER, LEGACY] {
            snapshot::snapshot(r, s, "1").unwrap();
            snapshot::snapshot(r, s, "1-end").unwrap();
        }
        let row = |s: &str, start: &str, end: Option<&str>| {
            append_jsonl(
                &launches_path(h),
                &json!({"phase": "start", "session": s, "start": start, "end": null}),
            )
            .unwrap();
            if let Some(end) = end {
                append_jsonl(
                    &launches_path(h),
                    &json!({"phase": "end", "session": s, "start": start, "end": end}),
                )
                .unwrap();
            }
        };
        row(OLD, "2026-10-01T09:00:00Z", Some("2026-10-01T10:00:00Z"));
        row(RECENT, "2026-11-26T09:00:00Z", Some("2026-11-26T10:00:00Z"));
        // open in a server: its process holds its lock, even though it started long ago
        row(LIVE, "2026-10-01T09:00:00Z", None);
        let live = transcript::hold_live(h, LIVE).unwrap();
        // its process died without an end row: its lock is free
        row(CRASHED, "2026-10-01T09:00:00Z", None);
        drop(transcript::hold_live(h, CRASHED).unwrap());
        // an older Muster: no end row and no lock to ask
        row(LEGACY, "2026-10-01T09:00:00Z", None);
        let now = clock::parse_rfc3339("2026-11-28T00:00:00Z").unwrap();

        // a dry run deletes nothing and says what would go
        let v = prune_in(h, r, 30, None, true, now).unwrap();
        let named = |v: &Value, k: &str| -> Vec<String> {
            v[k].as_array()
                .unwrap()
                .iter()
                .map(|x| x["session"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(named(&v, "pruned"), [OLD, CRASHED]);
        assert_eq!(named(&v, "kept"), [RECENT, LIVE, STRANGER, LEGACY]);
        assert_eq!(labels(r, OLD), ["1", "1-end"]);

        // one session alone, by a prefix of its id: within the threshold, so kept
        let v = prune_in(h, r, 30, Some("ab"), false, now).unwrap();
        assert_eq!(v["refs"], 0);
        assert_eq!(v["kept"][0]["session"], RECENT);
        assert_eq!(labels(r, RECENT).len(), 2);
        let e = prune_in(h, r, 30, Some("a"), false, now).unwrap_err();
        assert!(e.to_string().contains("matches 2 sessions"), "{e}");

        let v = prune_in(h, r, 30, None, false, now).unwrap();
        assert_eq!(v["refs"], 4);
        assert!(v["failed"].as_array().unwrap().is_empty());
        assert!(labels(r, OLD).is_empty() && labels(r, CRASHED).is_empty());
        for s in [RECENT, LIVE, STRANGER, LEGACY] {
            assert_eq!(labels(r, s), ["1", "1-end"], "{s} is untouched");
        }
        // a live session is never pruned, however old the threshold makes it look
        let v = prune_in(h, r, 0, Some(LIVE), false, now).unwrap();
        assert_eq!(v["refs"], 0);
        assert_eq!(labels(r, LIVE).len(), 2);
        drop(live);
        // (a child another test forks, before its exec, can hold a copy for a moment)
        for _ in 0..300 {
            if transcript::live_state(h, LIVE) == Some(false) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // once its process lets go it is over, since its start (it wrote no transcript)
        let v = prune_in(h, r, 0, Some(LIVE), false, now).unwrap();
        assert_eq!(v["refs"], 2);
    }

    #[test]
    fn prune_needs_a_work_tree() {
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let e = prune_in(home.path(), dir.path(), 30, None, true, 0)
            .unwrap_err()
            .to_string();
        assert!(e.contains("not inside a git work tree"), "{e}");
    }
}

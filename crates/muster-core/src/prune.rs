//! `muster snapshots prune`: which snapshot refs (`refs/muster/<session>/...`) may go. All of a
//! session's, once the session is over and ended at least a given time ago. A session is over when
//! its launch record has an end, or when it wrote none but its process is gone (its live lock is
//! free, see [`crate::transcript::live_state`]). A session whose process still holds it, one with
//! no end and no lock to ask (an older Muster ran it), and one this Muster home has no record of are
//! never touched.

use crate::snapshot::SnapRef;
use serde::Serialize;
use std::collections::BTreeMap;

/// What is known of a session whose snapshot refs are in the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Known {
    /// Over since this time (seconds since the epoch).
    Ended(u64),
    /// Running, or not known to have stopped: why it is kept.
    Live(&'static str),
    /// Not in this Muster home's records (another home's session, or a deleted record).
    Unknown,
}

/// A session whose refs go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pruned {
    pub session: String,
    /// When it ended (seconds since the epoch).
    pub ended: u64,
    pub refs: Vec<String>,
}

/// A session whose refs stay, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Kept {
    pub session: String,
    pub refs: usize,
    pub why: String,
}

#[derive(Debug, Default)]
pub struct Plan {
    /// The refs to delete.
    pub delete: Vec<SnapRef>,
    pub pruned: Vec<Pruned>,
    pub kept: Vec<Kept>,
}

fn ago(s: u64) -> String {
    let (n, unit) = match s {
        86_400.. => (s / 86_400, "day"),
        3_600.. => (s / 3_600, "hour"),
        _ => (s / 60, "minute"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// Which of `refs` go: every ref of a session that is over and ended at least `older_than` seconds
/// before `now`. `only`: that session alone.
pub fn plan(
    refs: Vec<SnapRef>,
    known: &dyn Fn(&str) -> Known,
    older_than: u64,
    now: u64,
    only: Option<&str>,
) -> Plan {
    let mut by: BTreeMap<String, Vec<SnapRef>> = BTreeMap::new();
    for r in refs {
        if only.is_none_or(|o| r.session == o) {
            by.entry(r.session.clone()).or_default().push(r);
        }
    }
    let mut plan = Plan::default();
    for (session, refs) in by {
        let why = match known(&session) {
            Known::Ended(t) if now.saturating_sub(t) >= older_than => {
                plan.pruned.push(Pruned {
                    session,
                    ended: t,
                    refs: refs.iter().map(|r| r.ref_name.clone()).collect(),
                });
                plan.delete.extend(refs);
                continue;
            }
            Known::Ended(t) => format!("ended {} ago", ago(now.saturating_sub(t))),
            Known::Live(why) => why.to_string(),
            Known::Unknown => {
                "not in this Muster home's session records (another home's?)".to_string()
            }
        };
        plan.kept.push(Kept {
            session,
            refs: refs.len(),
            why,
        });
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str, label: &str) -> SnapRef {
        SnapRef {
            session: s.into(),
            label: label.into(),
            ref_name: format!("refs/muster/{s}/{label}"),
            commit: "c".into(),
            tree: "t".into(),
        }
    }

    const DAY: u64 = 86_400;
    const NOW: u64 = 1_000 * DAY;

    fn known(s: &str) -> Known {
        match s {
            "old" => Known::Ended(NOW - 40 * DAY),
            "recent" => Known::Ended(NOW - 2 * DAY),
            "live" => Known::Live("open: its process still holds it"),
            _ => Known::Unknown,
        }
    }

    fn refs() -> Vec<SnapRef> {
        ["old", "recent", "live", "stranger"]
            .iter()
            .flat_map(|s| [r(s, "1"), r(s, "1-end")])
            .collect()
    }

    #[test]
    fn only_the_refs_of_sessions_over_for_long_enough_go() {
        let p = plan(refs(), &known, 30 * DAY, NOW, None);
        let gone: Vec<&str> = p.delete.iter().map(|r| r.ref_name.as_str()).collect();
        assert_eq!(gone, ["refs/muster/old/1", "refs/muster/old/1-end"]);
        assert_eq!(p.pruned.len(), 1);
        assert_eq!(p.pruned[0].ended, NOW - 40 * DAY);
        let kept: Vec<(&str, &str)> = p
            .kept
            .iter()
            .map(|k| (k.session.as_str(), k.why.as_str()))
            .collect();
        assert_eq!(
            kept,
            [
                ("live", "open: its process still holds it"),
                ("recent", "ended 2 days ago"),
                (
                    "stranger",
                    "not in this Muster home's session records (another home's?)"
                ),
            ]
        );
        // a shorter threshold takes the recent one too, never the live one or the stranger
        let p = plan(refs(), &known, DAY, NOW, None);
        assert_eq!(p.pruned.len(), 2);
        assert!(p
            .delete
            .iter()
            .all(|r| r.session == "old" || r.session == "recent"));
    }

    #[test]
    fn one_session_alone() {
        let p = plan(refs(), &known, 0, NOW, Some("live"));
        assert!(p.delete.is_empty());
        assert_eq!(p.kept.len(), 1);
        let p = plan(refs(), &known, 0, NOW, Some("recent"));
        assert_eq!(p.delete.len(), 2);
        assert!(p.kept.is_empty());
    }
}

//! `muster run` / `muster chat` show the live token line while the model writes (a redrawn line on a
//! terminal, plain lines otherwise) and a summary per turn that ends at the agent's own count.
//! `MUSTER_LIVE=tty` forces the terminal rendering onto a pipe so it can be checked here.

use std::path::Path;
use std::process::Command;

fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

fn repo(p: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(p)
        .to_string_lossy()
        .into_owned()
}

fn run(
    home: &Path,
    script: &str,
    mode: &str,
    live: Option<&str>,
    json: bool,
) -> std::process::Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_muster"));
    c.env("MUSTER_HOME", home)
        .env("MUSTER_CODEX_RATE_LIMITS", "off");
    match live {
        Some(v) => c.env("MUSTER_LIVE", v),
        None => c.env_remove("MUSTER_LIVE"),
    };
    c.args(["run", "claude", "--prompt", "count", "--cwd"])
        .arg(home);
    if json {
        c.arg("--json");
    }
    c.args([
        "--test-argv",
        &serde_json::json!([python(), repo(script), mode]).to_string(),
    ]);
    c.output().unwrap()
}

#[test]
fn every_run_ends_with_a_turn_summary_at_the_agent_s_own_count() {
    let home = tempfile::tempdir().unwrap();
    // the fake claude's two calls report 40 and 9 output tokens (12 thinking); its result says 49
    let o = run(
        home.path(),
        "tests/fixtures/agent_claude.py",
        "turn",
        None,
        true,
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let err = String::from_utf8_lossy(&o.stderr);
    let line = err
        .lines()
        .find(|l| l.starts_with("muster: turn 1 done"))
        .unwrap_or_else(|| panic!("no turn summary in {err}"));
    assert!(
        line.contains("↓ 49 tokens") && line.contains("12 thinking"),
        "{line}"
    );
    assert!(
        !line.contains('≈'),
        "the agent reported: no estimate left: {line}"
    );
    // stdout stays pure JSON lines
    for l in String::from_utf8_lossy(&o.stdout).lines() {
        serde_json::from_str::<serde_json::Value>(l).unwrap_or_else(|e| panic!("{l:?}: {e}"));
    }
}

#[test]
fn on_a_terminal_the_line_counts_while_the_model_writes_then_clears() {
    let home = tempfile::tempdir().unwrap();
    let o = run(
        home.path(),
        "web/e2e/tokens-agent.py",
        "claude-haiku-5-5",
        Some("tty"),
        false,
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let err = String::from_utf8_lossy(&o.stderr);
    // each redraw erases the line first; collect what each one showed
    let draws: Vec<&str> = err
        .split("\r\x1b[2K")
        .filter(|d| d.contains(" tokens") && !d.starts_with("muster:"))
        .collect();
    let estimates: Vec<&str> = draws
        .iter()
        .filter(|d| d.contains("↓ ≈"))
        .copied()
        .collect();
    assert!(
        estimates.len() >= 5,
        "the count moves while the model writes: {draws:?}"
    );
    assert!(draws.iter().any(|d| d.contains("Writing")), "{draws:?}");
    assert!(
        draws.iter().any(|d| d.contains("ctrl+c to stop")),
        "{draws:?}"
    );
    let summary = err
        .lines()
        .flat_map(|l| l.split("\r\x1b[2K"))
        .find(|l| l.starts_with("muster: turn 1 done"))
        .unwrap_or_else(|| panic!("no summary in {err:?}"));
    assert!(summary.contains("↓ 241 tokens"), "{summary}");
    // the reply text reaches stdout whole and in order (rows wrapped where the terminal would)
    let out = String::from_utf8_lossy(&o.stdout).replace('\n', "");
    let want: String = (1..=60)
        .map(|i| {
            if i < 60 {
                format!("{i}, ")
            } else {
                "60.".into()
            }
        })
        .collect();
    assert_eq!(out, want);
}

#[test]
fn off_a_terminal_progress_is_plain_lines_without_escapes() {
    let home = tempfile::tempdir().unwrap();
    let o = run(
        home.path(),
        "web/e2e/tokens-agent.py",
        "claude-haiku-5-5",
        None,
        false,
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!err.contains('\x1b'), "no escape codes on a pipe: {err:?}");
    assert!(
        err.lines()
            .any(|l| l.starts_with("muster: live ") && l.contains(" tokens")),
        "{err}"
    );
    assert!(
        err.lines().any(|l| l.starts_with("muster: turn 1 done")),
        "{err}"
    );
}

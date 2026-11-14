//! Launch guards. DSH's shipped ACP profile is reported to default to the banned family, so
//! aura refuses to start DSH while its ACP profile is missing or its composed config names a
//! banned route as the default.

use crate::{denylist, paths, proc};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Guard {
    pub profile_present: bool,
    pub composed: bool,
    /// Line numbers (1-based) of the composed config that set a model key to a banned route.
    pub banned_default_lines: Vec<usize>,
    pub reasons: Vec<String>,
}

impl Guard {
    pub fn ok(&self) -> bool {
        self.reasons.is_empty()
    }
    pub fn to_json(&self) -> Value {
        json!({
            "state": if self.ok() { "ok" } else { "blocked" },
            "acp_profile_present": self.profile_present,
            "composed_config_read": self.composed,
            "banned_default_lines": self.banned_default_lines,
            "reasons": self.reasons,
        })
    }
}

/// `$DSH_HOME`, else `~/.dsh`.
pub fn dsh_home() -> PathBuf {
    match std::env::var_os("DSH_HOME") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => paths::home().join(".dsh"),
    }
}

const MODEL_KEYS: [&str; 6] = [
    "model",
    "defaultmodel",
    "default_model",
    "modelid",
    "model_id",
    "defaultmodelid",
];

/// Line numbers whose key is a model key and whose value is banned. Package names
/// (`name: '@scope/pkg'`) are not model settings and are not looked at.
pub fn banned_default_lines(composed: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    for (i, line) in composed.lines().enumerate() {
        let t = line.trim_start().trim_start_matches("- ").trim_start();
        let Some((key, value)) = t.split_once(':') else {
            continue;
        };
        let key = key
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .to_ascii_lowercase();
        if MODEL_KEYS.contains(&key.as_str()) && denylist::is_banned(value) {
            hits.push(i + 1);
        }
    }
    hits
}

/// Compose DSH's ACP profile read-only and check it.
///
/// When the user's `profiles/acp` is missing, `dsh` would create it on first use, so the shipped
/// config is composed in a throwaway `DSH_HOME` and nothing under the real home changes.
/// The composed text is scanned and dropped: it is never printed or saved.
pub fn dsh_acp_guard(dsh: &Path, home: &Path) -> Guard {
    let profile_present = home.join("profiles").join("acp").is_dir();
    let mut reasons = Vec::new();
    if !profile_present {
        reasons.push(
            "the acp profile is missing (dsh would create it from its shipped template)"
                .to_string(),
        );
    }
    let scratch: Option<PathBuf>;
    let use_home: PathBuf = if profile_present {
        scratch = None;
        home.to_path_buf()
    } else {
        let d = std::env::temp_dir().join(format!(
            "aura-dsh-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        if crate::fsx::create_private_dir_all(&d).is_err() {
            reasons.push(
                "cannot create a scratch directory to compose the shipped acp config".to_string(),
            );
            return Guard {
                profile_present,
                composed: false,
                banned_default_lines: vec![],
                reasons,
            };
        }
        scratch = Some(d.clone());
        d
    };
    let argv = vec![
        dsh.to_string_lossy().into_owned(),
        "--profile".into(),
        "acp".into(),
        "--dump-config".into(),
    ];
    let out = {
        let mut c = proc::command(&argv);
        c.env("DSH_HOME", &use_home);
        run_cmd(c, Duration::from_secs(30))
    };
    if let Some(d) = scratch {
        let _ = std::fs::remove_dir_all(d);
    }
    let (composed, lines) = match out {
        Some(o) if o.success() => (true, banned_default_lines(&o.stdout_text())),
        _ => {
            reasons
                .push("cannot compose the acp profile config (refusing, fail closed)".to_string());
            (false, vec![])
        }
    };
    if !lines.is_empty() {
        reasons.push(format!(
            "the composed acp config names a {} as a default model ({} line(s))",
            denylist::BANNED_PLACEHOLDER,
            lines.len()
        ));
    }
    Guard {
        profile_present,
        composed,
        banned_default_lines: lines,
        reasons,
    }
}

fn run_cmd(mut c: std::process::Command, timeout: Duration) -> Option<proc::Output> {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::Instant;
    let start = Instant::now();
    let mut child = proc::spawn(
        c.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    )
    .ok()?;
    let pid = child.id();
    let mut stdout = child.stdout.take()?;
    let h = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = (&mut stdout)
            .take(proc::MAX_CAPTURE as u64)
            .read_to_end(&mut v);
        v
    });
    let mut timed_out = false;
    let status = loop {
        match child.try_wait().ok()? {
            Some(s) => break s,
            None if start.elapsed() >= timeout => {
                timed_out = true;
                proc::kill_group(pid);
                break child.wait().ok()?;
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    proc::kill_group(pid);
    Some(proc::Output {
        code: status.code(),
        signal: None,
        stdout: h.join().unwrap_or_default(),
        stderr: vec![],
        timed_out,
        elapsed: start.elapsed(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b() -> &'static str {
        denylist::BANNED_FAMILY
    }

    #[test]
    fn finds_banned_model_defaults_but_not_package_names() {
        let cfg = format!(
            "- id: a\n  name: '@{b}-ai/dsh-base'\n- id: agent-default-model\n  config:\n    model: {b}-flash\n- id: x\n  config:\n    apiKeyEnv: {u}_API_KEY\n    model: qwen3\n",
            b = b(),
            u = b().to_uppercase()
        );
        assert_eq!(banned_default_lines(&cfg), vec![5]);
    }

    #[test]
    fn a_clean_config_has_no_hits() {
        assert!(banned_default_lines("- id: a\n  config:\n    model: qwen3.8-27b\n").is_empty());
    }

    /// A fake `dsh` that prints `lines` and exits with `exit`: a `/bin/sh` script on Unix, a
    /// `.cmd` batch file on Windows (lines must hold no shell metacharacters or quotes).
    fn fake_dsh(dir: &Path, lines: &[&str], exit: i32) -> PathBuf {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.join("dsh");
            let quoted: Vec<String> = lines.iter().map(|l| format!("'{l}'")).collect();
            let print = if lines.is_empty() {
                String::new()
            } else {
                format!("printf '%s\\n' {}\n", quoted.join(" "))
            };
            std::fs::write(&p, format!("#!/bin/sh\n{print}exit {exit}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        }
        #[cfg(windows)]
        {
            let p = dir.join("dsh.cmd");
            let mut t = String::from("@echo off\r\n");
            for l in lines {
                t.push_str(&format!("echo {l}\r\n"));
            }
            t.push_str(&format!("exit /b {exit}\r\n"));
            std::fs::write(&p, t).unwrap();
            p
        }
    }

    #[test]
    fn missing_acp_profile_blocks_even_when_the_shipped_config_is_clean() {
        let d = tempfile::tempdir().unwrap();
        let dsh = fake_dsh(d.path(), &["- id: a", "  config:", "    model: qwen3"], 0);
        let home = d.path().join("home");
        std::fs::create_dir_all(home.join("profiles")).unwrap();
        let g = dsh_acp_guard(&dsh, &home);
        assert!(!g.ok() && !g.profile_present && g.composed && g.banned_default_lines.is_empty());
        assert!(
            !home.join("profiles").join("acp").exists(),
            "must not create the profile"
        );
    }

    #[test]
    fn banned_default_blocks_and_is_never_named() {
        let d = tempfile::tempdir().unwrap();
        let banned = format!("    model: {}-v4", b());
        let dsh = fake_dsh(d.path(), &["- id: m", "  config:", &banned], 0);
        let home = d.path().join("home");
        std::fs::create_dir_all(home.join("profiles/acp")).unwrap();
        let g = dsh_acp_guard(&dsh, &home);
        assert!(!g.ok() && g.profile_present && g.banned_default_lines == vec![3]);
        let j = g.to_json().to_string();
        assert!(!denylist::is_banned(&j), "{j}");
        assert!(j.contains("banned route"));
    }

    #[test]
    fn clean_profile_present_passes() {
        let d = tempfile::tempdir().unwrap();
        let dsh = fake_dsh(d.path(), &["    model: qwen3"], 0);
        let home = d.path().join("home");
        std::fs::create_dir_all(home.join("profiles/acp")).unwrap();
        assert!(dsh_acp_guard(&dsh, &home).ok());
    }

    #[test]
    fn compose_failure_fails_closed() {
        let d = tempfile::tempdir().unwrap();
        let dsh = fake_dsh(d.path(), &[], 3);
        let home = d.path().join("home");
        std::fs::create_dir_all(home.join("profiles/acp")).unwrap();
        let g = dsh_acp_guard(&dsh, &home);
        assert!(!g.ok() && !g.composed);
    }
}

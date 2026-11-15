//! Pinning DSH to one model. DSH composes its config from layered plugin patches, and its shipped
//! ACP profile carries more than the main model: alternative LLM adapters, a model-backed web
//! search and an account plugin, each able to call a model with credentials saved on the machine.
//! aura's per-session overlay therefore (1) names the picked gateway route as the only model and
//! (2) switches off every other model caller found in the composed config, and the launch
//! verifies the composed result with [`leaks`] before anything starts.
//!
//! The text handled here is DSH's `--dump-config` output (a YAML list of entries). It is scanned
//! line by line, never printed: the family names inside it reach no message, only
//! [`denylist::BANNED_PLACEHOLDER`] does.

use crate::{denylist, paths};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The one provider the overlay defines.
pub const PROVIDER: &str = "rocco-gateway";

/// Words that make a plugin a model (or search) caller when they appear in a banned-family
/// plugin's id or package name. Plugins of that family that only log or inventory are left alone.
const CALLER_WORDS: [&str; 5] = ["llm", "web", "account", "search", "api"];

/// Adapters that may stay enabled (the gateway adapter the overlay configures, and the retry layer
/// that wraps it without calling anything itself).
const ALLOWED_LLM: [&str; 3] = ["llm", "llm-pi-ai", "llm-retry"];

#[derive(Debug, Clone, Default)]
struct Entry {
    id: String,
    name: String,
    disabled: bool,
    /// `(key, value)` of every line in the entry, in order, indentation dropped.
    kv: Vec<(String, String, usize)>,
}

fn unquote(s: &str) -> &str {
    s.trim().trim_matches(|c| c == '"' || c == '\'')
}

fn entries(text: &str) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let t = line.trim_start();
        if indent == 0 && t.starts_with("- id:") {
            out.push(Entry {
                id: unquote(&t["- id:".len()..]).to_string(),
                ..Entry::default()
            });
            continue;
        }
        let Some(e) = out.last_mut() else { continue };
        let t = t.trim_start_matches("- ").trim_start();
        let Some((k, v)) = t.split_once(':') else {
            continue;
        };
        let (k, v) = (unquote(k).to_string(), v.trim().to_string());
        if indent == 2 && k == "name" {
            e.name = unquote(&v).to_string();
        }
        if indent == 2 && k == "disabled" {
            // Only a literal `true` is off; an expression may evaluate either way.
            e.disabled = v == "true";
        }
        e.kv.push((k, v, indent));
    }
    out
}

/// A package name without its `@scope/`.
fn base_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

fn is_caller(e: &Entry) -> bool {
    let hay = format!("{} {}", e.id, base_name(&e.name)).to_ascii_lowercase();
    let banned = denylist::is_banned(&e.id) || denylist::is_banned(base_name(&e.name));
    (banned && CALLER_WORDS.iter().any(|w| hay.contains(w)))
        || (e.id.starts_with("llm") && !ALLOWED_LLM.contains(&e.id.as_str()))
}

fn is_model_key(k: &str) -> bool {
    matches!(
        k.to_ascii_lowercase().as_str(),
        "model" | "defaultmodel" | "default_model" | "modelid" | "model_id" | "defaultmodelid"
    )
}

fn is_null(v: &str) -> bool {
    matches!(v.trim(), "" | "null" | "~")
}

/// Model-selecting values that are not the pinned route (provider keys are checked on the entries
/// that select a provider for the main model).
fn bad_values(e: &Entry, route: &str) -> Vec<String> {
    let mut v = Vec::new();
    for (k, val, _) in &e.kv {
        let val = unquote(val);
        let lk = k.to_ascii_lowercase();
        let bad = if is_model_key(&lk) {
            !is_null(val) && val != route
        } else if lk == "provider" && matches!(e.id.as_str(), "agent-default-model" | "acp") {
            val != PROVIDER
        } else if lk == "searchprovider" {
            !is_null(val)
        } else {
            false
        };
        if bad {
            v.push(format!(
                "{}.{} = {}",
                denylist::redact(&e.id),
                k,
                denylist::redact(val)
            ));
        }
    }
    v
}

/// Every way the composed config can still reach a model other than the picked route: an enabled
/// model caller, a model or provider field that is not the route on the gateway, a search provider.
/// Empty means pinned. Descriptions never contain the denylisted family.
pub fn leaks(composed: &str, route: &str) -> Vec<String> {
    let mut out = Vec::new();
    let es = entries(composed);
    let mut saw_route = false;
    for e in es.iter().filter(|e| !e.disabled) {
        if is_caller(e) {
            out.push(format!(
                "{} is an enabled model caller",
                denylist::redact(&e.id)
            ));
        }
        out.extend(bad_values(e, route));
        if matches!(e.id.as_str(), "agent-default-model" | "acp")
            && e.kv
                .iter()
                .any(|(k, v, _)| is_model_key(k) && unquote(v) == route)
        {
            saw_route = true;
        }
    }
    if !saw_route {
        out.push("the picked route is not the default model".to_string());
    }
    out
}

/// The overlay entries (YAML) that switch the base config's other model callers off. `base` is
/// the composed config before the overlay. A caller whose config is a flat list of scalars keeps
/// its other settings with the model or search fields nulled; anything else is disabled.
pub fn disable_patches(base: &str, route: &str) -> String {
    let mut out = String::new();
    for e in entries(base).iter().filter(|e| !e.disabled) {
        if is_caller(e) {
            out.push_str(&format!("- id: {}\n  disabled: true\n", e.id));
            continue;
        }
        if bad_values(e, route).is_empty() || matches!(e.id.as_str(), "agent-default-model" | "acp")
        {
            continue;
        }
        // Flat config: `config:` at indent 2, scalar `key: value` lines at indent 4.
        let cfg: Vec<&(String, String, usize)> =
            e.kv.iter()
                .skip_while(|(k, _, i)| !(*i == 2 && k == "config"))
                .skip(1)
                .collect();
        let flat = !cfg.is_empty() && cfg.iter().all(|(_, v, i)| *i == 4 && !v.is_empty());
        if flat {
            out.push_str(&format!("- id: {}\n  config:\n", e.id));
            for (k, v, _) in cfg {
                let lk = k.to_ascii_lowercase();
                if is_model_key(&lk) || lk == "searchprovider" {
                    out.push_str(&format!("    {k}: null\n"));
                } else {
                    out.push_str(&format!("    {k}: {v}\n"));
                }
            }
        } else {
            out.push_str(&format!("- id: {}\n  disabled: true\n", e.id));
        }
    }
    out
}

/// `$DSH_HOME`, else `~/.dsh`.
pub fn dsh_home() -> PathBuf {
    match std::env::var_os("DSH_HOME") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => paths::home().join(".dsh"),
    }
}

/// Compose DSH's ACP profile with `patches` applied (`dsh --profile acp --patch .. --dump-config`)
/// and return the composed text. Read-only: when the user's `profiles/acp` is missing `dsh` would
/// create it on first use, so the shipped config is composed in a throwaway `DSH_HOME` instead.
/// The text is for scanning only and is never printed or saved. Fails closed on any error.
pub fn compose(dsh: &Path, patches: &[PathBuf]) -> Result<String, String> {
    let real = dsh_home();
    let scratch = if real.join("profiles").join("acp").is_dir() {
        None
    } else {
        let d = std::env::temp_dir().join(format!(
            "aura-dsh-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        crate::fsx::create_private_dir_all(&d)
            .map_err(|_| "cannot create a scratch directory to compose the acp config")?;
        Some(d)
    };
    let home = scratch.clone().unwrap_or(real);
    let mut argv = vec![
        dsh.to_string_lossy().into_owned(),
        "--profile".into(),
        "acp".into(),
    ];
    for p in patches {
        argv.push("--patch".into());
        argv.push(p.to_string_lossy().into_owned());
    }
    argv.push("--dump-config".into());
    let res = run(&argv, &home);
    if let Some(d) = scratch {
        let _ = std::fs::remove_dir_all(d);
    }
    res
}

fn run(argv: &[String], home: &Path) -> Result<String, String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut c = crate::proc::command(argv);
    c.env("DSH_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = c
        .spawn()
        .map_err(|_| "cannot run dsh to compose its config")?;
    let mut out = child.stdout.take().ok_or("no output from dsh")?;
    let reader = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = out.read_to_end(&mut v);
        v
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() < Duration::from_secs(45) => {
                std::thread::sleep(Duration::from_millis(25))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("dsh did not compose its config in time".into());
            }
        }
    };
    let bytes = reader.join().unwrap_or_default();
    if !status.success() {
        return Err("dsh could not compose its config".into());
    }
    String::from_utf8(bytes).map_err(|_| "dsh printed a config that is not text".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A trimmed shape of DSH's shipped ACP config; `{F}` stands for the denylisted family.
    fn shipped() -> String {
        let f = denylist::BANNED_FAMILY;
        format!(
            "- id: llm\n  name: '@{f}-ai/dsh-llm'\n\
- id: session-title-llm\n  name: '@{f}-ai/dsh-session-title-first-prompt-llm'\n  disabled: true\n\
- id: agent-default-model\n  name: '@{f}-ai/dsh-agent-default-model'\n  config:\n    provider: {f}-official\n    model: {f}-flash\n\
- id: llm-pi-ai\n  name: '@{f}-ai/dsh-llm-pi-ai'\n\
- id: session-log-{f}\n  name: '@{f}-ai/dsh-session-log-{f}'\n\
- id: web\n  name: '@{f}-ai/dsh-web'\n  config:\n    searchProvider: {f}-official\n    fetchProvider: http\n\
- id: web-search-{f}\n  name: '@{f}-ai/dsh-web-search-{f}'\n  config:\n    apiKeyEnv: KEY\n\
- id: tool-subagent\n  name: '@{f}-ai/dsh-tool-subagent'\n  config:\n    provider: spawn\n\
- id: llm-{f}\n  name: '@{f}-ai/dsh-llm-{f}-api-key'\n\
- id: llm-{f}-account\n  name: '@{f}-ai/dsh-llm-{f}-account'\n\
- id: acp\n  name: '@{f}-ai/dsh-acp'\n  config:\n    provider: {f}-official\n    model: {f}-v4-flash\n"
        )
    }

    #[test]
    fn the_shipped_shape_leaks_and_the_patches_name_every_caller() {
        let leaks_before = leaks(&shipped(), "r1");
        assert!(leaks_before.len() >= 5, "{leaks_before:?}");
        assert!(
            leaks_before.iter().all(|l| !denylist::is_banned(l)),
            "{leaks_before:?}"
        );
        let p = disable_patches(&shipped(), "r1");
        let f = denylist::BANNED_FAMILY;
        for id in [
            format!("web-search-{f}"),
            format!("llm-{f}"),
            format!("llm-{f}-account"),
        ] {
            assert!(p.contains(&format!("- id: {id}\n  disabled: true")), "{p}");
        }
        // The search provider is nulled and the fetch setting kept; log-only plugins stay.
        assert!(p.contains("searchProvider: null") && p.contains("fetchProvider: http"));
        assert!(!p.contains(&format!("session-log-{f}")));
        assert!(!p.contains("tool-subagent"));
    }

    #[test]
    fn a_pinned_composition_has_no_leaks() {
        let f = denylist::BANNED_FAMILY;
        let pinned = format!(
            "- id: agent-default-model\n  config:\n    provider: {PROVIDER}\n    model: \"r1\"\n\
- id: llm-pi-ai\n  name: '@{f}-ai/dsh-llm-pi-ai'\n\
- id: web\n  config:\n    searchProvider: null\n    fetchProvider: http\n\
- id: llm-{f}\n  disabled: true\n\
- id: acp\n  config:\n    provider: {PROVIDER}\n    model: \"r1\"\n"
        );
        assert!(
            leaks(&pinned, "r1").is_empty(),
            "{:?}",
            leaks(&pinned, "r1")
        );
        assert!(!leaks(&pinned, "r2").is_empty());
    }
}

//! Pinning DSH to one model. DSH composes its config from layered plugin patches, and its shipped
//! ACP profile carries more than the main model: alternative LLM adapters, a model-backed web
//! search and an account plugin, each able to call a model with credentials saved on the machine.
//! aura's per-session overlay therefore (1) names the picked gateway route as the only model and
//! (2) switches off every other model caller found in the composed config, and the launch
//! verifies the composed result with [`leaks`] before anything starts.
//!
//! Verification and launch are the same configuration: aura runs DSH with its own home
//! ([`aura_dsh_home`], never the user's `~/.dsh`, so no home-level patch file or saved credential
//! is ever loaded) and composes with exactly the argv and env the launch will use.
//!
//! The text handled here is DSH's `--dump-config` output (a YAML list of entries). It is parsed
//! structurally, every entry and mapping at any depth is checked, and any shape that is not
//! recognised counts as a leak (fail closed). It is never printed: the family names inside it
//! reach no message, only [`denylist::BANNED_PLACEHOLDER`] does.

use crate::{denylist, paths};
use serde_yaml::{Mapping, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The one provider the overlay defines.
pub const PROVIDER: &str = "rocco-gateway";

/// Words that make a plugin a model (or search) caller when they appear in a banned-family
/// plugin's id or package name. Plugins of that family that only log or inventory are left alone.
const CALLER_WORDS: [&str; 5] = ["llm", "web", "account", "search", "api"];

/// Adapters that may stay enabled (the gateway adapter the overlay configures, and the retry layer
/// that wraps it without calling anything itself).
const ALLOWED_LLM: [&str; 3] = ["llm", "llm-pi-ai", "llm-retry"];

/// The entries that select the main model and its provider.
const SELECTORS: [&str; 2] = ["agent-default-model", "acp"];

/// One finding: the entry it was found in and a description free of the denylisted family.
#[derive(Debug, Clone)]
struct Finding {
    msg: String,
}

const ROUTE_MISSING: &str = "the picked route is not the default model";

fn is_model_key(k: &str) -> bool {
    matches!(
        k.to_ascii_lowercase().as_str(),
        "model" | "defaultmodel" | "default_model" | "modelid" | "model_id" | "defaultmodelid"
    )
}

fn base_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

fn is_caller(id: &str, name: &str, top_level: bool) -> bool {
    let hay = format!("{id} {}", base_name(name)).to_ascii_lowercase();
    let banned = denylist::is_banned(id) || denylist::is_banned(base_name(name));
    (banned && CALLER_WORDS.iter().any(|w| hay.contains(w)))
        || (top_level && id.starts_with("llm") && !ALLOWED_LLM.contains(&id))
}

fn get<'a>(m: &'a Mapping, key: &str) -> Option<&'a Value> {
    m.get(Value::String(key.to_string()))
}

fn scalar_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

struct Walk<'a> {
    route: &'a str,
    findings: Vec<Finding>,
    saw_route: bool,
}

impl<'a> Walk<'a> {
    fn new(route: &'a str) -> Self {
        Walk {
            route,
            findings: Vec::new(),
            saw_route: false,
        }
    }

    fn add(&mut self, msg: String) {
        self.findings.push(Finding { msg });
    }

    fn unrecognised(&mut self, entry: &str, what: &str) {
        self.add(format!(
            "{}: unrecognised shape ({what})",
            denylist::redact(entry)
        ));
    }

    fn value(&mut self, v: &Value, entry: &str, suppressed: bool) {
        match v {
            Value::Mapping(m) => self.mapping(m, entry, suppressed, false),
            Value::Sequence(s) => s.iter().for_each(|i| self.value(i, entry, suppressed)),
            Value::Tagged(t) => self.value(&t.value, entry, suppressed),
            _ => {}
        }
    }

    /// `top` is true for the items of the config's own list.
    fn mapping(&mut self, m: &Mapping, entry: &str, suppressed: bool, top: bool) {
        let id = match get(m, "id") {
            None => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => {
                self.unrecognised(entry, "an id that is not text");
                None
            }
        };
        if top && id.is_none() {
            self.unrecognised(entry, "a top-level item without an id");
        }
        let is_entry = id.is_some();
        let entry_id = id.unwrap_or_else(|| entry.to_string());
        let disabled = match get(m, "disabled") {
            None | Some(Value::Bool(false)) | Some(Value::Null) => false,
            Some(Value::Bool(true)) => true,
            // An expression may evaluate either way: treated as enabled.
            Some(Value::Tagged(_)) => false,
            Some(_) => {
                self.unrecognised(&entry_id, "a disabled flag that is not a boolean");
                false
            }
        };
        let off = suppressed || (is_entry && disabled);
        if !off && is_entry {
            let name = match get(m, "name") {
                None => String::new(),
                Some(Value::String(s)) => s.clone(),
                Some(_) => {
                    self.unrecognised(&entry_id, "a name that is not text");
                    String::new()
                }
            };
            if is_caller(&entry_id, &name, top) {
                self.add(format!(
                    "{} is an enabled model caller",
                    denylist::redact(&entry_id)
                ));
            }
        }
        for (k, val) in m {
            let Value::String(k) = k else {
                self.unrecognised(&entry_id, "a key that is not text");
                continue;
            };
            let lk = k.to_ascii_lowercase();
            if !off {
                self.check_field(&entry_id, k, &lk, val);
            }
            // Model definitions are data, not entries.
            if lk == "models" && !off {
                self.models(&entry_id, val);
                continue;
            }
            self.value(val, &entry_id, off);
        }
    }

    fn models(&mut self, entry: &str, v: &Value) {
        let Value::Sequence(items) = v else {
            if !matches!(v, Value::Null) {
                self.unrecognised(entry, "a models list that is not a list");
            }
            return;
        };
        let e = denylist::redact(entry);
        for it in items {
            match it {
                Value::Mapping(m) => {
                    match get(m, "id") {
                        Some(Value::String(s)) if s == self.route => {}
                        _ => self.add(format!("{e}: a model definition other than the route")),
                    }
                    if let Some(Value::String(n)) = get(m, "name") {
                        if n != self.route {
                            self.add(format!("{e}: a model definition other than the route"));
                        }
                    }
                }
                _ => self.unrecognised(entry, "a model definition that is not a mapping"),
            }
        }
    }

    fn check_field(&mut self, entry: &str, k: &str, lk: &str, val: &Value) {
        let e = denylist::redact(entry);
        if denylist::is_banned(k) {
            self.add(format!("{e}: a setting key names the banned family"));
        }
        if is_model_key(lk) {
            match val {
                Value::Null => {}
                Value::String(s) if s == self.route => {
                    if SELECTORS.contains(&entry) {
                        self.saw_route = true;
                    }
                }
                Value::String(s) => self.add(format!("{e}.{k} = {}", denylist::redact(s))),
                Value::Number(_) => self.add(format!("{e}.{k} is not the route")),
                _ => self.unrecognised(entry, &format!("{k} is not a plain value")),
            }
        } else if lk == "provider" || lk == "providername" || lk == "searchprovider" {
            match val {
                Value::Null if lk != "provider" || !SELECTORS.contains(&entry) => {}
                Value::Null => self.add(format!("{e}.{k} is not the gateway provider")),
                Value::String(s) => {
                    let bad = if lk == "searchprovider" {
                        true
                    } else if lk == "provider" && SELECTORS.contains(&entry) {
                        s != PROVIDER
                    } else {
                        denylist::is_banned(s)
                    };
                    if bad {
                        self.add(format!("{e}.{k} = {}", denylist::redact(s)));
                    }
                }
                _ => self.unrecognised(entry, &format!("{k} is not a plain value")),
            }
        } else if lk == "providers" {
            match val {
                Value::Mapping(pm) => {
                    for (pk, _) in pm {
                        match pk {
                            Value::String(s) if s == PROVIDER => {}
                            other => self.add(format!(
                                "{e}: a provider other than the gateway ({})",
                                denylist::redact(&scalar_text(other).unwrap_or_default())
                            )),
                        }
                    }
                }
                Value::Null => {}
                _ => self.unrecognised(entry, "providers is not a mapping"),
            }
        } else if lk == "apikeyenv" || lk == "baseurl" {
            if let Some(s) = scalar_text(val) {
                if denylist::is_banned(&s) {
                    self.add(format!("{e}.{k} names the banned family"));
                }
            }
        }
    }
}

fn walk(composed: &str, route: &str) -> Vec<Finding> {
    let mut w = Walk::new(route);
    match serde_yaml::from_str::<Value>(composed) {
        Ok(Value::Sequence(items)) if !items.is_empty() => {
            for item in &items {
                match item {
                    Value::Mapping(m) => w.mapping(m, "config", false, true),
                    _ => w.unrecognised("config", "a top-level item that is not a mapping"),
                }
            }
            if !w.saw_route {
                w.add(ROUTE_MISSING.to_string());
            }
        }
        Ok(_) => w.unrecognised("config", "not a non-empty list of entries"),
        Err(_) => w.unrecognised("config", "not readable as YAML"),
    }
    w.findings
}

/// Every way the composed config can still reach a model other than the picked route: an enabled
/// model caller, a model or provider field that is not the route on the gateway, a search provider,
/// or any shape this checker does not recognise. Empty means pinned. Descriptions never contain
/// the denylisted family.
pub fn leaks(composed: &str, route: &str) -> Vec<String> {
    walk(composed, route).into_iter().map(|f| f.msg).collect()
}

fn collect_entries<'a>(v: &'a Value, suppressed: bool, top: bool, out: &mut Vec<&'a Mapping>) {
    match v {
        Value::Sequence(s) => s
            .iter()
            .for_each(|i| collect_entries(i, suppressed, top, out)),
        Value::Tagged(t) => collect_entries(&t.value, suppressed, false, out),
        Value::Mapping(m) => {
            let has_id = matches!(get(m, "id"), Some(Value::String(_)));
            let off =
                suppressed || (has_id && matches!(get(m, "disabled"), Some(Value::Bool(true))));
            if has_id && !off && (top || get(m, "name").is_some()) {
                out.push(m);
            }
            for (k, val) in m {
                if !matches!(k, Value::String(s) if s.eq_ignore_ascii_case("models")) {
                    collect_entries(val, off, false, out);
                }
            }
        }
        _ => {}
    }
}

fn plain_scalar(v: &Value) -> bool {
    matches!(
        v,
        Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null
    )
}

fn has_leak(m: &Mapping, route: &str) -> bool {
    let mut w = Walk::new(route);
    w.mapping(m, "config", false, true);
    w.findings.iter().any(|f| f.msg != ROUTE_MISSING)
}

/// The overlay entries (YAML) that switch the base config's other model callers off. `base` is
/// the composed config before the overlay. A caller is disabled. Any other entry with a model or
/// search leak keeps its other settings when its config is a flat map of plain values (the model
/// and search fields are nulled); anything else is disabled. Entries at any depth are found. The
/// result is only a proposal: the launch verifies the composed outcome with [`leaks`].
pub fn disable_patches(base: &str, route: &str) -> String {
    let Ok(root) = serde_yaml::from_str::<Value>(base) else {
        return String::new();
    };
    let mut entries = Vec::new();
    collect_entries(&root, false, true, &mut entries);
    let mut out: Vec<Value> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for m in entries {
        let Some(Value::String(id)) = get(m, "id") else {
            continue;
        };
        if SELECTORS.contains(&id.as_str()) || !seen.insert(id.clone()) {
            continue;
        }
        let name = match get(m, "name") {
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        let disable = || {
            let mut d = Mapping::new();
            d.insert(Value::String("id".into()), Value::String(id.clone()));
            d.insert(Value::String("disabled".into()), Value::Bool(true));
            Value::Mapping(d)
        };
        if is_caller(id, &name, true) {
            out.push(disable());
            continue;
        }
        if !has_leak(m, route) {
            continue;
        }
        let cfg = match get(m, "config") {
            Some(Value::Mapping(c)) if !c.is_empty() && c.values().all(plain_scalar) => c,
            _ => {
                out.push(disable());
                continue;
            }
        };
        let mut nulled = Mapping::new();
        for (k, v) in cfg {
            let lk = k.as_str().unwrap_or("").to_ascii_lowercase();
            let nv = if is_model_key(&lk) || lk == "searchprovider" {
                Value::Null
            } else {
                v.clone()
            };
            nulled.insert(k.clone(), nv);
        }
        let mut probe = m.clone();
        probe.insert(
            Value::String("config".into()),
            Value::Mapping(nulled.clone()),
        );
        if has_leak(&probe, route) {
            out.push(disable());
            continue;
        }
        let mut p = Mapping::new();
        p.insert(Value::String("id".into()), Value::String(id.clone()));
        p.insert(Value::String("config".into()), Value::Mapping(nulled));
        out.push(Value::Mapping(p));
    }
    if out.is_empty() {
        return String::new();
    }
    serde_yaml::to_string(&Value::Sequence(out)).unwrap_or_default()
}

/// aura's own DSH home (`<aura home>/dsh-home`, 0700), created on first use. DSH runs here and
/// nowhere else: the user's `~/.dsh` (its patch files, saved credentials, settings) is never read.
pub fn aura_dsh_home() -> Result<PathBuf, String> {
    let d = paths::aura_home().join("dsh-home");
    crate::fsx::create_private_dir_all(&d).map_err(|_| "cannot create aura's DSH home")?;
    crate::fsx::set_private_dir(&d).map_err(|_| "cannot restrict aura's DSH home")?;
    Ok(d)
}

/// Compose DSH's config with exactly the argv and env a launch uses (`argv` is the launch command
/// including its `--patch` overlays; `--dump-config` is appended) and return the composed text.
/// The text is for scanning only and is never printed or saved. Fails closed on any error.
pub fn compose(argv: &[String], env: &[(String, String)]) -> Result<String, String> {
    use std::io::Read;
    use std::process::Stdio;
    if argv.is_empty() {
        return Err("no dsh command to compose".into());
    }
    let mut full = argv.to_vec();
    full.push("--dump-config".into());
    let mut c = crate::proc::command(&full);
    for (k, v) in env {
        c.env(k, v);
    }
    c.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child =
        crate::proc::spawn(&mut c).map_err(|_| "cannot run dsh to compose its config")?;
    let pid = child.id();
    let Some(mut out) = child.stdout.take() else {
        crate::proc::kill_group(pid);
        let _ = child.wait();
        return Err("no output from dsh".into());
    };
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
                crate::proc::kill_group(pid);
                let _ = child.wait();
                let _ = reader.join();
                return Err("dsh did not compose its config in time".into());
            }
        }
    };
    // Stragglers that inherited the pipe would keep the reader alive.
    crate::proc::kill_group(pid);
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

    #[test]
    fn an_adapter_with_name_before_id_is_found() {
        let f = denylist::BANNED_FAMILY;
        let t = format!(
            "- id: agent-default-model\n  config:\n    provider: {PROVIDER}\n    model: r1\n\
- name: '@{f}-ai/dsh-llm-{f}-account'\n  id: llm-{f}-account\n"
        );
        let l = leaks(&t, "r1");
        assert!(
            l.iter().any(|m| m.contains("enabled model caller")),
            "{l:?}"
        );
        assert!(l.iter().all(|m| !denylist::is_banned(m)), "{l:?}");
        // And the patch generator names it too.
        assert!(disable_patches(&t, "r1").contains(&format!("llm-{f}-account")));
    }

    #[test]
    fn an_adapter_nested_in_a_group_is_found_and_disabled() {
        let f = denylist::BANNED_FAMILY;
        let t = format!(
            "- id: agent-default-model\n  config:\n    provider: {PROVIDER}\n    model: r1\n\
- id: group\n  name: x/dsh-group\n  plugins:\n    - id: web-search-{f}\n      name: '@{f}-ai/dsh-web-search-{f}'\n    - id: more\n      children:\n        - name: '@{f}-ai/dsh-llm-{f}'\n          id: llm-{f}\n"
        );
        let l = leaks(&t, "r1");
        assert_eq!(
            l.iter()
                .filter(|m| m.contains("enabled model caller"))
                .count(),
            2,
            "{l:?}"
        );
        // A disabled group takes its children out.
        let off = t.replace("- id: group\n", "- id: group\n  disabled: true\n");
        assert!(leaks(&off, "r1").is_empty(), "{:?}", leaks(&off, "r1"));
    }

    #[test]
    fn unrecognised_shapes_and_native_providers_fail_closed() {
        let f = denylist::BANNED_FAMILY;
        let ok = format!(
            "- id: agent-default-model\n  config:\n    provider: {PROVIDER}\n    model: r1\n"
        );
        assert!(leaks(&ok, "r1").is_empty());
        for bad in [
            "not: a list\n".to_string(),
            "[]\n".to_string(),
            ":::: {".to_string(),
            format!("{ok}- config: {{}}\n"),
            format!("{ok}- id: x\n  disabled: maybe\n"),
            format!("{ok}- id: x\n  config:\n    model: [a, b]\n"),
            format!("{ok}- id: x\n  config:\n    model: other\n"),
            format!("{ok}- id: x\n  config:\n    providers:\n      {f}-official: {{}}\n"),
            format!("{ok}- id: x\n  config:\n    providers:\n      {PROVIDER}:\n        models:\n          - id: other\n"),
            format!("{ok}- id: x\n  config:\n    searchProvider: whatever\n"),
        ] {
            let l = leaks(&bad, "r1");
            assert!(!l.is_empty(), "accepted: {bad}");
            assert!(l.iter().all(|m| !denylist::is_banned(m)), "{l:?}");
        }
    }
}

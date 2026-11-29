//! Pinning DSH to one model. DSH composes its config from layered plugin patches, and its shipped
//! ACP profile carries more than the main model: alternative LLM adapters, a model-backed web
//! search and an account plugin, each able to call a model with credentials saved on the machine.
//! muster's per-session overlay therefore (1) names the picked gateway route as the only model and
//! (2) switches off every other model caller found in the composed config, and the launch
//! verifies the composed result with [`leaks`] before anything starts.
//!
//! Verification and launch are the same configuration: muster runs DSH with its own home
//! ([`muster_dsh_home`], never the user's `~/.dsh`, so no home-level patch file or saved credential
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

/// The env NAME the gateway key travels under (its value is never written to a file or a line).
pub const GATEWAY_KEY_ENV: &str = "GATEWAY_MASTER_KEY";
/// The gateway's front door, as the agents' own configs name it.
pub const GATEWAY_BASE: &str = "http://127.0.0.1:4110/v1";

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

/// JavaScript truthiness of a `group` value. An expression may be either: treated as truthy.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64().is_none_or(|f| f != 0.0 && !f.is_nan()),
        _ => true,
    }
}

fn has_group(m: &Mapping) -> bool {
    get(m, "group").is_some_and(truthy)
}

/// Whether an entry is switched off, mirroring DSH's loader exactly (`Entry.disabled`): an entry
/// with truthy `group` is ACTIVE whatever `disabled` and its parents say; otherwise it is off when
/// its own `disabled` is `true` or an owning parent is off (`suppressed`). An expression counts as
/// enabled.
fn entry_off(m: &Mapping, suppressed: bool) -> bool {
    if has_group(m) {
        return false;
    }
    suppressed || matches!(get(m, "disabled"), Some(Value::Bool(true)))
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
        let _ = disabled;
        let off = if is_entry {
            entry_off(m, suppressed)
        } else {
            suppressed
        };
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
            let want = if lk == "baseurl" {
                GATEWAY_BASE
            } else {
                GATEWAY_KEY_ENV
            };
            match val {
                Value::Null => {}
                Value::String(s) if s == want => {}
                other => self.add(format!(
                    "{e}.{k} is not the gateway's ({})",
                    denylist::redact(&scalar_text(other).unwrap_or_default())
                )),
            }
        }
    }
}

/// Every tagged scalar (a YAML tag such as `!!js` plus its text) in a config, as `tag\ntext`.
/// Tagged values that are not scalars are never collected, so they can never be allowed.
fn tag_set(root: &Value, out: &mut std::collections::HashSet<String>) {
    match root {
        Value::Tagged(t) => {
            if let Value::String(s) = &t.value {
                out.insert(format!("{}\n{s}", t.tag));
            }
            tag_set(&t.value, out);
        }
        Value::Sequence(s) => s.iter().for_each(|v| tag_set(v, out)),
        Value::Mapping(m) => m.iter().for_each(|(k, v)| {
            tag_set(k, out);
            tag_set(v, out);
        }),
        _ => {}
    }
}

/// Byte offsets of the YAML tag tokens (`!!js`, `!custom`, ...) in a dump: a `!` that starts a
/// node, i.e. at the start of a line or after `:`, `-`, `?`, `[`, `{` or `,`. Over-matching (a `!`
/// inside a block scalar that looks like that) only makes the check stricter.
fn tag_offsets(text: &str) -> Vec<usize> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    for (i, &c) in b.iter().enumerate() {
        if c != b'!' {
            continue;
        }
        if i > 0 && !matches!(b[i - 1], b' ' | b'\t' | b'[' | b'{' | b',') {
            continue;
        }
        // The last non-space byte before it on this line.
        let before = text[..i].rsplit('\n').next().unwrap_or("");
        match before.trim_end().bytes().last() {
            None | Some(b':' | b'-' | b'?' | b'[' | b'{' | b',') => out.push(i),
            _ => {}
        }
    }
    out
}

/// serde_yaml silently drops the `!!` (secondary handle) tags such as `!!js`, which DSH evaluates;
/// rewriting `!!x` to `!x` makes every tag visible to the structural walk as a tagged value.
fn normalise_tags(text: &str) -> String {
    let mut s = text.to_string();
    for off in tag_offsets(text).into_iter().rev() {
        if s.as_bytes().get(off + 1) == Some(&b'!') {
            s.remove(off + 1);
        }
    }
    s
}

/// Each tag occurrence with its whole line and the deeper-indented lines that belong to it (a block
/// scalar's body): `key: !!js >-` plus its lines. Location (key) and text are both part of it.
fn tag_signatures(text: &str) -> std::collections::HashSet<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut starts = std::collections::BTreeSet::new();
    let mut pos = 0usize;
    let line_start: Vec<usize> = lines
        .iter()
        .map(|l| {
            let s = pos;
            pos += l.len() + 1;
            s
        })
        .collect();
    for off in tag_offsets(text) {
        let idx = line_start.partition_point(|&s| s <= off) - 1;
        starts.insert(idx);
    }
    let indent = |l: &str| l.len() - l.trim_start().len();
    starts
        .into_iter()
        .map(|i| {
            let base = indent(lines[i]);
            let mut sig = lines[i].trim().to_string();
            for l in &lines[i + 1..] {
                if l.trim().is_empty() || indent(l) > base {
                    sig.push('\n');
                    sig.push_str(l.trim());
                } else {
                    break;
                }
            }
            sig
        })
        .collect()
}

/// What DSH's own shipped config contains in tags and expressions (from `--dump-default-config`:
/// the installed package's bundle layers only, no user layer and no overlay). The launch accepts
/// only these.
#[derive(Debug, Clone, Default)]
pub struct Shipped {
    sigs: std::collections::HashSet<String>,
    values: std::collections::HashSet<String>,
    /// The plugin implementations (`name`) of the shipped composition. `None` = not enforced.
    names: Option<std::collections::HashSet<String>>,
}

/// Every entry (an `id` at the top or with a `name`), active or not, at any depth.
fn collect_all_entries<'a>(v: &'a Value, top: bool, out: &mut Vec<&'a Mapping>) {
    match v {
        Value::Sequence(s) => s.iter().for_each(|i| collect_all_entries(i, top, out)),
        Value::Tagged(t) => collect_all_entries(&t.value, false, out),
        Value::Mapping(m) => {
            if matches!(get(m, "id"), Some(Value::String(_))) && (top || get(m, "name").is_some()) {
                out.push(m);
            }
            for (k, val) in m {
                if !matches!(k, Value::String(s) if s.eq_ignore_ascii_case("models")) {
                    collect_all_entries(val, false, out);
                }
            }
        }
        _ => {}
    }
}

/// The shipped tags of a `--dump-default-config` text. `None` when it is not readable as YAML.
pub fn shipped_expressions(default_dump: &str) -> Option<Shipped> {
    let v = serde_yaml::from_str::<Value>(&normalise_tags(default_dump)).ok()?;
    let mut values = std::collections::HashSet::new();
    tag_set(&v, &mut values);
    let mut entries = Vec::new();
    collect_all_entries(&v, true, &mut entries);
    let names = entries
        .iter()
        .filter_map(|m| match get(m, "name") {
            Some(Value::String(n)) => Some(n.clone()),
            _ => None,
        })
        .collect();
    Some(Shipped {
        sigs: tag_signatures(default_dump),
        values,
        names: Some(names),
    })
}

const INCLUDE_NOTE: &str =
    "an enabled include of another config file (its content is not part of this check)";
const TAG_NOTE: &str = "a YAML tag or expression that is not in DSH's shipped config (DSH would evaluate it at runtime)";

fn config_file_ext(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.ends_with(".yml") || l.ends_with(".yaml") || l.ends_with(".json")
}

/// Runtime behaviour the dump cannot show: DSH evaluates `!!js` (and any other tag) when it boots
/// and expands an include entry by reading another file, neither of which `--dump-config` does.
/// Fail closed: an enabled include-type entry (by id or plugin name) or an enabled entry whose
/// config loads a file by `path`, and any tagged value that is not one of the shipped
/// expressions, is a finding. (`disabled` itself may be an expression: that counts as enabled.)
fn runtime_shape(
    v: &Value,
    allowed: &Shipped,
    off: bool,
    top: bool,
    data: bool,
    out: &mut Vec<Finding>,
) {
    match v {
        Value::Tagged(t) => {
            let ok = matches!(&t.value, Value::String(s) if allowed.values.contains(&format!("{}\n{s}", t.tag)));
            if !ok {
                out.push(Finding {
                    msg: TAG_NOTE.to_string(),
                });
            }
            if !matches!(t.value, Value::String(_)) {
                runtime_shape(&t.value, allowed, off, false, data, out);
            }
        }
        Value::Sequence(s) => s
            .iter()
            .for_each(|i| runtime_shape(i, allowed, off, top, data, out)),
        Value::Mapping(m) => {
            let id = match get(m, "id") {
                Some(Value::String(s)) => Some(s.as_str()),
                _ => None,
            };
            let named = get(m, "name").is_some();
            let is_entry = !data && id.is_some() && (top || named);
            let off = if id.is_some() { entry_off(m, off) } else { off };
            if let (Some(id), true, false) = (id, is_entry, off) {
                let name = match get(m, "name") {
                    Some(Value::String(s)) => s.as_str(),
                    _ => "",
                };
                let inc = base_name(name).to_ascii_lowercase().contains("include")
                    || id.to_ascii_lowercase().contains("include");
                let loads_file = matches!(
                    get(m, "config"),
                    Some(Value::Mapping(c)) if matches!(get(c, "path"), Some(Value::String(p)) if config_file_ext(p))
                );
                if inc || loads_file {
                    out.push(Finding {
                        msg: format!("{}: {INCLUDE_NOTE}", denylist::redact(id)),
                    });
                }
                if inc && matches!(get(m, "group"), Some(g) if !matches!(g, Value::Null)) {
                    out.push(Finding {
                        msg: format!(
                            "{}: an include entry with group metadata",
                            denylist::redact(id)
                        ),
                    });
                }
                // The plugin implementation must be one DSH ships.
                if let Some(names) = &allowed.names {
                    if !names.contains(name) {
                        out.push(Finding {
                            msg: format!(
                                "{}: a plugin implementation that DSH does not ship",
                                denylist::redact(id)
                            ),
                        });
                    }
                }
            }
            for (k, val) in m {
                runtime_shape(k, allowed, off, false, data, out);
                let models = matches!(k, Value::String(s) if s.eq_ignore_ascii_case("models"));
                runtime_shape(val, allowed, off, false, data || models, out);
            }
        }
        _ => {}
    }
}

fn walk(composed: &str, route: &str, allowed: &Shipped) -> Vec<Finding> {
    let mut w = Walk::new(route);
    // Every tag is made visible before parsing (see `normalise_tags`), and every tag occurrence
    // must be one of the shipped ones, on the same key and with the same text.
    let text = normalise_tags(composed);
    for sig in tag_signatures(composed) {
        if !allowed.sigs.contains(&sig) {
            w.add(TAG_NOTE.to_string());
        }
    }
    if let Ok(root) = serde_yaml::from_str::<Value>(&text) {
        runtime_shape(&root, allowed, false, true, false, &mut w.findings);
    }
    match serde_yaml::from_str::<Value>(&text) {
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
///
/// This form accepts no tagged value at all (an expression or any YAML tag is a finding).
pub fn leaks(composed: &str, route: &str) -> Vec<String> {
    leaks_allowing(composed, route, &Shipped::default())
}

/// [`leaks`], accepting the tagged values in `allowed` ([`shipped_expressions`]).
pub fn leaks_allowing(composed: &str, route: &str, allowed: &Shipped) -> Vec<String> {
    walk(composed, route, allowed)
        .into_iter()
        .map(|f| f.msg)
        .collect()
}

fn collect_entries<'a>(v: &'a Value, suppressed: bool, top: bool, out: &mut Vec<&'a Mapping>) {
    match v {
        Value::Sequence(s) => s
            .iter()
            .for_each(|i| collect_entries(i, suppressed, top, out)),
        Value::Tagged(t) => collect_entries(&t.value, suppressed, false, out),
        Value::Mapping(m) => {
            let has_id = matches!(get(m, "id"), Some(Value::String(_)));
            let off = if has_id {
                entry_off(m, suppressed)
            } else {
                suppressed
            };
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

/// muster's state directory, made safe to hold launch material and returned canonicalised: it must
/// be a real directory (no symlink) owned by the current user, tightened to 0700.
fn private_muster_home() -> Result<PathBuf, String> {
    let h = paths::muster_home();
    crate::fsx::create_private_dir_all(&h).map_err(|_| "cannot create Muster's home")?;
    crate::fsx::require_private_owned_dir(&h).map_err(|e| {
        format!("Muster's home is not a private directory of yours ({e}); refusing to use it")
    })?;
    std::fs::canonicalize(&h).map_err(|_| "cannot resolve Muster's home".to_string())
}

fn private_subdir(name: &str) -> Result<PathBuf, String> {
    let d = private_muster_home()?.join(name);
    crate::fsx::create_private_dir_all(&d).map_err(|_| format!("cannot create Muster's {name}"))?;
    crate::fsx::require_private_owned_dir(&d).map_err(|e| {
        format!("Muster's {name} is not a private directory of yours ({e}); refusing to use it")
    })?;
    Ok(d)
}

/// muster's own DSH home (`<muster home>/dsh-home`, absolute and canonical, 0700, owned by you, never
/// a symlink), created on first use. DSH runs here and nowhere else: the user's `~/.dsh` (its
/// patch files, saved credentials, settings) is never read.
pub fn muster_dsh_home() -> Result<PathBuf, String> {
    private_subdir("dsh-home")
}

/// Where per-session overlays live (`<muster home>/overlays`, same guarantees as the DSH home).
///
/// Threat model: another user, a symlink planted in a directory muster uses, or a project folder's
/// files. A hostile process running as the same user is OUT OF SCOPE: it can already edit anything
/// muster or DSH can, so no check here tries to stop it.
pub fn muster_overlays_dir() -> Result<PathBuf, String> {
    private_subdir("overlays")
}

/// The environment variables that decide which home, agents folder, web provider or saved
/// credential DSH uses, set explicitly to values muster chose (always in BOTH the composition and the
/// launch). DSH's `.env` loader (project folder, then home) only fills variables that are not
/// already set, so a variable set here, even to an empty text, cannot be changed by a `.env`.
/// Source: DSH's `loadLayeredEnv` (`process.env[name] === undefined` before it assigns), plus
/// `resolveDshHome`/`resolveAgentsHome` (`DSH_HOME`, `DSH_AGENTS_HOME`), the web runtime
/// (`DSH_WEB_SEARCH_PROVIDER`, `DSH_WEB_FETCH_PROVIDER`) and the account key variable.
pub fn pinned_env(home: &std::path::Path) -> Vec<(String, String)> {
    let fam = denylist::BANNED_FAMILY.to_ascii_uppercase();
    vec![
        ("DSH_HOME".into(), home.to_string_lossy().into_owned()),
        (
            "DSH_AGENTS_HOME".into(),
            home.join("agents").to_string_lossy().into_owned(),
        ),
        ("DSH_WEB_SEARCH_PROVIDER".into(), String::new()),
        ("DSH_WEB_FETCH_PROVIDER".into(), "http".into()),
        (format!("{fam}_API_KEY"), String::new()),
        (format!("{fam}_BASE_URL"), String::new()),
        (format!("{fam}_SEARCH_BASE_URL"), String::new()),
    ]
}

/// Refuse to launch DSH in a folder whose `.env` (or the DSH home's) names any variable muster pins,
/// or any `DSH_*` variable (DSH itself rejects those in a `.env`). DSH would not let such a file
/// override what muster set, but a file that tries is not something to launch into silently.
pub fn check_env_files(cwd: &std::path::Path, home: &std::path::Path) -> Result<(), String> {
    let pinned: Vec<String> = pinned_env(home).into_iter().map(|(k, _)| k).collect();
    for dir in [cwd, home] {
        let Ok(text) = std::fs::read_to_string(dir.join(".env")) else {
            continue;
        };
        for line in text.lines() {
            let l = line.trim();
            let l = l.strip_prefix("export ").unwrap_or(l).trim_start();
            let Some((k, _)) = l.split_once('=') else {
                continue;
            };
            let k = k.trim();
            if pinned.iter().any(|p| p.eq_ignore_ascii_case(k))
                || k.to_ascii_uppercase().starts_with("DSH_")
            {
                return Err(format!(
                    "the .env in {} sets {}, which decides which config or model DSH uses; \
remove it from that file or start DSH in another folder",
                    denylist::redact(&dir.to_string_lossy()),
                    denylist::redact(k)
                ));
            }
        }
    }
    Ok(())
}

/// Compose DSH's config with exactly the argv, env and working directory a launch uses (`argv` is
/// the launch command including its `--patch` overlays; `flag` is `--dump-config`, or
/// `--dump-default-config` for the shipped baseline) and return the text. It is for scanning only
/// and is never printed or saved. Fails closed on any error.
pub fn compose(
    argv: &[String],
    env: &[(String, String)],
    cwd: &std::path::Path,
    flag: &str,
) -> Result<String, String> {
    use std::io::Read;
    use std::process::Stdio;
    if argv.is_empty() {
        return Err("no dsh command to compose".into());
    }
    let mut full = argv.to_vec();
    full.push(flag.into());
    let mut c = crate::proc::command(&full);
    c.current_dir(cwd);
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

    fn ok_cfg() -> String {
        format!("- id: agent-default-model\n  name: n/adm\n  config:\n    provider: {PROVIDER}\n    model: r1\n")
    }

    #[test]
    fn an_enabled_include_is_refused_whatever_its_name() {
        let ok = ok_cfg();
        for bad in [
            format!("{ok}- id: inc\n  name: cordis:include\n  config:\n    path: ./more.yml\n"),
            format!("{ok}- id: inc\n  name: '@x/cordis-plugin-include'\n"),
            format!("{ok}- id: include\n  name: whatever\n"),
            format!("{ok}- id: loader\n  name: x/loader\n  config:\n    path: ./more.YAML\n"),
            format!("{ok}- id: g\n  name: cordis:group\n  plugins:\n    - id: inc2\n      name: cordis:include\n"),
            // A flag that is an expression may evaluate either way: it counts as enabled.
            format!("{ok}- id: inc\n  name: cordis:include\n  disabled: !!js 'false'\n"),
        ] {
            let l = leaks(&bad, "r1");
            assert!(l.iter().any(|m| m.contains("include")), "accepted: {bad}: {l:?}");
        }
        // A disabled include, and a non-file `path` (a database location), are fine.
        let fine = format!(
            "{ok}- id: inc\n  name: cordis:include\n  disabled: true\n  config:\n    path: ./more.yml\n- id: db\n  name: x/db\n  config:\n    path: ':memory:'\n"
        );
        assert!(leaks(&fine, "r1").is_empty(), "{:?}", leaks(&fine, "r1"));
    }

    #[test]
    fn tags_and_expressions_fail_closed_unless_they_are_shipped() {
        let ok = ok_cfg();
        for bad in [
            format!("{ok}- id: x\n  config:\n    foo: !!js process.env.X\n"),
            format!("{ok}- id: x\n  config:\n    foo: !custom bar\n"),
            format!("{ok}- id: x\n  config:\n    foo: !!js {{a: 1}}\n"),
            format!("{ok}- id: x\n  disabled: !!js 'true'\n"),
            format!("{ok}- id: x\n  disabled: true\n  config:\n    foo: !!js evil()\n"),
        ] {
            let l = leaks(&bad, "r1");
            assert!(
                l.iter().any(|m| m.contains("YAML tag or expression")),
                "accepted: {bad}: {l:?}"
            );
        }
        // The shipped expressions are accepted, and only those.
        let shipped_dump =
            format!("{ok}- id: x\n  name: n/x\n  config:\n    root: !!js dshHomePath('s')\n");
        let allowed = shipped_expressions(&shipped_dump).unwrap();
        // ...at the same place: the same text under another key is not shipped.
        let moved = shipped_dump.replace("root:", "other:");
        assert!(!leaks_allowing(&moved, "r1", &allowed).is_empty());
        // ...and a block scalar's body is part of it.
        let blk = format!("{ok}- id: x\n  name: n/x\n  config:\n    url: !!js >-\n      a(1)\n");
        let allowed_blk = shipped_expressions(&blk).unwrap();
        assert!(leaks_allowing(&blk, "r1", &allowed_blk).is_empty());
        let blk2 = blk.replace("a(1)", "b(2)");
        assert!(!leaks_allowing(&blk2, "r1", &allowed_blk).is_empty());
        assert!(leaks_allowing(&shipped_dump, "r1", &allowed).is_empty());
        let other = shipped_dump.replace("dshHomePath('s')", "dshHomePath('t')");
        assert!(!leaks_allowing(&other, "r1", &allowed).is_empty());
        // The same text under another tag is a different value.
        let retag = shipped_dump.replace("!!js", "!js2");
        assert!(!leaks_allowing(&retag, "r1", &allowed).is_empty());
        assert!(shipped_expressions(":::: {").is_none());
    }

    #[test]
    fn the_pinned_env_names_every_variable_that_selects_home_or_provider() {
        let e = pinned_env(std::path::Path::new("/h"));
        let names: Vec<&str> = e.iter().map(|(k, _)| k.as_str()).collect();
        for n in [
            "DSH_HOME",
            "DSH_AGENTS_HOME",
            "DSH_WEB_SEARCH_PROVIDER",
            "DSH_WEB_FETCH_PROVIDER",
        ] {
            assert!(names.contains(&n), "{n}");
        }
        assert!(e.iter().any(|(k, v)| k == "DSH_HOME" && v == "/h"));
    }

    #[test]
    fn a_hostile_env_file_is_refused_in_plain_words() {
        let d = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        assert!(check_env_files(d.path(), home.path()).is_ok());
        std::fs::write(d.path().join(".env"), "FOO=1\n# c\nexport BAR=2\n").unwrap();
        assert!(check_env_files(d.path(), home.path()).is_ok());
        let fam = denylist::BANNED_FAMILY.to_ascii_uppercase();
        for line in [
            "DSH_HOME=/evil".to_string(),
            "export dsh_agents_home = /x".to_string(),
            "DSH_WEB_SEARCH_PROVIDER=x".to_string(),
            format!("{fam}_API_KEY=k"),
        ] {
            std::fs::write(d.path().join(".env"), format!("FOO=1\n{line}\n")).unwrap();
            let e = check_env_files(d.path(), home.path()).unwrap_err();
            assert!(e.contains("remove it from that file"), "{e}");
            assert!(!denylist::is_banned(&e), "{e}");
        }
        // The DSH home's own .env is checked too.
        std::fs::remove_file(d.path().join(".env")).unwrap();
        std::fs::write(home.path().join(".env"), "DSH_HOME=/x\n").unwrap();
        assert!(check_env_files(d.path(), home.path()).is_err());
    }

    #[test]
    fn dsh_group_semantics_are_mirrored() {
        let f = denylist::BANNED_FAMILY;
        let ok = ok_cfg();
        let caller = format!("- id: llm-{f}\n  name: '@{f}-ai/dsh-llm-{f}'\n");
        // group beats disabled: still a caller, and patch generation disables it again.
        for g in ["true", "1", "x"] {
            let t = format!("{ok}{caller}  group: {g}\n  disabled: true\n");
            assert!(
                leaks(&t, "r1").iter().any(|m| m.contains("model caller")),
                "group {g}"
            );
            assert!(
                disable_patches(&t, "r1").contains(&format!("llm-{f}")),
                "group {g}"
            );
        }
        for g in ["false", "0", "''", "null"] {
            let t = format!("{ok}{caller}  group: {g}\n  disabled: true\n");
            assert!(
                leaks(&t, "r1").is_empty(),
                "group {g}: {:?}",
                leaks(&t, "r1")
            );
        }
        // A grouped child of a disabled parent is active too (DSH does not consult the parent).
        let t = format!(
            "{ok}- id: p\n  name: n/p\n  disabled: true\n  plugins:\n    - id: llm-{f}\n      name: '@{f}-ai/dsh-llm-{f}'\n      group: true\n"
        );
        assert!(!leaks(&t, "r1").is_empty());
        // Any include with group metadata is refused outright.
        let t = format!("{ok}- id: i\n  name: cordis:include\n  group: true\n  disabled: true\n");
        assert!(leaks(&t, "r1").iter().any(|m| m.contains("group metadata")));
    }
}

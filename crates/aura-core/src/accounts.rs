//! Accounts: which account a launch of each agent build WOULD use, read from local identity
//! fields only.
//!
//! Hard rules of this module:
//! - read only. Nothing here writes, refreshes, signs in or changes any account.
//! - identity only. A source file that mixes secrets and identity (`~/.claude.json`, Codex's
//!   `auth.json`, the Google token files, gh's `hosts.yml`, Grok's `auth.json`) is parsed in memory
//!   into a struct that names ONLY the identity fields; serde skips every other key, so a token,
//!   key or cookie is never copied into a value, a log line, a document or a test. The one decoded
//!   secret-bearing string is Codex's `id_token`, whose payload is read for its identity claims and
//!   dropped in the same function.
//! - the output of [`Identity::to_json`] has exactly the keys in [`IDENTITY_KEYS`].

use crate::manifest::{Build, Manifest};
use crate::{paths, proc, providers, sanitize};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The only keys an identity leaves this module with.
pub const IDENTITY_KEYS: [&str; 6] = ["email", "key", "label", "name", "org", "plan"];

/// Source files are small; anything bigger than this is not read.
const READ_CAP: u64 = 8 * 1024 * 1024;

/// A signed-in identity: public profile fields, never a credential.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    pub email: Option<String>,
    pub name: Option<String>,
    pub org: Option<String>,
    pub plan: Option<String>,
    /// A provider's account id, used only as the match key when there is no email. Never output.
    id: Option<String>,
}

fn clean(s: Option<String>) -> Option<String> {
    s.map(|v| sanitize::clean_trunc(v.trim(), 80))
        .filter(|v| !v.is_empty())
}

/// `a***@domain`: the first letter and the domain.
pub fn mask_email(e: &str) -> String {
    match e.split_once('@') {
        Some((l, d)) if !l.is_empty() && !d.is_empty() => {
            format!("{}***@{}", l.chars().next().unwrap_or('*'), d)
        }
        _ => "***".into(),
    }
}

impl Identity {
    pub fn new(
        email: Option<String>,
        name: Option<String>,
        org: Option<String>,
        plan: Option<String>,
        id: Option<String>,
    ) -> Option<Identity> {
        let email = clean(email).filter(|e| e.contains('@'));
        // an organisation auto-named after the user's own email is the email in disguise
        let org = clean(org).filter(|o| !o.contains('@'));
        let i = Identity {
            email,
            name: clean(name),
            org,
            plan: clean(plan),
            id: clean(id),
        };
        (i.email.is_some() || i.name.is_some() || i.org.is_some() || i.id.is_some()).then_some(i)
    }

    /// What two readings of the same account share: the lower-cased email, else the account id.
    pub fn key(&self) -> String {
        if let Some(e) = &self.email {
            format!("email:{}", e.to_lowercase())
        } else if let Some(i) = &self.id {
            format!("id:{i}")
        } else {
            format!(
                "name:{}",
                self.org
                    .as_deref()
                    .or(self.name.as_deref())
                    .unwrap_or("")
                    .to_lowercase()
            )
        }
    }

    /// `AuraLAB (Team)`: the organisation (else the name, else the masked email) and the plan.
    /// Never holds a full email.
    pub fn label(&self) -> String {
        let head = self
            .org
            .clone()
            .or_else(|| self.name.clone())
            .or_else(|| self.email.as_deref().map(mask_email))
            .unwrap_or_else(|| "account".into());
        match &self.plan {
            Some(p) => format!("{head} ({p})"),
            None => head,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({"key": self.key(), "label": self.label(), "email": self.email,
               "name": self.name, "org": self.org, "plan": self.plan})
    }
}

// ---- presence-only projections ----------------------------------------------------------------

/// "Is there a non-empty value here?" without keeping the value: the deserializer looks at the
/// value and drops it, so a key or token never lands in memory as a `String` or `Value`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Present(pub bool);

impl<'de> Deserialize<'de> for Present {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Present;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any value")
            }
            fn visit_str<E: Error>(self, v: &str) -> Result<Present, E> {
                Ok(Present(!v.is_empty()))
            }
            fn visit_bool<E: Error>(self, _: bool) -> Result<Present, E> {
                Ok(Present(true))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<Present, E> {
                Ok(Present(true))
            }
            fn visit_u64<E: Error>(self, _: u64) -> Result<Present, E> {
                Ok(Present(true))
            }
            fn visit_f64<E: Error>(self, _: f64) -> Result<Present, E> {
                Ok(Present(true))
            }
            fn visit_unit<E: Error>(self) -> Result<Present, E> {
                Ok(Present(false))
            }
            fn visit_none<E: Error>(self) -> Result<Present, E> {
                Ok(Present(false))
            }
            fn visit_some<D2: serde::Deserializer<'de>>(self, d: D2) -> Result<Present, D2::Error> {
                d.deserialize_any(V)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Present, A::Error> {
                let mut any = false;
                while a.next_element::<IgnoredAny>()?.is_some() {
                    any = true;
                }
                Ok(Present(any))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Present, A::Error> {
                let mut any = false;
                while a.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {
                    any = true;
                }
                Ok(Present(any))
            }
        }
        d.deserialize_any(V)
    }
}

/// `security.auth.selectedType` of a Gemini / Qwen settings file: the type, nothing else.
#[derive(Debug, Deserialize)]
pub(crate) struct AuthSettings {
    security: Option<AuthSecurity>,
}
#[derive(Debug, Deserialize)]
struct AuthSecurity {
    auth: Option<AuthSelected>,
}
#[derive(Debug, Deserialize)]
struct AuthSelected {
    #[serde(rename = "selectedType")]
    selected_type: Option<String>,
}
impl AuthSettings {
    fn selected_type(self) -> Option<String> {
        self.security?.auth?.selected_type.map(|t| t.to_lowercase())
    }
}

/// Muse's `auth.json`: whether any provider is listed, never what is in it.
#[derive(Debug, Deserialize)]
pub(crate) struct MuseAuth {
    providers: Option<Present>,
}

/// `accounts-state.json`: per provider, the terminal flag and the error kind.
#[derive(Debug, Deserialize)]
pub(crate) struct HubState {
    providers: Option<BTreeMap<String, HubProviderState>>,
}
#[derive(Debug, Deserialize)]
struct HubProviderState {
    terminal: Option<bool>,
    #[serde(rename = "errorKind")]
    error_kind: Option<String>,
}

// ---- file reading -------------------------------------------------------------------------

fn read_capped(p: &Path) -> Option<Vec<u8>> {
    let f = std::fs::File::open(p).ok()?;
    let mut v = Vec::new();
    f.take(READ_CAP).read_to_end(&mut v).ok()?;
    Some(v)
}

fn read_json<T: for<'de> Deserialize<'de>>(p: &Path) -> Option<T> {
    serde_json::from_slice(&read_capped(p)?).ok()
}

// ---- base64url (the payload of a JWT; no secret is derived from it) ---------------------------

fn b64url(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

// ---- per-source readers -------------------------------------------------------------------

/// What a login source says about who would be used.
#[derive(Debug, Clone, PartialEq)]
pub enum Login {
    /// A named identity.
    Account(Identity),
    /// Signed in, but the files hold no identity (a token only).
    SignedIn,
    /// The agent is set up with an API key, not an account.
    ApiKey,
    /// No login found.
    None,
}

/// The places a process would look for logins: the process environment, or fixed values in tests.
#[derive(Debug, Clone, Default)]
pub struct Env {
    pub claude_config_dir: Option<PathBuf>,
    pub codex_home: Option<PathBuf>,
    pub gh_config_dir: Option<PathBuf>,
}

impl Env {
    pub fn from_process() -> Env {
        let var = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Env {
            claude_config_dir: var("CLAUDE_CONFIG_DIR"),
            codex_home: var("CODEX_HOME"),
            gh_config_dir: var("GH_CONFIG_DIR"),
        }
    }
}

#[derive(Deserialize)]
struct ClaudeJson {
    #[serde(rename = "oauthAccount")]
    oauth_account: Option<ClaudeOauth>,
}
#[derive(Deserialize)]
struct ClaudeOauth {
    #[serde(rename = "emailAddress")]
    email: Option<String>,
    #[serde(rename = "displayName")]
    display_name: Option<String>,
    #[serde(rename = "organizationName")]
    organization_name: Option<String>,
    #[serde(rename = "planDisplayName")]
    plan: Option<String>,
    #[serde(rename = "accountUuid")]
    account_uuid: Option<String>,
}

/// The OAuth account Claude Code is logged in as: `oauthAccount` of `<config dir>/.claude.json`
/// (`CLAUDE_CONFIG_DIR`, else `~/.claude.json`).
pub fn claude_login(home: &Path, env: &Env) -> Login {
    let p = match &env.claude_config_dir {
        Some(d) => d.join(".claude.json"),
        None => home.join(".claude.json"),
    };
    match read_json::<ClaudeJson>(&p).and_then(|j| j.oauth_account) {
        Some(o) => match Identity::new(
            o.email,
            o.display_name,
            o.organization_name,
            o.plan,
            o.account_uuid,
        ) {
            Some(i) => Login::Account(i),
            None => Login::None,
        },
        None => Login::None,
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct CodexAuth {
    auth_mode: Option<String>,
    /// Whether an API key is set; the key itself is dropped while parsing.
    #[serde(rename = "OPENAI_API_KEY")]
    has_api_key: Option<Present>,
    tokens: Option<CodexTokens>,
}
#[derive(Deserialize)]
struct CodexTokens {
    id_token: Option<String>,
    account_id: Option<String>,
}
impl std::fmt::Debug for CodexTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CodexTokens { .. }")
    }
}
#[derive(Deserialize)]
struct CodexClaims {
    email: Option<String>,
    name: Option<String>,
    #[serde(rename = "https://api.openai.com/auth")]
    auth: Option<CodexAuthClaims>,
}
#[derive(Deserialize)]
struct CodexAuthClaims {
    chatgpt_plan_type: Option<String>,
}

fn title_case(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// Codex's login: the identity claims of the `id_token` in `~/.codex/auth.json` (`CODEX_HOME`).
/// The token is decoded in memory for `email`, `name` and the plan claim and dropped here.
pub fn codex_login(home: &Path, env: &Env) -> Login {
    let dir = env
        .codex_home
        .clone()
        .unwrap_or_else(|| home.join(".codex"));
    let Some(a) = read_json::<CodexAuth>(&dir.join("auth.json")) else {
        return Login::None;
    };
    let key_set = a.has_api_key.is_some_and(|p| p.0);
    let mode = a.auth_mode.as_deref().unwrap_or("").to_lowercase();
    if mode == "apikey" || (key_set && mode.is_empty()) {
        return Login::ApiKey;
    }
    let Some(t) = a.tokens else {
        return if key_set { Login::ApiKey } else { Login::None };
    };
    let claims = t
        .id_token
        .as_deref()
        .and_then(|j| j.split('.').nth(1))
        .and_then(b64url)
        .and_then(|b| serde_json::from_slice::<CodexClaims>(&b).ok());
    let (email, name, plan) = match claims {
        Some(c) => (
            c.email,
            c.name,
            c.auth
                .and_then(|a| a.chatgpt_plan_type)
                .map(|p| title_case(&p)),
        ),
        None => (None, None, None),
    };
    match Identity::new(email, name, None, plan, t.account_id) {
        Some(i) => Login::Account(i),
        None => Login::SignedIn,
    }
}

#[derive(Deserialize)]
struct GoogleAccounts {
    active: Option<String>,
}

/// Gemini CLI: the active Google account of `~/.gemini/google_accounts.json`.
pub fn gemini_login(home: &Path) -> Login {
    let mode = read_json::<AuthSettings>(&home.join(".gemini/settings.json"))
        .and_then(AuthSettings::selected_type);
    if mode.as_deref().is_some_and(|m| m.contains("api-key")) {
        return Login::ApiKey;
    }
    match read_json::<GoogleAccounts>(&home.join(".gemini/google_accounts.json"))
        .and_then(|g| g.active)
        .and_then(|e| Identity::new(Some(e), None, None, None, None))
    {
        Some(i) => Login::Account(i),
        None => Login::None,
    }
}

#[derive(Deserialize)]
struct JetskiToken {
    id_token_email: Option<String>,
}

/// Antigravity: the email of its own sign-in token file, else Gemini CLI's active Google account
/// (the two share `~/.gemini`).
pub fn agy_login(home: &Path) -> Login {
    if let Some(i) = read_json::<JetskiToken>(&home.join(".gemini/jetski-standalone-oauth-token"))
        .and_then(|t| t.id_token_email)
        .and_then(|e| Identity::new(Some(e), None, None, None, None))
    {
        return Login::Account(i);
    }
    match gemini_login(home) {
        Login::ApiKey => Login::None,
        l => l,
    }
}

#[derive(Deserialize)]
struct GhHost {
    user: Option<String>,
}

/// GitHub Copilot: the user `gh` is signed in as on github.com (`hosts.yml`). INFERRED to be the
/// account Copilot uses; Copilot keeps no identity file of its own on this Mac.
pub fn copilot_login(home: &Path, env: &Env) -> Login {
    let dir = env
        .gh_config_dir
        .clone()
        .unwrap_or_else(|| home.join(".config/gh"));
    let hosts = read_capped(&dir.join("hosts.yml"))
        .and_then(|b| serde_yaml::from_slice::<BTreeMap<String, GhHost>>(&b).ok());
    match hosts.and_then(|h| h.into_iter().find(|(k, _)| k == "github.com")) {
        Some((_, GhHost { user: Some(u) })) => {
            match Identity::new(None, Some(u), None, Some("GitHub".into()), None) {
                Some(i) => Login::Account(i),
                None => Login::None,
            }
        }
        _ => Login::None,
    }
}

#[derive(Deserialize)]
struct GrokEntry {
    email: Option<String>,
    first_name: Option<String>,
    last_name: Option<String>,
}

/// Grok: the email and name of the entry in `~/.grok/auth.json`.
pub fn grok_login(home: &Path) -> Login {
    let Some(m) = read_json::<BTreeMap<String, GrokEntry>>(&home.join(".grok/auth.json")) else {
        return Login::None;
    };
    for e in m.into_values() {
        let name = match (e.first_name, e.last_name) {
            (Some(f), Some(l)) => Some(format!("{f} {l}")),
            (f, l) => f.or(l),
        };
        if let Some(i) = Identity::new(e.email, name, None, None, None) {
            return Login::Account(i);
        }
    }
    Login::None
}

/// Kimi Code keeps an OAuth token file with no identity field.
pub fn kimi_login(home: &Path) -> Login {
    if home.join(".kimi-code/credentials/kimi-code.json").is_file() {
        Login::SignedIn
    } else {
        Login::None
    }
}

/// Qwen Code: `security.auth.selectedType` of `~/.qwen/settings.json`; an OpenAI-compatible type
/// runs on an API key from its `env` block. Only the type is read, never a key value.
pub fn qwen_login(home: &Path) -> Login {
    let t = read_json::<AuthSettings>(&home.join(".qwen/settings.json"))
        .and_then(AuthSettings::selected_type);
    match t.as_deref() {
        Some("qwen-oauth") => Login::SignedIn,
        Some(_) => Login::ApiKey,
        None => Login::None,
    }
}

/// Muse: `~/.config/muse/auth.json` lists provider names only.
pub fn muse_login(home: &Path) -> Login {
    let has = read_json::<MuseAuth>(&home.join(".config/muse/auth.json"))
        .is_some_and(|a| a.providers.is_some_and(|p| p.0));
    if has {
        Login::SignedIn
    } else {
        Login::None
    }
}

// ---- the hub ------------------------------------------------------------------------------

/// The identity of a hub status or hub account row (`identity` of `dsh-hub status --json`).
pub fn hub_identity(v: &Value) -> Option<Identity> {
    let i = &v["identity"];
    let s = |k: &str| i[k].as_str().map(str::to_string);
    Identity::new(s("email"), s("name"), s("org"), s("plan"), None)
}

/// `dsh-hub accounts --json`, or why it could not be read.
pub fn load_hub_accounts() -> Result<Value, String> {
    let p = paths::which("dsh-hub")
        .or_else(|| {
            let p = paths::home().join(".local/bin/dsh-hub");
            paths::is_executable(&p).then_some(p)
        })
        .ok_or_else(|| "dsh-hub not found".to_string())?;
    let argv = vec![
        p.to_string_lossy().into_owned(),
        "accounts".into(),
        "--json".into(),
    ];
    match proc::run(&argv, Duration::from_secs(8)) {
        Ok(o) if o.success() => serde_json::from_slice::<Value>(&o.stdout)
            .map(|v| sanitize::clean_value(&v))
            .map_err(|e| format!("not JSON: {e}")),
        Ok(o) => Err(if o.timed_out {
            "timed out".into()
        } else {
            format!("exit {:?}", o.code)
        }),
        Err(e) => Err(sanitize::clean_trunc(&e.to_string(), 120)),
    }
}

/// The hub's accounts, identity fields and health only, in a stable shape. `active` marks the
/// one `dsh-hub status` reports as signed in (`status_identity`).
pub fn hub_accounts_json(accounts: &Value, status_identity: Option<&Identity>) -> Vec<Value> {
    accounts["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            let ident = hub_identity(a);
            let signed_in = a["signedIn"] == true;
            let active = signed_in
                && match (&ident, status_identity) {
                    (Some(a), Some(b)) => a.key() == b.key(),
                    _ => false,
                };
            json!({
                "provider": a["provider"].as_str().unwrap_or(""),
                "signed_in": signed_in,
                "health": a["health"].as_str(),
                "expired": a["expired"] == true,
                "active": active,
                "account": ident.as_ref().map(Identity::to_json),
            })
        })
        .collect()
}

/// `~/.dsh/model-hub/accounts-state.json`: it keeps per-provider refresh state, not a list of
/// accounts. Only the provider names and whether each is in a terminal failure are returned.
pub fn hub_state_file(home: &Path) -> Value {
    let p = home.join(".dsh/model-hub/accounts-state.json");
    let Some(v) = read_json::<HubState>(&p) else {
        return json!({"present": false, "providers": []});
    };
    let provs: Vec<Value> = v
        .providers
        .into_iter()
        .flatten()
        .map(|(k, s)| {
            json!({"provider": k, "terminal": s.terminal == Some(true), "error": s.error_kind})
        })
        .collect();
    json!({"present": true, "lists_accounts": false, "providers": provs})
}

// ---- resolution ---------------------------------------------------------------------------

/// The account one launch would use.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub agent: String,
    pub build: String,
    /// Canonical provider id (`anthropic`).
    pub provider: String,
    /// `account`, `signed_in`, `api_key` or `none`.
    pub kind: &'static str,
    pub identity: Option<Identity>,
    /// A key-based launch names its kind: `API key`, `OpenRouter key`.
    pub key_label: Option<String>,
    /// Where the answer came from, in words.
    pub source: String,
    pub note: String,
    /// `signed_in`, `not_signed_in`, `no_licence` or `unknown`: from the local identity files,
    /// overridden by the last real start error of this agent (see [`note_start`]).
    pub state: &'static str,
    /// The plain reason for a state that is not `signed_in`.
    pub state_reason: String,
    /// What to do about it, when known (`Kimi Code is not signed in: run \`kimi login\``).
    pub fix: Option<String>,
    /// The state is not a guess from local files: a real start of this build, as this account,
    /// was refused for it (see [`note_start`]).
    pub confirmed_failure: bool,
}

impl Launch {
    /// The short form shown next to a provider: `AuraLAB (Team)`, `API key`, `signed in`.
    pub fn label(&self) -> String {
        match (self.kind, &self.identity) {
            (_, Some(i)) => i.label(),
            ("api_key", _) => self.key_label.clone().unwrap_or_else(|| "API key".into()),
            ("signed_in", _) => "signed in (identity not stored)".into(),
            _ => "no login found".into(),
        }
    }

    /// The match key of a plan window: an account's key; none for a key or an unknown login.
    pub fn key(&self) -> Option<String> {
        self.identity.as_ref().map(Identity::key)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "agent": self.agent, "build": self.build, "provider": self.provider,
            "provider_label": providers::display_name(&self.provider),
            "kind": self.kind, "label": self.label(),
            "account": self.identity.as_ref().map(Identity::to_json),
            "source": self.source, "note": self.note,
            "state": self.state, "state_reason": self.state_reason, "fix": self.fix,
            "confirmed_failure": self.confirmed_failure,
        })
    }
}

/// The account a route's plan windows are matched against: its key (none for an API key or an
/// unknown login) and the words to show for it.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountSel {
    pub key: Option<String>,
    pub label: String,
}

impl Launch {
    pub fn sel(&self) -> AccountSel {
        AccountSel {
            key: self.key(),
            label: self.label(),
        }
    }
}

/// `--auth <mode>` of a Claude build's exec line (`--openrouter` is the same as `--auth
/// openrouter`). `None` when the build passes neither.
fn claude_auth_arg(exec: &[String]) -> Option<String> {
    let mut it = exec.iter();
    let mut out = None;
    while let Some(a) = it.next() {
        if a == "--auth" {
            out = it.next().cloned();
        } else if let Some(v) = a.strip_prefix("--auth=") {
            out = Some(v.to_string());
        } else if a == "--openrouter" {
            out = Some("openrouter".into());
        }
    }
    out
}

/// Which account `build` of agent `m` would use. `hub` is the identity of `dsh-hub status`.
fn resolve_identity(
    m: &Manifest,
    build: Option<&Build>,
    home: &Path,
    env: &Env,
    hub: Option<&Identity>,
) -> Launch {
    let provider = providers::canonical_id(&m.name);
    let bname = build.map(|b| b.name.clone()).unwrap_or_default();
    let mk = |kind: &'static str, identity: Option<Identity>, source: &str, note: &str| Launch {
        agent: m.name.clone(),
        build: bname.clone(),
        provider: provider.clone(),
        kind,
        identity,
        key_label: None,
        source: source.into(),
        note: note.into(),
        state: "unknown",
        state_reason: String::new(),
        fix: None,
        confirmed_failure: false,
    };
    let from_login = |l: Login, source: &str, signed_note: &str, none_note: &str| match l {
        Login::Account(i) => mk("account", Some(i), source, ""),
        Login::SignedIn => mk("signed_in", None, source, signed_note),
        Login::ApiKey => {
            let mut x = mk(
                "api_key",
                None,
                source,
                "set up with an API key, not an account",
            );
            x.key_label = Some("API key".into());
            x
        }
        Login::None => mk("none", None, source, none_note),
    };
    match m.name.as_str() {
        "claude" => {
            let exec: &[String] = build.map(|b| b.exec.as_slice()).unwrap_or(&[]);
            match claude_auth_arg(exec).as_deref() {
                Some("apikey") => {
                    let mut x = mk(
                        "api_key",
                        None,
                        "build argument --auth apikey",
                        "the key is given at launch; no account is used",
                    );
                    x.key_label = Some("API key".into());
                    x
                }
                Some("openrouter") => {
                    let mut x = mk(
                        "api_key",
                        None,
                        "build argument --auth openrouter",
                        "OpenRouter key; no Anthropic account is used",
                    );
                    x.key_label = Some("OpenRouter key".into());
                    x
                }
                mode => {
                    let src = match &env.claude_config_dir {
                        Some(_) => "oauthAccount in $CLAUDE_CONFIG_DIR/.claude.json",
                        None => "oauthAccount in ~/.claude.json",
                    };
                    let mut x = from_login(
                        claude_login(home, env),
                        src,
                        "",
                        "Claude Code has no login in this config directory",
                    );
                    if mode.is_none() && x.note.is_empty() {
                        x.note =
                            "the build passes no --auth: the environment's login or key applies"
                                .into();
                    }
                    x
                }
            }
        }
        "codex" => from_login(
            codex_login(home, env),
            "id_token claims in ~/.codex/auth.json",
            "",
            "Codex has no login",
        ),
        "gemini" => from_login(
            gemini_login(home),
            "active account in ~/.gemini/google_accounts.json",
            "",
            "Gemini CLI has no Google login",
        ),
        "agy" => from_login(
            agy_login(home),
            "id_token_email in ~/.gemini/jetski-standalone-oauth-token (else google_accounts.json)",
            "",
            "Antigravity has no Google login",
        ),
        "copilot" => from_login(
            copilot_login(home, env),
            "gh signed-in user in ~/.config/gh/hosts.yml (INFERRED to be the Copilot account)",
            "",
            "gh is not signed in to github.com",
        ),
        "grok" => from_login(
            grok_login(home),
            "email in ~/.grok/auth.json",
            "",
            "Grok has no login",
        ),
        "kimi" => from_login(
            kimi_login(home),
            "~/.kimi-code/credentials (token file, no identity field)",
            "signed in; Kimi Code stores no identity locally",
            "Kimi Code has no login",
        ),
        "qwen" => from_login(
            qwen_login(home),
            "security.auth.selectedType in ~/.qwen/settings.json",
            "signed in; Qwen Code stores no identity locally",
            "Qwen Code has no auth type set",
        ),
        "muse" => from_login(
            muse_login(home),
            "~/.config/muse/auth.json (provider names only)",
            "signed in; Muse stores no identity locally",
            "Muse has no login",
        ),
        "dsh" => match hub {
            Some(i) => mk(
                "account",
                Some(i.clone()),
                "dsh-hub status --json identity (the hub's signed-in account)",
                "",
            ),
            None => mk(
                "none",
                None,
                "dsh-hub status --json",
                "the hub reports no signed-in account",
            ),
        },
        _ => mk("none", None, "no identity source known for this agent", ""),
    }
}

/// Which account `build` of agent `m` would use, with its sign-in state from the local identity
/// files only (no start error is applied here; see [`overlay_start_error`]).
pub fn resolve(
    m: &Manifest,
    build: Option<&Build>,
    home: &Path,
    env: &Env,
    hub: Option<&Identity>,
) -> Launch {
    let mut l = resolve_identity(m, build, home, env, hub);
    let (state, reason) = match l.kind {
        "account" | "signed_in" => ("signed_in", String::new()),
        "api_key" => ("signed_in", "runs on an API key".to_string()),
        _ if l.source.starts_with("no identity source") => {
            ("unknown", "no local identity source is known".to_string())
        }
        _ => ("not_signed_in", l.note.clone()),
    };
    l.state = state;
    l.state_reason = reason;
    l.fix = fix_line(m, state);
    l
}

/// The login command of an agent. Only Kimi's is from the operator; the others are INFERRED
/// from each CLI's usual sign-in command and are not run by aura.
fn login_hint(agent: &str) -> &'static str {
    match agent {
        "kimi" => "kimi login",
        "claude" => "claude, then /login",
        "codex" => "codex login",
        "gemini" => "gemini, then choose Sign in with Google",
        "grok" => "grok login",
        "copilot" => "gh auth login",
        "qwen" => "qwen, then choose an auth type",
        "muse" => "muse login",
        "agy" => "agy, then sign in with Google",
        "dsh" => "dsh-hub, then sign in",
        _ => "its own sign-in command",
    }
}

fn fix_line(m: &Manifest, state: &str) -> Option<String> {
    match state {
        "not_signed_in" => Some(format!(
            "{} is not signed in: run `{}`",
            m.display,
            login_hint(&m.name)
        )),
        "no_licence" => Some(match m.name.as_str() {
            "gemini" | "agy" => {
                format!("{}'s Google account has no Code Assist licence", m.display)
            }
            _ => format!("{}'s account has no licence for it", m.display),
        }),
        _ => None,
    }
}

/// `(state, plain reason)` when a start error says the agent is not signed in or has no licence.
pub fn classify_start_error(msg: &str) -> Option<(&'static str, String)> {
    let l = msg.to_lowercase();
    let plain = |s: &str| sanitize::clean_trunc(&sanitize::mask_secrets(s), 160);
    if l.contains("licen") || l.contains("selfassign") || l.contains("cloudaicompanion") {
        return Some(("no_licence", plain(msg)));
    }
    if l.contains("authentication required")
        || l.contains("not logged in")
        || l.contains("not signed in")
        || l.contains("please log in")
        || l.contains("please login")
        || l.contains("unauthenticated")
        || l.contains("invalid api key")
        || l.contains("401 unauthorized")
    {
        return Some(("not_signed_in", plain(msg)));
    }
    None
}

/// A recorded start error stops counting after this long (the user may have signed in since).
const START_ERROR_TTL_S: u64 = 6 * 3600;

fn state_path(aura_home: &Path) -> PathBuf {
    aura_home.join("account-state.json")
}

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The files an agent's login is read from. Only their path, size and mtime are used to tell one
/// credential generation from the next; their content is never read for that.
fn login_files(agent: &str, home: &Path, env: &Env) -> Vec<PathBuf> {
    let rel = |p: &str| home.join(p);
    match agent {
        "claude" => vec![match &env.claude_config_dir {
            Some(d) => d.join(".claude.json"),
            None => rel(".claude.json"),
        }],
        "codex" => vec![env
            .codex_home
            .clone()
            .unwrap_or_else(|| rel(".codex"))
            .join("auth.json")],
        "gemini" => vec![
            rel(".gemini/settings.json"),
            rel(".gemini/google_accounts.json"),
        ],
        "agy" => vec![
            rel(".gemini/jetski-standalone-oauth-token"),
            rel(".gemini/google_accounts.json"),
        ],
        "copilot" => vec![env
            .gh_config_dir
            .clone()
            .unwrap_or_else(|| rel(".config/gh"))
            .join("hosts.yml")],
        "grok" => vec![rel(".grok/auth.json")],
        "kimi" => vec![rel(".kimi-code/credentials/kimi-code.json")],
        "qwen" => vec![rel(".qwen/settings.json")],
        "muse" => vec![rel(".config/muse/auth.json")],
        _ => vec![],
    }
}

/// What a recorded start failure is about: the build, the account identity that was in use, and a
/// fingerprint of the login files (path, size, mtime; never content). Signing in as someone else,
/// or signing in again, changes it and the old failure stops counting.
pub fn failure_scope(l: &Launch, home: &Path, env: &Env) -> String {
    let files: Vec<String> = login_files(&l.agent, home, env)
        .iter()
        .map(|p| match std::fs::metadata(p) {
            Ok(md) => {
                let t = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                format!("{}:{}:{t}", p.display(), md.len())
            }
            Err(_) => format!("{}:absent", p.display()),
        })
        .collect();
    // the hub's account is not known where a start is recorded, so `dsh` is scoped by its build
    let who = if l.agent == "dsh" {
        String::new()
    } else {
        l.key().unwrap_or_else(|| l.kind.to_string())
    };
    format!("{}|{}|{}", l.build, who, files.join(","))
}

/// The scope of the failure of `build` of `m` as things are now.
pub fn current_scope(m: &Manifest, build: Option<&str>, home: &Path, env: &Env) -> String {
    failure_scope(&resolve_named(m, build, home, env, None), home, env)
}

/// Record the outcome of a real start: an auth or licence error is stored (state, plain reason,
/// time, scope) for that agent; a successful start clears it; any other error leaves it alone.
/// Only the masked, cut reason is stored, never the raw error.
pub fn note_start(aura_home: &Path, agent: &str, scope: &str, result: Result<(), &str>) {
    let p = state_path(aura_home);
    let mut m: BTreeMap<String, Value> = read_json(&p).unwrap_or_default();
    match result {
        Ok(()) => {
            if m.remove(agent).is_none() {
                return;
            }
        }
        Err(e) => match classify_start_error(e) {
            Some((state, reason)) => {
                m.insert(
                    agent.to_string(),
                    json!({"state": state, "reason": reason, "at": now_s(), "scope": scope}),
                );
            }
            None => return,
        },
    }
    write_state(&p, &m);
}

fn write_state(p: &Path, m: &BTreeMap<String, Value>) {
    if let Ok(b) = serde_json::to_vec_pretty(m) {
        if let Some(d) = p.parent() {
            let _ = crate::fsx::create_private_dir_all(d);
        }
        let _ = std::fs::write(p, b);
        let _ = crate::fsx::set_private_file(p);
    }
}

/// Forget the recorded start failure of an agent (a catalogue refresh just reached its session).
pub fn clear_start_error(aura_home: &Path, agent: &str) {
    let p = state_path(aura_home);
    let mut m: BTreeMap<String, Value> = read_json(&p).unwrap_or_default();
    if m.remove(agent).is_some() {
        write_state(&p, &m);
    }
}

/// The agent's recorded start failure for THIS account and credential generation, when it is
/// recent. `None` once the build, account or login files have changed since.
fn current_failure(
    l: &Launch,
    aura_home: &Path,
    home: &Path,
    env: &Env,
) -> Option<(&'static str, String)> {
    let rec: Option<BTreeMap<String, Value>> = read_json(&state_path(aura_home));
    let r = rec.and_then(|mut x| x.remove(&l.agent))?;
    let fresh = r["at"]
        .as_u64()
        .is_some_and(|t| now_s().saturating_sub(t) <= START_ERROR_TTL_S);
    let state = match r["state"].as_str() {
        Some("no_licence") => "no_licence",
        Some("not_signed_in") => "not_signed_in",
        _ => return None,
    };
    let same = r["scope"].as_str() == Some(failure_scope(l, home, env).as_str());
    (fresh && same).then(|| (state, r["reason"].as_str().unwrap_or("").to_string()))
}

/// Apply the agent's last recorded start error over the local state, when it is recent and was
/// recorded for this same build, account and login files.
pub fn overlay_start_error(l: &mut Launch, m: &Manifest, aura_home: &Path, home: &Path, env: &Env) {
    if let Some((state, reason)) = current_failure(l, aura_home, home, env) {
        l.state = state;
        l.state_reason = reason;
        l.fix = fix_line(m, state);
        l.confirmed_failure = true;
    }
}

/// [`resolve_named`] with the last recorded start error applied.
pub fn resolve_state(
    m: &Manifest,
    build: Option<&str>,
    home: &Path,
    aura_home: &Path,
    env: &Env,
    hub: Option<&Identity>,
) -> Launch {
    let mut l = resolve_named(m, build, home, env, hub);
    overlay_start_error(&mut l, m, aura_home, home, env);
    l
}

/// The launch an agent's named build (else its first) would use.
pub fn resolve_named(
    m: &Manifest,
    build: Option<&str>,
    home: &Path,
    env: &Env,
    hub: Option<&Identity>,
) -> Launch {
    let b = build
        .and_then(|n| m.builds.iter().find(|b| b.name == n))
        .or_else(|| m.builds.first());
    resolve(m, b, home, env, hub)
}

/// The `accounts` document: every agent, every build, and the hub.
pub fn document(
    agents: &[Manifest],
    home: &Path,
    aura_home: &Path,
    env: &Env,
    hub_status: Result<&Value, &str>,
    hub_accounts: Result<&Value, &str>,
) -> Value {
    let hub_ident = hub_status.ok().and_then(hub_identity);
    let rows: Vec<Value> = agents
        .iter()
        .map(|m| {
            let mut builds: Vec<Launch> = if m.builds.is_empty() {
                vec![resolve(m, None, home, env, hub_ident.as_ref())]
            } else {
                m.builds
                    .iter()
                    .map(|b| resolve(m, Some(b), home, env, hub_ident.as_ref()))
                    .collect()
            };
            for b in &mut builds {
                overlay_start_error(b, m, aura_home, home, env);
            }
            json!({
                "agent": m.name, "display": m.display,
                "provider": providers::canonical_id(&m.name),
                "provider_label": providers::display_name(&m.name),
                "default_build": builds.first().map(|b| b.build.clone()),
                "builds": builds.iter().map(Launch::to_json).collect::<Vec<_>>(),
            })
        })
        .collect();
    let (accounts, accounts_error) = match hub_accounts {
        Ok(v) => (hub_accounts_json(v, hub_ident.as_ref()), None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
    json!({
        "agents": rows,
        "hub": {
            "reachable": hub_status.is_ok(),
            "error": hub_status.err(),
            "active": hub_ident.as_ref().map(Identity::to_json),
            "accounts": accounts,
            "accounts_error": accounts_error,
            "state_file": hub_state_file(home),
        },
        "codex": match codex_login(home, env) {
            Login::Account(i) => json!({"account": i.to_json()}),
            _ => json!({"account": null}),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn put(root: &Path, rel: &str, body: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    // fake values: none of these is a real address, id or token
    const FAKE_SECRET: &str = "FAKE-SECRET-VALUE-0000";

    fn jwt(claims: &str) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for c in claims.as_bytes().chunks(3) {
            let n = c
                .iter()
                .enumerate()
                .fold(0u32, |a, (i, b)| a | (u32::from(*b) << (16 - 8 * i)));
            for i in 0..=c.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
        format!("h.{out}.sig")
    }

    fn manifest(name: &str, build_exec: &[&str]) -> Manifest {
        let exec = build_exec
            .iter()
            .map(|s| format!("{s:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        let t = format!(
            "name = \"{name}\"\ndisplay = \"X\"\ndriver = \"acp\"\nversion_args = [\"--version\"]\nheadless_args = []\n[binary]\nname = \"{name}\"\n[[builds]]\nname = \"b\"\nexec = [{exec}]\n"
        );
        toml::from_str(&t).unwrap()
    }

    fn outputs_only(j: &Value) {
        let mut keys: Vec<&str> = j.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, IDENTITY_KEYS);
        assert!(!j.to_string().contains(FAKE_SECRET));
    }

    #[test]
    fn claude_identity_comes_from_oauth_account_only() {
        let d = tempfile::tempdir().unwrap();
        put(
            d.path(),
            ".claude.json",
            &format!(
                r#"{{"oauthAccount":{{"emailAddress":"zed@example.test","displayName":"Zed","organizationName":"zed@example.test's Organization","planDisplayName":"Ultra","accountUuid":"u-1"}},"primaryApiKey":"{FAKE_SECRET}","mcpServers":{{"x":{{"env":{{"TOKEN":"{FAKE_SECRET}"}}}}}}}}"#
            ),
        );
        let Login::Account(i) = claude_login(d.path(), &Env::default()) else {
            panic!("no account")
        };
        assert_eq!(i.email.as_deref(), Some("zed@example.test"));
        assert_eq!(i.plan.as_deref(), Some("Ultra"));
        // an organisation named after the email is dropped; the label never holds a full email
        assert_eq!(i.org, None);
        assert_eq!(i.label(), "Zed (Ultra)");
        outputs_only(&i.to_json());
    }

    #[test]
    fn claude_config_dir_picks_another_login() {
        let d = tempfile::tempdir().unwrap();
        put(
            d.path(),
            ".claude.json",
            r#"{"oauthAccount":{"emailAddress":"home@example.test"}}"#,
        );
        put(
            d.path(),
            "alt/.claude.json",
            r#"{"oauthAccount":{"emailAddress":"alt@example.test"}}"#,
        );
        let env = Env {
            claude_config_dir: Some(d.path().join("alt")),
            ..Env::default()
        };
        let Login::Account(i) = claude_login(d.path(), &env) else {
            panic!()
        };
        assert_eq!(i.email.as_deref(), Some("alt@example.test"));
    }

    #[test]
    fn codex_identity_is_decoded_from_the_id_token_claims() {
        let d = tempfile::tempdir().unwrap();
        let tok = jwt(
            r#"{"email":"cx@example.test","name":"Cx","https://api.openai.com/auth":{"chatgpt_plan_type":"pro","user_id":"x"},"sid":"s"}"#,
        );
        put(
            d.path(),
            ".codex/auth.json",
            &format!(
                r#"{{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{{"id_token":"{tok}","access_token":"{FAKE_SECRET}","refresh_token":"{FAKE_SECRET}","account_id":"acct-1"}}}}"#
            ),
        );
        let Login::Account(i) = codex_login(d.path(), &Env::default()) else {
            panic!()
        };
        assert_eq!(i.email.as_deref(), Some("cx@example.test"));
        assert_eq!(i.plan.as_deref(), Some("Pro"));
        outputs_only(&i.to_json());
    }

    #[test]
    fn codex_api_key_mode_is_a_key_not_an_account() {
        let d = tempfile::tempdir().unwrap();
        put(
            d.path(),
            ".codex/auth.json",
            &format!(r#"{{"auth_mode":"apikey","OPENAI_API_KEY":"{FAKE_SECRET}"}}"#),
        );
        assert_eq!(codex_login(d.path(), &Env::default()), Login::ApiKey);
    }

    #[test]
    fn google_sources_read_the_account_email_only() {
        let d = tempfile::tempdir().unwrap();
        put(
            d.path(),
            ".gemini/google_accounts.json",
            r#"{"active":"g@example.test","old":[]}"#,
        );
        put(
            d.path(),
            ".gemini/jetski-standalone-oauth-token",
            &format!(
                r#"{{"token":{{"access_token":"{FAKE_SECRET}","refresh_token":"{FAKE_SECRET}"}},"auth_method":"oauth","id_token_email":"j@example.test"}}"#
            ),
        );
        let Login::Account(g) = gemini_login(d.path()) else {
            panic!()
        };
        let Login::Account(a) = agy_login(d.path()) else {
            panic!()
        };
        assert_eq!(g.email.as_deref(), Some("g@example.test"));
        assert_eq!(a.email.as_deref(), Some("j@example.test"));
        outputs_only(&a.to_json());
        // without its own token file Antigravity falls back to the shared Google account
        fs::remove_file(d.path().join(".gemini/jetski-standalone-oauth-token")).unwrap();
        let Login::Account(a) = agy_login(d.path()) else {
            panic!()
        };
        assert_eq!(a.email.as_deref(), Some("g@example.test"));
    }

    #[test]
    fn copilot_uses_the_gh_user_and_never_the_token() {
        let d = tempfile::tempdir().unwrap();
        put(
            d.path(),
            ".config/gh/hosts.yml",
            &format!("github.com:\n    oauth_token: {FAKE_SECRET}\n    users:\n        octo-fake:\n    user: octo-fake\n    git_protocol: https\n"),
        );
        let Login::Account(i) = copilot_login(d.path(), &Env::default()) else {
            panic!()
        };
        assert_eq!(i.name.as_deref(), Some("octo-fake"));
        outputs_only(&i.to_json());
    }

    #[test]
    fn grok_kimi_qwen_and_muse_sources() {
        let d = tempfile::tempdir().unwrap();
        put(
            d.path(),
            ".grok/auth.json",
            &format!(
                r#"{{"https://auth.example.test::1":{{"key":"{FAKE_SECRET}","email":"gk@example.test","first_name":"Gk","last_name":"Fake","refresh_token":"{FAKE_SECRET}"}}}}"#
            ),
        );
        let Login::Account(i) = grok_login(d.path()) else {
            panic!()
        };
        assert_eq!(i.email.as_deref(), Some("gk@example.test"));
        assert_eq!(i.name.as_deref(), Some("Gk Fake"));
        outputs_only(&i.to_json());
        assert_eq!(kimi_login(d.path()), Login::None);
        put(
            d.path(),
            ".kimi-code/credentials/kimi-code.json",
            &format!(r#"{{"access_token":"{FAKE_SECRET}"}}"#),
        );
        assert_eq!(kimi_login(d.path()), Login::SignedIn);
        put(
            d.path(),
            ".qwen/settings.json",
            &format!(
                r#"{{"security":{{"auth":{{"selectedType":"openai"}}}},"env":{{"K":"{FAKE_SECRET}"}}}}"#
            ),
        );
        assert_eq!(qwen_login(d.path()), Login::ApiKey);
        put(
            d.path(),
            ".config/muse/auth.json",
            &format!(
                r#"{{"schema_version":2,"providers":{{"meta":{{"token":"{FAKE_SECRET}"}}}}}}"#
            ),
        );
        assert_eq!(muse_login(d.path()), Login::SignedIn);
    }

    #[test]
    fn a_claude_build_resolves_by_its_auth_mode() {
        let d = tempfile::tempdir().unwrap();
        put(
            d.path(),
            ".claude.json",
            r#"{"oauthAccount":{"emailAddress":"zed@example.test","planDisplayName":"Max"}}"#,
        );
        let env = Env::default();
        let acct = manifest("claude", &["x.sh", "--auth", "account"]);
        let l = resolve_named(&acct, None, d.path(), &env, None);
        assert_eq!(
            (l.kind, l.key().as_deref()),
            ("account", Some("email:zed@example.test"))
        );
        let key = manifest("claude", &["x.sh", "--auth", "apikey"]);
        let l = resolve_named(&key, None, d.path(), &env, None);
        assert_eq!(
            (l.kind, l.label().as_str(), l.key()),
            ("api_key", "API key", None)
        );
        let or = manifest("claude", &["x.sh", "--openrouter"]);
        assert_eq!(
            resolve_named(&or, None, d.path(), &env, None).label(),
            "OpenRouter key"
        );
    }

    #[test]
    fn the_hub_account_list_carries_identity_fields_only() {
        let v = json!({"accounts":[
            {"provider":"anthropic","signedIn":true,"health":"ok","expired":false,"accessToken":FAKE_SECRET,
             "identity":{"email":"Hub@Example.test","name":"H","org":"Lab","plan":"Team"}},
            {"provider":"openai-codex","signedIn":false}]});
        let who = Identity::new(Some("hub@example.test".into()), None, None, None, None).unwrap();
        let rows = hub_accounts_json(&v, Some(&who));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["active"], true);
        assert_eq!(rows[1]["active"], false);
        assert_eq!(rows[0]["account"]["label"], "Lab (Team)");
        assert!(!Value::Array(rows).to_string().contains(FAKE_SECRET));
    }

    #[test]
    fn the_state_file_lists_provider_names_not_accounts() {
        let d = tempfile::tempdir().unwrap();
        put(
            d.path(),
            ".dsh/model-hub/accounts-state.json",
            &format!(
                r#"{{"providers":{{"anthropic":{{"terminal":false,"lastError":null,"errorKind":null,"secret":"{FAKE_SECRET}"}}}}}}"#
            ),
        );
        let s = hub_state_file(d.path());
        assert_eq!(s["lists_accounts"], false);
        assert_eq!(s["providers"][0]["provider"], "anthropic");
        assert!(!s.to_string().contains(FAKE_SECRET));
    }

    #[test]
    fn start_errors_set_the_state_and_a_good_start_clears_it() {
        let a = tempfile::tempdir().unwrap();
        let h = tempfile::tempdir().unwrap();
        let kimi = manifest("kimi", &[]);
        // no credentials file: not signed in, with the login command as the fix
        let l = resolve_state(&kimi, None, h.path(), a.path(), &Env::default(), None);
        assert_eq!(l.state, "not_signed_in");
        assert_eq!(
            l.fix.as_deref(),
            Some("X is not signed in: run `kimi login`")
        );
        // a token file says signed in; a real start error then says otherwise
        put(
            h.path(),
            ".kimi-code/credentials/kimi-code.json",
            r#"{"access_token":"x"}"#,
        );
        assert_eq!(
            resolve_state(&kimi, None, h.path(), a.path(), &Env::default(), None).state,
            "signed_in"
        );
        let sc = current_scope(&kimi, None, h.path(), &Env::default());
        note_start(
            a.path(),
            "kimi",
            &sc,
            Err("session/new failed: Authentication required"),
        );
        let l = resolve_state(&kimi, None, h.path(), a.path(), &Env::default(), None);
        assert_eq!(l.state, "not_signed_in");
        assert!(l.state_reason.contains("Authentication required"));
        note_start(a.path(), "kimi", &sc, Ok(()));
        assert_eq!(
            resolve_state(&kimi, None, h.path(), a.path(), &Env::default(), None).state,
            "signed_in"
        );
    }

    #[test]
    fn a_licence_error_is_a_licence_state_and_other_errors_are_ignored() {
        let a = tempfile::tempdir().unwrap();
        let h = tempfile::tempdir().unwrap();
        put(
            h.path(),
            ".gemini/google_accounts.json",
            r#"{"active":"g@example.test"}"#,
        );
        let g = manifest("gemini", &[]);
        let sc = current_scope(&g, None, h.path(), &Env::default());
        note_start(
            a.path(),
            "gemini",
            &sc,
            Err("session/new failed: Permission 'cloudaicompanion.licenses.selfAssign' denied"),
        );
        let l = resolve_state(&g, None, h.path(), a.path(), &Env::default(), None);
        assert_eq!(l.state, "no_licence");
        assert_eq!(
            l.fix.as_deref(),
            Some("X's Google account has no Code Assist licence")
        );
        note_start(a.path(), "gemini", &sc, Ok(()));
        note_start(a.path(), "gemini", &sc, Err("connection reset"));
        assert_eq!(
            resolve_state(&g, None, h.path(), a.path(), &Env::default(), None).state,
            "signed_in"
        );
        // the stored file never holds a token-shaped value
        note_start(
            a.path(),
            "gemini",
            &sc,
            Err("Authentication required sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"),
        );
        let raw = std::fs::read_to_string(a.path().join("account-state.json")).unwrap();
        assert!(!raw.contains("ABCDEFGHIJKLMNOPQRSTUVWXYZ"));
    }

    #[test]
    fn a_saved_failure_stops_counting_when_the_account_or_login_changes() {
        let a = tempfile::tempdir().unwrap();
        let h = tempfile::tempdir().unwrap();
        let claude = manifest("claude", &[]);
        let who = |e: &str| format!(r#"{{"oauthAccount":{{"emailAddress":"{e}"}}}}"#);
        put(h.path(), ".claude.json", &who("a@example.test"));
        let env = Env::default();
        let sc = current_scope(&claude, None, h.path(), &env);
        note_start(a.path(), "claude", &sc, Err("Authentication required"));
        let l = resolve_state(&claude, None, h.path(), a.path(), &env, None);
        assert_eq!(l.state, "not_signed_in", "same account: the failure holds");
        // signing in as someone else clears it
        put(h.path(), ".claude.json", &who("b@example.test"));
        let l = resolve_state(&claude, None, h.path(), a.path(), &env, None);
        assert_eq!(l.state, "signed_in", "a different account is not blamed");
        // a catalogue refresh forgets it explicitly
        let sc = current_scope(&claude, None, h.path(), &env);
        note_start(a.path(), "claude", &sc, Err("Authentication required"));
        assert_eq!(
            resolve_state(&claude, None, h.path(), a.path(), &env, None).state,
            "not_signed_in"
        );
        clear_start_error(a.path(), "claude");
        assert_eq!(
            resolve_state(&claude, None, h.path(), a.path(), &env, None).state,
            "signed_in"
        );
    }

    #[test]
    fn login_readers_keep_no_secret_value() {
        const FAKE: &str = "fake-secret-value-0000";
        // codex: the API key is reduced to "set or not"
        let a: CodexAuth = serde_json::from_str(&format!(
            r#"{{"auth_mode":"apikey","OPENAI_API_KEY":"{FAKE}","tokens":{{"id_token":"{FAKE}","refresh_token":"{FAKE}"}}}}"#
        ))
        .unwrap();
        assert_eq!(a.has_api_key, Some(Present(true)));
        assert!(!format!("{a:?}").contains(FAKE), "{a:?}");
        // qwen / gemini settings: the auth type only, whatever else the file holds
        let q: AuthSettings = serde_json::from_str(&format!(
            r#"{{"env":{{"OPENAI_API_KEY":"{FAKE}"}},"security":{{"auth":{{"selectedType":"openai","apiKey":"{FAKE}"}}}}}}"#
        ))
        .unwrap();
        assert!(!format!("{q:?}").contains(FAKE), "{q:?}");
        assert_eq!(q.selected_type().as_deref(), Some("openai"));
        // muse: provider presence, no provider content
        let m: MuseAuth = serde_json::from_str(&format!(
            r#"{{"providers":{{"x":{{"api_key":"{FAKE}"}}}}}}"#
        ))
        .unwrap();
        assert_eq!(m.providers, Some(Present(true)));
        assert!(!format!("{m:?}").contains(FAKE));
        let e: MuseAuth = serde_json::from_str(r#"{"providers":[]}"#).unwrap();
        assert_eq!(e.providers, Some(Present(false)));
        // hub state: flags and an error kind, nothing else
        let s: HubState = serde_json::from_str(&format!(
            r#"{{"providers":{{"p":{{"terminal":true,"errorKind":"expired","refreshToken":"{FAKE}"}}}}}}"#
        ))
        .unwrap();
        assert!(!format!("{s:?}").contains(FAKE), "{s:?}");
    }

    #[test]
    fn emails_are_masked_to_a_letter_and_the_domain() {
        assert_eq!(mask_email("zed@example.test"), "z***@example.test");
        assert_eq!(mask_email("nonsense"), "***");
    }
}

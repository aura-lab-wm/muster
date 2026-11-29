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
//! - the output of [`Identity::to_json`] has exactly the keys in [`IDENTITY_KEYS`], and no full
//!   email: addresses are masked (`a***@domain`) and the match key is a digest. Only
//!   `aura accounts --reveal` shows a full address ([`Identity::to_json_revealed`]).
//! - a Codex build's launcher script (a small text file its manifest names, else the binary the
//!   registry resolves for the default build) is read for its `--profile` name only, and the
//!   profile's config for its provider fields only.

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
    /// A provider's account or workspace id. Never output; see [`Identity::key`].
    id: Option<String>,
    /// The provider scopes accounts by this id (two Codex workspaces can share one email), so the
    /// id, not the email, is the match key. Email is display only for these.
    id_scoped: Option<&'static str>,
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

/// A display field that may be an address (a name or an organisation set to one), masked.
fn masked(s: &str) -> String {
    if s.contains('@') {
        mask_email(s)
    } else {
        s.to_string()
    }
}

/// The match key of an address: `email-sha256:` and the first 16 hex digits of the SHA-256 of the
/// trimmed, lower-cased address. Stable across readings and sources, and never the address.
fn email_key(e: &str) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(e.trim().to_lowercase().as_bytes());
    let hex: String = d.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("email-sha256:{hex}")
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
            id_scoped: None,
        };
        (i.email.is_some() || i.name.is_some() || i.org.is_some() || i.id.is_some()).then_some(i)
    }

    /// Match by `provider` + account/workspace id rather than by email.
    fn scoped_by_id(mut self, provider: &'static str) -> Identity {
        self.id_scoped = Some(provider);
        self
    }

    /// What two readings of the same account share. A provider that scopes accounts by id
    /// (Codex workspaces) keys on `provider:id`, never on the email; otherwise a digest of the
    /// lower-cased email ([`email_key`]), else the account id. An identity with nothing to tell it
    /// apart keys on its name and so matches nothing it was not read from. No key holds an
    /// address.
    pub fn key(&self) -> String {
        if let (Some(p), Some(i)) = (self.id_scoped, &self.id) {
            format!("{p}:{i}")
        } else if let Some(e) = &self.email {
            email_key(e)
        } else if let Some(i) = &self.id {
            format!("id:{i}")
        } else {
            let n = self
                .org
                .as_deref()
                .or(self.name.as_deref())
                .unwrap_or("")
                .to_lowercase();
            if n.contains('@') {
                email_key(&n)
            } else {
                format!("name:{n}")
            }
        }
    }

    /// `AuraLAB (Team)`: the organisation (else the name, else the masked email) and the plan.
    /// Never holds a full email.
    pub fn label(&self) -> String {
        let head = self
            .org
            .clone()
            .or_else(|| self.name.as_deref().map(masked))
            .or_else(|| self.email.as_deref().map(mask_email))
            .unwrap_or_else(|| "account".into());
        match &self.plan {
            Some(p) => format!("{head} ({p})"),
            None => head,
        }
    }

    /// The form every API response carries: the email (and a name that is an address) masked to
    /// its first letter and domain. No consumer of the API needs the full address; accounts are
    /// matched by [`Identity::key`].
    pub fn to_json(&self) -> Value {
        self.json(false)
    }

    /// [`Identity::to_json`] with the full email, for `aura accounts --reveal` only (the
    /// operator's own terminal, on request).
    pub fn to_json_revealed(&self) -> Value {
        self.json(true)
    }

    fn json(&self, reveal: bool) -> Value {
        let show = |v: &Option<String>| {
            v.as_deref()
                .map(|s| if reveal { s.to_string() } else { masked(s) })
        };
        json!({"key": self.key(), "label": self.label(), "email": show(&self.email),
               "name": show(&self.name), "org": show(&self.org), "plan": self.plan})
    }
}

// ---- presence-only projections ----------------------------------------------------------------

/// "Is there a non-empty value here?" without keeping the value: the deserializer looks at the
/// value and drops it, so a key or token never lands in memory as a `String` or `Value`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(serde::Serialize))]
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

/// `security.auth.selectedType` of a Qwen settings file: the type, nothing else.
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

/// The identity fields of Muse's `auth.json` providers (`user_email`, `user_full_name`); its
/// credentials live in the keychain, and any other key of an entry is skipped while parsing.
#[derive(Debug, Deserialize)]
struct MuseIdentity {
    providers: Option<BTreeMap<String, MuseProvider>>,
}
#[derive(Debug, Deserialize)]
struct MuseProvider {
    user_email: Option<String>,
    user_full_name: Option<String>,
}

/// Kimi Code's token file: whether a token is in it, never the token. Signing out leaves the file
/// in place with empty tokens.
#[derive(Debug, Deserialize)]
pub(crate) struct KimiCredentials {
    access_token: Option<Present>,
    refresh_token: Option<Present>,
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
    /// The agent keeps its sign-in where aura does not read: none of its sign-in files is there.
    /// It may or may not be signed in; a real start tells (see [`note_start`]).
    Unknown,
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
#[cfg_attr(test, derive(serde::Serialize))]
pub(crate) struct CodexAuth {
    auth_mode: Option<String>,
    /// Whether an API key is set; the key itself is dropped while parsing.
    #[serde(rename = "OPENAI_API_KEY")]
    has_api_key: Option<Present>,
    tokens: Option<CodexTokens>,
}
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
struct CodexTokens {
    /// The `id_token` is decoded while parsing and only its identity claims are kept.
    id_token: Option<IdClaims>,
    account_id: Option<String>,
}

/// The identity claims of an `id_token`. Deserializing reads the JWT payload and drops the token
/// in the same call, so no struct of this module ever holds one.
#[derive(Debug, Default)]
#[cfg_attr(test, derive(serde::Serialize))]
struct IdClaims {
    email: Option<String>,
    name: Option<String>,
    plan: Option<String>,
    account_id: Option<String>,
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
    chatgpt_account_id: Option<String>,
}

impl<'de> Deserialize<'de> for IdClaims {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{IgnoredAny, Visitor};
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = IdClaims;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JWT string")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<IdClaims, E> {
                let c = v
                    .split('.')
                    .nth(1)
                    .and_then(b64url)
                    .and_then(|b| serde_json::from_slice::<CodexClaims>(&b).ok());
                Ok(match c {
                    Some(c) => {
                        let (plan, account_id) = match c.auth {
                            Some(a) => (a.chatgpt_plan_type, a.chatgpt_account_id),
                            None => (None, None),
                        };
                        IdClaims {
                            email: c.email,
                            name: c.name,
                            plan: plan.map(|p| title_case(&p)),
                            account_id,
                        }
                    }
                    None => IdClaims::default(),
                })
            }
            // any other shape is not a token: no claims
            fn visit_unit<E: serde::de::Error>(self) -> Result<IdClaims, E> {
                Ok(IdClaims::default())
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<IdClaims, E> {
                Ok(IdClaims::default())
            }
            fn visit_some<D2: serde::Deserializer<'de>>(
                self,
                d: D2,
            ) -> Result<IdClaims, D2::Error> {
                d.deserialize_any(V)
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<IdClaims, A::Error> {
                while a.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(IdClaims::default())
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<IdClaims, A::Error> {
                while a.next_element::<IgnoredAny>()?.is_some() {}
                Ok(IdClaims::default())
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<IdClaims, E> {
                Ok(IdClaims::default())
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<IdClaims, E> {
                Ok(IdClaims::default())
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<IdClaims, E> {
                Ok(IdClaims::default())
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<IdClaims, E> {
                Ok(IdClaims::default())
            }
        }
        d.deserialize_any(V)
    }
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
    let Some(a) = read_json::<CodexAuth>(&codex_dir(home, env).join("auth.json")) else {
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
    let c = t.id_token.unwrap_or_default();
    let id = t.account_id.or(c.account_id);
    match Identity::new(c.email, c.name, None, c.plan, id) {
        Some(i) => Login::Account(i.scoped_by_id("openai")),
        None => Login::SignedIn,
    }
}

/// The account a Codex plan reading names by its account (workspace) id: `login` itself when it
/// is that account (so the reading carries the login's own label), else a bare identity of the
/// id. The key is built exactly as [`codex_login`] builds it (`openai:<id>`), so a reading of the
/// signed-in account matches its routes and no other. `None` for an empty id.
pub fn codex_identity_of(account_id: &str, login: Option<&Identity>) -> Option<Identity> {
    let bare = Identity::new(
        None,
        Some("OpenAI account".into()),
        None,
        None,
        Some(account_id.into()),
    )?
    .scoped_by_id("openai");
    bare.id.as_ref()?;
    match login {
        Some(i) if i.key() == bare.key() => Some(i.clone()),
        _ => Some(bare),
    }
}

/// The signed-in Codex account, if the login names one.
pub fn codex_account(home: &Path, env: &Env) -> Option<Identity> {
    match codex_login(home, env) {
        Login::Account(i) => Some(i),
        _ => None,
    }
}

/// Codex's config, provider fields only: which provider is selected and, per provider, its name
/// and whether it uses the OpenAI login. Every other key (headers included) is skipped while
/// parsing.
#[derive(Debug, Default, Deserialize)]
struct CodexConfig {
    model_provider: Option<String>,
    #[serde(default)]
    model_providers: BTreeMap<String, CodexProvider>,
}
#[derive(Debug, Clone, Deserialize)]
struct CodexProvider {
    name: Option<String>,
    requires_openai_auth: Option<bool>,
}

/// The most bytes of a build's launcher script that are read for its `--profile`.
const LAUNCHER_CAP: u64 = 4096;

fn valid_profile(p: &str) -> bool {
    (1..=64).contains(&p.len())
        && !p.starts_with('.')
        && !p.contains("..")
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `--profile <name>`, `--profile=<name>` or `-p <name>` among `args`.
fn profile_flag<'a>(args: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let v = if a == "--profile" || a == "-p" {
            it.next()
        } else {
            a.strip_prefix("--profile=")
        };
        if let Some(v) = v {
            let v = v.trim_matches(|c| c == '"' || c == '\'');
            return valid_profile(v).then(|| v.to_string());
        }
    }
    None
}

/// The argv a Codex build starts with, for its profile: the build's own `exec`, else the binary
/// the registry resolves for the agent (what [`registry::build_prefix`] runs when `exec` is
/// empty). The default build has no `exec`, and the binary it resolves to can be a wrapper that
/// supplies `--profile` itself.
///
/// [`registry::build_prefix`]: crate::registry::build_prefix
fn codex_launcher(m: &Manifest, build: Option<&Build>) -> Vec<String> {
    match build {
        Some(b) if !b.exec.is_empty() => b.exec.clone(),
        _ => crate::registry::resolve(m)
            .map(|r| vec![r.path.to_string_lossy().into_owned()])
            .unwrap_or_default(),
    }
}

/// A launcher script's text: only a regular file of at most [`LAUNCHER_CAP`] bytes that is UTF-8.
/// The checks are made on the opened handle (a swap after a path check cannot change what is
/// read), the read stops one byte past the cap, and on Unix the open does not wait on a FIFO.
fn read_launcher(path: &Path) -> Option<String> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, libc::O_NONBLOCK);
    let f = o.open(path).ok()?;
    let md = f.metadata().ok()?;
    if !md.is_file() || md.len() > LAUNCHER_CAP {
        return None;
    }
    let mut v = Vec::new();
    f.take(LAUNCHER_CAP + 1).read_to_end(&mut v).ok()?;
    if v.len() as u64 > LAUNCHER_CAP {
        return None;
    }
    String::from_utf8(v).ok()
}

/// The words of one launcher line with their quotes removed: a quoted path with a space in it
/// (`"C:\Program Files\OpenAI\codex.exe"`, `'/opt/My Tools/codex'`) is one word.
fn launcher_words(line: &str) -> Vec<String> {
    let (mut out, mut cur) = (Vec::new(), String::new());
    let (mut quote, mut quoted) = (None, false);
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => (quote, quoted) = (Some(c), true),
            None if c.is_whitespace() => {
                if quoted || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    quoted = false;
                }
            }
            None => cur.push(c),
        }
    }
    if quoted || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A comment line of a shell script (`# ...`) or a batch file (`rem ...`, `@rem ...`, `:: ...`).
fn launcher_comment(line: &str) -> bool {
    let t = line.trim_start();
    let w = t.strip_prefix('@').unwrap_or(t);
    t.starts_with('#')
        || t.starts_with("::")
        || (w.get(..3).is_some_and(|r| r.eq_ignore_ascii_case("rem"))
            && w[3..].chars().next().is_none_or(char::is_whitespace))
}

/// Whether a launcher word runs Codex: `codex` by a `/` or `\` path, a Windows `codex.exe`,
/// `codex.cmd` or `codex.bat` (any case), a batch `%~dp0codex.exe` or `@codex.exe`.
fn runs_codex(word: &str) -> bool {
    let w = word.strip_prefix('@').unwrap_or(word);
    let w = w.strip_prefix("%~dp0").unwrap_or(w);
    let base = w.rsplit(['/', '\\']).next().unwrap_or(w);
    let (stem, windows) = match base.rsplit_once('.') {
        Some((s, e))
            if ["exe", "cmd", "bat"]
                .iter()
                .any(|x| e.eq_ignore_ascii_case(x)) =>
        {
            (s, true)
        }
        _ => (base, w.contains('\\')),
    };
    // Windows file names ignore case; elsewhere `codex` is the name
    stem == "codex" || (windows && stem.eq_ignore_ascii_case("codex"))
}

/// The Codex profile a build runs with: on its own argv, else on the line of the launcher script
/// it starts (see [`codex_launcher`]) that runs `codex` (a small text file: a shell script, or a
/// batch file on Windows; only the profile name is kept, and only when it is a plain name).
fn codex_profile(exec: &[String], home: &Path) -> Option<String> {
    if let Some(p) = profile_flag(exec.iter().skip(1).map(String::as_str)) {
        return Some(p);
    }
    let first = exec.first()?;
    let path = match first.strip_prefix("~/") {
        Some(r) => home.join(r),
        None => PathBuf::from(first),
    };
    let text = read_launcher(&path)?;
    text.lines().filter(|l| !launcher_comment(l)).find_map(|l| {
        let words = launcher_words(l);
        let at = words.iter().position(|w| runs_codex(w))?;
        profile_flag(words[at + 1..].iter().map(String::as_str))
    })
}

fn codex_dir(home: &Path, env: &Env) -> PathBuf {
    env.codex_home
        .clone()
        .unwrap_or_else(|| home.join(".codex"))
}

/// The credential a Codex build authenticates with.
#[derive(Debug, PartialEq)]
enum CodexCred {
    /// The OpenAI login of `auth.json` (ChatGPT or an OpenAI key).
    OpenAi,
    /// The key of the provider its config selects: `label` (`Kira AI key`), and where that was
    /// read.
    Provider { label: String, source: String },
}

/// Which credential `exec` (a Codex build) uses. Codex layers `<CODEX_HOME>/<profile>.config.toml`
/// over `<CODEX_HOME>/config.toml` (`codex --help`, 0.167: "Layer $CODEX_HOME/<name>.config.toml
/// on top of the base user config"); the selected `model_provider` decides. `openai`, or a
/// provider with `requires_openai_auth = true`, uses the OpenAI login; any other provider runs on
/// its own key.
fn codex_cred(exec: &[String], home: &Path, env: &Env) -> CodexCred {
    let dir = codex_dir(home, env);
    let shown = if env.codex_home.is_some() {
        "$CODEX_HOME"
    } else {
        "~/.codex"
    };
    let read = |p: &Path| -> CodexConfig {
        read_capped(p)
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    };
    let base = read(&dir.join("config.toml"));
    let profile = codex_profile(exec, home);
    let layer = profile
        .as_ref()
        .map(|p| read(&dir.join(format!("{p}.config.toml"))));
    let (id, from) = match (
        layer.as_ref().and_then(|l| l.model_provider.clone()),
        profile.as_deref(),
    ) {
        (Some(id), Some(p)) => (id, format!("{shown}/{p}.config.toml (profile {p})")),
        _ => match base.model_provider.clone() {
            Some(id) => (id, format!("{shown}/config.toml")),
            None => return CodexCred::OpenAi,
        },
    };
    if id == "openai" {
        return CodexCred::OpenAi;
    }
    let def = layer
        .as_ref()
        .and_then(|l| l.model_providers.get(&id))
        .or_else(|| base.model_providers.get(&id))
        .cloned();
    let id_shown = sanitize::clean_trunc(&id, 40);
    let source = format!("model_provider {id_shown} in {from}");
    match def {
        Some(d) if d.requires_openai_auth == Some(true) => CodexCred::OpenAi,
        Some(d) => CodexCred::Provider {
            label: format!(
                "{} key",
                sanitize::clean_trunc(d.name.as_deref().unwrap_or(&id), 40)
            ),
            source,
        },
        None => CodexCred::Provider {
            label: format!("{id_shown} provider"),
            source,
        },
    }
}

/// Antigravity's own sign-in token file, and the Google account file it shares (from the home).
const AGY_TOKEN: &str = ".gemini/jetski-standalone-oauth-token";
const GOOGLE_ACCOUNTS: &str = ".gemini/google_accounts.json";

#[derive(Deserialize)]
struct GoogleAccounts {
    active: Option<String>,
}

/// The active Google account of `~/.gemini/google_accounts.json`: the Google sign-in Antigravity
/// shares (the email only).
fn google_account(home: &Path) -> Option<Identity> {
    read_json::<GoogleAccounts>(&home.join(GOOGLE_ACCOUNTS))
        .and_then(|g| g.active)
        .and_then(|e| Identity::new(Some(e), None, None, None, None))
}

#[derive(Deserialize)]
struct JetskiToken {
    id_token_email: Option<String>,
}

/// Antigravity: the email of its own sign-in token file, else the shared Google account of
/// `~/.gemini/google_accounts.json`. A file that is there but names no account is no login (a
/// `google_accounts.json` without `active` says nobody is signed in). When neither file is there,
/// Antigravity keeps its sign-in elsewhere: CLI 1.5 writes neither (PROVEN 2026-11-28 on this Mac
/// with 1.5.19 signed in, from the file names in `~/.gemini` only; that it uses the keychain
/// instead is INFERRED, and aura never opens it), so whether it is signed in is [`Login::Unknown`].
pub fn agy_login(home: &Path) -> Login {
    let token = home.join(AGY_TOKEN);
    if let Some(i) = read_json::<JetskiToken>(&token)
        .and_then(|t| t.id_token_email)
        .and_then(|e| Identity::new(Some(e), None, None, None, None))
    {
        return Login::Account(i);
    }
    if let Some(i) = google_account(home) {
        return Login::Account(i);
    }
    // whether a file is there, never what it holds
    if token.exists() || home.join(GOOGLE_ACCOUNTS).exists() {
        Login::None
    } else {
        Login::Unknown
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

/// Kimi Code keeps an OAuth token file with no identity field. It is a login only while it holds
/// a token: signing out leaves the file in place with every token blanked (PROVEN on this Mac
/// 2026-11-16: `access_token` and `refresh_token` empty, `expires_at` 0, and `kimi acp` answers
/// "Authentication required"). Only whether a token is present is read, never its value.
pub fn kimi_login(home: &Path) -> Login {
    let p = home.join(".kimi-code/credentials/kimi-code.json");
    if !p.is_file() {
        return Login::None;
    }
    let has = |p: Option<Present>| p.is_some_and(|p| p.0);
    match read_json::<KimiCredentials>(&p) {
        Some(c) if has(c.access_token) || has(c.refresh_token) => Login::SignedIn,
        Some(_) => Login::None,
        // a shape aura does not know is left to the agent to judge (its start error is recorded)
        None => Login::SignedIn,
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

/// Muse: `~/.config/muse/auth.json` lists its providers; a provider's entry names the account
/// (`user_email`, `user_full_name`; Meta's first). Its credentials are in the keychain.
pub fn muse_login(home: &Path) -> Login {
    let p = home.join(".config/muse/auth.json");
    let who = read_json::<MuseIdentity>(&p)
        .and_then(|m| m.providers)
        .and_then(|mut ps| {
            let meta = ps.remove("meta");
            meta.into_iter()
                .chain(ps.into_values())
                .find_map(|e| Identity::new(e.user_email, e.user_full_name, None, None, None))
        });
    if let Some(i) = who {
        return Login::Account(i);
    }
    let has = read_json::<MuseAuth>(&p).is_some_and(|a| a.providers.is_some_and(|p| p.0));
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
pub fn hub_accounts_json(
    accounts: &Value,
    status_identity: Option<&Identity>,
    reveal: bool,
) -> Vec<Value> {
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
                "account": ident.as_ref().map(|i| i.json(reveal)),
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
    /// `account`, `signed_in`, `api_key`, `unknown` (the sign-in is kept where aura does not
    /// read) or `none`.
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
            // a token file whose start was refused is not a sign-in, whatever the file says
            ("signed_in", _) if self.state == "not_signed_in" => {
                "login refused (identity not stored)".into()
            }
            ("signed_in", _) => "signed in (identity not stored)".into(),
            // a sign-in aura cannot read is neither signed in nor not, until a start is refused
            ("unknown", _) if self.state == "not_signed_in" => "login refused".into(),
            ("unknown", _) => "sign-in not checked".into(),
            _ => "no login found".into(),
        }
    }

    /// The match key of a plan window: an account's key; none for a key or an unknown login.
    pub fn key(&self) -> Option<String> {
        self.identity.as_ref().map(Identity::key)
    }

    /// The API form: the account's email masked (see [`Identity::to_json`]).
    pub fn to_json(&self) -> Value {
        self.json(false)
    }

    /// [`Launch::to_json`] with the full email, for `aura accounts --reveal` only.
    pub fn to_json_revealed(&self) -> Value {
        self.json(true)
    }

    fn json(&self, reveal: bool) -> Value {
        json!({
            "agent": self.agent, "build": self.build, "provider": self.provider,
            "provider_label": providers::display_name(&self.provider),
            "kind": self.kind, "label": self.label(),
            "account": self.identity.as_ref().map(|i| i.json(reveal)),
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
    // the plain reason of a sign-in kept where aura does not read (see `Login::Unknown`)
    let unknown_note = format!(
        "{} keeps its sign-in outside the files Partita reads; a session shows whether it is \
         signed in",
        m.display
    );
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
        Login::Unknown => mk("unknown", None, source, &unknown_note),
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
        "codex" => {
            let exec = codex_launcher(m, build);
            match codex_cred(&exec, home, env) {
                CodexCred::Provider { label, source } => {
                    let mut x = mk(
                        "api_key",
                        None,
                        &source,
                        "this build's Codex config selects another provider: its key is used, not the ChatGPT login",
                    );
                    x.key_label = Some(label);
                    x
                }
                CodexCred::OpenAi => from_login(
                    codex_login(home, env),
                    "id_token claims in ~/.codex/auth.json",
                    "",
                    "Codex has no login",
                ),
            }
        }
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
            "Kimi Code has no login (its token file is missing or holds no token)",
        ),
        "qwen" => from_login(
            qwen_login(home),
            "security.auth.selectedType in ~/.qwen/settings.json",
            "signed in; Qwen Code stores no identity locally",
            "Qwen Code has no auth type set",
        ),
        "muse" => from_login(
            muse_login(home),
            "user_email of the provider entry in ~/.config/muse/auth.json",
            "signed in; this Muse login names no account",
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
        _ => mk(
            "unknown",
            None,
            "no identity source known for this agent",
            "no local identity source is known",
        ),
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
        // no fix line: nothing failed, and a real start's refusal still overrides it
        "unknown" => ("unknown", l.note.clone()),
        _ => ("not_signed_in", l.note.clone()),
    };
    l.state = state;
    l.state_reason = reason;
    l.fix = fix_line(m, state, l.kind == "api_key");
    l
}

/// The login command of an agent. Only Kimi's is from the operator; the others are INFERRED
/// from each CLI's usual sign-in command and are not run by aura.
fn login_hint(agent: &str) -> &'static str {
    match agent {
        "kimi" => "kimi login",
        "claude" => "claude, then /login",
        "codex" => "codex login",
        "grok" => "grok login",
        "copilot" => "gh auth login",
        "qwen" => "qwen, then choose an auth type",
        "muse" => "muse login",
        "agy" => "agy, then sign in with Google",
        "dsh" => "dsh-hub, then sign in",
        _ => "its own sign-in command",
    }
}

/// `key`: the launch runs on an API key, so a refusal is about that key, not a missing sign-in.
fn fix_line(m: &Manifest, state: &str, key: bool) -> Option<String> {
    match state {
        "not_signed_in" if key => Some(format!(
            "{}'s API key was refused: run `{}`",
            m.display,
            login_hint(&m.name)
        )),
        "not_signed_in" => Some(format!(
            "{} is not signed in: run `{}`",
            m.display,
            login_hint(&m.name)
        )),
        "no_licence" => Some(match m.name.as_str() {
            "agy" => {
                format!("{}'s Google account has no Code Assist licence", m.display)
            }
            _ => format!("{}'s account has no licence for it", m.display),
        }),
        _ => None,
    }
}

/// What to tell the user about a real start (or a first prompt) of `m` that failed with `msg`
/// while authenticating with `src`: the sign-in command, or the licence line. `None` for any other error, and for a
/// gateway key failure, which is about the gateway's key and never about the agent's own login.
pub fn start_error_fix(m: &Manifest, src: AuthSource, msg: &str) -> Option<String> {
    if src == AuthSource::GatewayKey {
        return None;
    }
    let (state, _) = classify_start_error(msg)?;
    let l = msg.to_lowercase();
    let key = ["api key", "api-key", "api_key"]
        .iter()
        .any(|k| l.contains(k));
    fix_line(m, state, key)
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
        || l.contains("invalid api-key")
        || l.contains("invalid_api_key")
        || l.contains("incorrect api key")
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
        "agy" => vec![rel(AGY_TOKEN), rel(GOOGLE_ACCOUNTS)],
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

/// Which credential a launch authenticates with. A failure is only ever about one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthSource {
    /// The agent's own plan login (an account in its local login files, or a key it was built
    /// with).
    PlanLogin,
    /// The rocco gateway key of a gateway route: no plan account is involved.
    GatewayKey,
    /// The DSH hub's signed-in account.
    Hub,
}

impl AuthSource {
    fn tag(self) -> &'static str {
        match self {
            AuthSource::PlanLogin => "plan",
            AuthSource::GatewayKey => "gateway",
            AuthSource::Hub => "hub",
        }
    }
}

impl AuthSource {
    /// The agent's own credential: its plan login, or the hub's account for `dsh`. Which one a
    /// launch uses is decided where its route is resolved (`launch::plan` sets `Planned::auth`),
    /// never guessed from a billing label.
    pub fn own(agent: &str) -> AuthSource {
        if agent == "dsh" {
            AuthSource::Hub
        } else {
            AuthSource::PlanLogin
        }
    }
}

/// What a recorded start failure is about: the build, the credential source, the account identity
/// that was in use, and a fingerprint of the login files (path, size, mtime; never content).
/// Signing in as someone else, or signing in again, changes it and the old failure stops counting.
pub fn failure_scope_for(l: &Launch, src: AuthSource, home: &Path, env: &Env) -> String {
    let (who, files) = match src {
        // a gateway key failure is about the key, not about any login file or account
        AuthSource::GatewayKey => (String::new(), String::new()),
        // the hub's account is not known where a start is recorded
        AuthSource::Hub => (String::new(), String::new()),
        AuthSource::PlanLogin => (
            l.key().unwrap_or_else(|| l.kind.to_string()),
            login_files(&l.agent, home, env)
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
                .collect::<Vec<_>>()
                .join(","),
        ),
    };
    format!("{}|{}|{}|{}", l.build, src.tag(), who, files)
}

/// [`failure_scope_for`] for the agent's own login (or the hub, for `dsh`).
pub fn failure_scope(l: &Launch, home: &Path, env: &Env) -> String {
    failure_scope_for(l, AuthSource::own(&l.agent), home, env)
}

/// The scope of the failure of `build` of `m` as things are now, on the agent's own login.
pub fn current_scope(m: &Manifest, build: Option<&str>, home: &Path, env: &Env) -> String {
    failure_scope(&resolve_named(m, build, home, env, None), home, env)
}

/// The scope of a start of `build` that authenticates with `src` (the launch plan's own
/// `Planned::auth`): the effective credential decides what the failure is about.
pub fn current_scope_planned(
    m: &Manifest,
    build: Option<&str>,
    src: AuthSource,
    home: &Path,
    env: &Env,
    hub: Option<&Identity>,
) -> String {
    let l = resolve_planned(m, build, src, home, env, hub);
    failure_scope_for(&l, src, home, env)
}

/// The key of a saved failure: the agent and the whole scope, so a start under one build,
/// credential source or account never reads, replaces or clears another's record.
fn entry_key(agent: &str, scope: &str) -> String {
    format!("{agent}|{scope}")
}

/// Record the outcome of a real start: an auth or licence error is stored (state, plain reason,
/// time, scope) under that agent AND scope; a successful start clears only the record of the same
/// scope; any other error leaves everything alone. Only the masked, cut reason is stored, never
/// the raw error.
pub fn note_start(aura_home: &Path, agent: &str, scope: &str, result: Result<(), &str>) {
    let key = entry_key(agent, scope);
    let failure = match result {
        Ok(()) => None,
        Err(e) => match classify_start_error(e) {
            Some(f) => Some(f),
            None => return,
        },
    };
    update_start_state(aura_home, |m| {
        if let Some((state, reason)) = failure {
            let now = now_s();
            m.retain(|_, r| {
                r["at"]
                    .as_u64()
                    .is_some_and(|t| now.saturating_sub(t) <= START_ERROR_TTL_S)
            });
            m.insert(
                key,
                json!({"state": state, "reason": reason, "at": now, "scope": scope}),
            );
            true
        } else {
            m.remove(&key).is_some()
        }
    });
}

fn update_start_state(home: &Path, change: impl FnOnce(&mut BTreeMap<String, Value>) -> bool) {
    let write = || -> std::io::Result<()> {
        let path = state_path(home);
        let dir = path.parent().expect("state file has a parent");
        crate::fsx::create_private_dir_all(dir)?;
        let lock = crate::fsx::private_open_options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))?;
        lock.lock()?;
        let mut state = match std::fs::File::open(&path) {
            Ok(file) => serde_json::from_reader(file)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e),
        };
        if change(&mut state) {
            let mut temp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer_pretty(&mut temp, &state)?;
            temp.as_file().sync_all()?;
            temp.persist(&path)?;
        }
        Ok(())
    };
    if let Err(err) = write() {
        eprintln!("aura: could not update account start history: {err}");
    }
}

/// Forget the recorded start failures a catalogue refresh answers: those of `build` of the agent
/// on the agent's OWN credential (its plan login, or the hub for `dsh`). The refresh probes with
/// that login, so it says nothing about a gateway key or about another build.
pub fn clear_start_error(aura_home: &Path, agent: &str, build: &str) {
    let prefix = format!("{agent}|{build}|{}|", AuthSource::own(agent).tag());
    update_start_state(aura_home, |m| {
        let before = m.len();
        m.retain(|k, _| !k.starts_with(&prefix));
        m.len() != before
    });
}

/// The agent's recorded start failure for THIS build, credential source, account and credential
/// generation, when it is recent. `None` once any of them has changed since.
fn current_failure(
    l: &Launch,
    src: AuthSource,
    aura_home: &Path,
    home: &Path,
    env: &Env,
) -> Option<(&'static str, String)> {
    let rec: Option<BTreeMap<String, Value>> = read_json(&state_path(aura_home));
    let scope = failure_scope_for(l, src, home, env);
    let r = rec.and_then(|mut x| x.remove(&entry_key(&l.agent, &scope)))?;
    let fresh = r["at"]
        .as_u64()
        .is_some_and(|t| now_s().saturating_sub(t) <= START_ERROR_TTL_S);
    let state = match r["state"].as_str() {
        Some("no_licence") => "no_licence",
        Some("not_signed_in") => "not_signed_in",
        _ => return None,
    };
    let same = r["scope"].as_str() == Some(scope.as_str());
    (fresh && same).then(|| (state, r["reason"].as_str().unwrap_or("").to_string()))
}

fn overlay_for(
    l: &mut Launch,
    src: AuthSource,
    m: &Manifest,
    aura_home: &Path,
    home: &Path,
    env: &Env,
) {
    if let Some((state, reason)) = current_failure(l, src, aura_home, home, env) {
        l.state = state;
        l.state_reason = reason;
        l.fix = fix_line(m, state, l.kind == "api_key");
        l.confirmed_failure = true;
    }
}

/// Apply the agent's last recorded start error over the local state, when it is recent and was
/// recorded for this same build, credential source, account and login files.
pub fn overlay_start_error(l: &mut Launch, m: &Manifest, aura_home: &Path, home: &Path, env: &Env) {
    let src = AuthSource::own(&l.agent);
    overlay_for(l, src, m, aura_home, home, env);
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

/// [`resolve_planned`] with the last recorded start error of that credential source applied.
pub fn resolve_state_planned(
    m: &Manifest,
    build: Option<&str>,
    src: AuthSource,
    home: &Path,
    aura_home: &Path,
    env: &Env,
    hub: Option<&Identity>,
) -> Launch {
    let mut l = resolve_planned(m, build, src, home, env, hub);
    overlay_for(&mut l, src, m, aura_home, home, env);
    l
}

/// The launch of the agent's named build authenticating with `src` (the launch plan's own
/// `Planned::auth`). A plan or hub launch is [`resolve_named`]. A gateway launch authenticates
/// with the gateway key: it has no plan account (its provenance is not established), so no plan
/// window is ever matched to it.
pub fn resolve_planned(
    m: &Manifest,
    build: Option<&str>,
    src: AuthSource,
    home: &Path,
    env: &Env,
    hub: Option<&Identity>,
) -> Launch {
    let mut l = resolve_named(m, build, home, env, hub);
    if src == AuthSource::GatewayKey {
        l.kind = "api_key";
        l.identity = None;
        l.key_label = Some("Gateway key".into());
        l.source = "rocco gateway key".into();
        l.note = "a gateway route: the gateway key is used, no plan account".into();
        l.state = "signed_in";
        l.state_reason = "runs on the gateway key".into();
        l.fix = None;
    }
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

/// The `accounts` document: every agent, every build, and the hub. Emails are masked; this is the
/// form `GET /api/v1/accounts` serves.
pub fn document(
    agents: &[Manifest],
    home: &Path,
    aura_home: &Path,
    env: &Env,
    hub_status: Result<&Value, &str>,
    hub_accounts: Result<&Value, &str>,
) -> Value {
    document_with(
        agents,
        home,
        aura_home,
        env,
        hub_status,
        hub_accounts,
        false,
    )
}

/// [`document`], with full emails when `reveal` (`aura accounts --reveal`, the operator's own
/// terminal).
pub fn document_with(
    agents: &[Manifest],
    home: &Path,
    aura_home: &Path,
    env: &Env,
    hub_status: Result<&Value, &str>,
    hub_accounts: Result<&Value, &str>,
    reveal: bool,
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
                "builds": builds.iter().map(|b| b.json(reveal)).collect::<Vec<_>>(),
            })
        })
        .collect();
    let (accounts, accounts_error) = match hub_accounts {
        Ok(v) => (hub_accounts_json(v, hub_ident.as_ref(), reveal), None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
    json!({
        "agents": rows,
        "hub": {
            "reachable": hub_status.is_ok(),
            "error": hub_status.err(),
            "active": hub_ident.as_ref().map(|i| i.json(reveal)),
            "accounts": accounts,
            "accounts_error": accounts_error,
            "state_file": hub_state_file(home),
        },
        "codex": match codex_login(home, env) {
            Login::Account(i) => json!({"account": i.json(reveal)}),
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
            "name = \"{name}\"\ndisplay = \"X\"\ndriver = \"acp\"\nversion_args = [\"--version\"]\nheadless_args = []\n[binary]\nname = \"aura-test-absent-{name}\"\n[[builds]]\nname = \"b\"\nexec = [{exec}]\n"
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
    fn concurrent_start_failures_preserve_every_scope() {
        let dir = tempfile::tempdir().unwrap();
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|threads| {
            for n in 0..8 {
                let (home, barrier) = (dir.path(), &barrier);
                threads.spawn(move || {
                    barrier.wait();
                    note_start(
                        home,
                        "claude",
                        &n.to_string(),
                        Err("Authentication required"),
                    );
                });
            }
        });
        let saved: BTreeMap<String, Value> = read_json(&state_path(dir.path())).unwrap();
        assert_eq!(saved.len(), 8);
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
        let g = google_account(d.path()).unwrap();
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
    fn a_kimi_token_file_with_no_token_left_is_not_a_login() {
        // the shape `kimi` leaves behind once its login is gone: every token blanked, no expiry
        let h = tempfile::tempdir().unwrap();
        put(
            h.path(),
            ".kimi-code/credentials/kimi-code.json",
            r#"{"access_token":"","refresh_token":"","expires_at":0,"scope":"kimi-code","token_type":"Bearer","expires_in":0}"#,
        );
        assert_eq!(kimi_login(h.path()), Login::None);
        let a = tempfile::tempdir().unwrap();
        let kimi = manifest("kimi", &[]);
        let l = resolve_state(&kimi, None, h.path(), a.path(), &Env::default(), None);
        assert_eq!(l.state, "not_signed_in");
        assert_eq!(
            l.fix.as_deref(),
            Some("X is not signed in: run `kimi login`")
        );
        // a refresh token alone is still a login (the access token is renewed from it)
        put(
            h.path(),
            ".kimi-code/credentials/kimi-code.json",
            &format!(r#"{{"access_token":"","refresh_token":"{FAKE_SECRET}"}}"#),
        );
        assert_eq!(kimi_login(h.path()), Login::SignedIn);
    }

    #[test]
    fn a_refused_login_is_not_labelled_signed_in() {
        let a = tempfile::tempdir().unwrap();
        let h = tempfile::tempdir().unwrap();
        let kimi = manifest("kimi", &[]);
        put(
            h.path(),
            ".kimi-code/credentials/kimi-code.json",
            &format!(r#"{{"access_token":"{FAKE_SECRET}"}}"#),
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
        assert!(
            !l.label().contains("signed in ("),
            "the account says {:?} while its start was refused",
            l.label()
        );
        assert_eq!(l.to_json()["label"], l.label());
    }

    #[test]
    fn every_agent_account_names_the_provider_its_plan_routes_run_on() {
        // the Start screen puts the launch account next to the plan group whose name matches it
        let reg = crate::registry::Registry::builtin().unwrap();
        for m in &reg.agents {
            let Some(w) = m.plan_where.as_deref() else {
                continue;
            };
            let group = w.strip_suffix(" plan").unwrap_or(w);
            assert_eq!(
                providers::display_name(&providers::canonical_id(&m.name)),
                group,
                "{}'s account provider differs from where its plan routes run",
                m.name
            );
        }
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
            (l.kind, l.key()),
            ("account", Some(email_key("zed@example.test")))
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
        let rows = hub_accounts_json(&v, Some(&who), false);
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
        let g = manifest("agy", &[]);
        let sc = current_scope(&g, None, h.path(), &Env::default());
        note_start(
            a.path(),
            "agy",
            &sc,
            Err("session/new failed: Permission 'cloudaicompanion.licenses.selfAssign' denied"),
        );
        let l = resolve_state(&g, None, h.path(), a.path(), &Env::default(), None);
        assert_eq!(l.state, "no_licence");
        assert_eq!(
            l.fix.as_deref(),
            Some("X's Google account has no Code Assist licence")
        );
        note_start(a.path(), "agy", &sc, Ok(()));
        note_start(a.path(), "agy", &sc, Err("connection reset"));
        assert_eq!(
            resolve_state(&g, None, h.path(), a.path(), &Env::default(), None).state,
            "signed_in"
        );
        // the stored file never holds a token-shaped value
        note_start(
            a.path(),
            "agy",
            &sc,
            Err("Authentication required sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"),
        );
        let raw = std::fs::read_to_string(a.path().join("account-state.json")).unwrap();
        assert!(!raw.contains("ABCDEFGHIJKLMNOPQRSTUVWXYZ"));
    }

    /// Antigravity's launch for the fake home `h`, with the start record of `a` applied.
    fn agy_state(h: &Path, a: &Path) -> Launch {
        resolve_state(&manifest("agy", &[]), None, h, a, &Env::default(), None)
    }

    const AGY_FIX: &str = "X is not signed in: run `agy, then sign in with Google`";

    #[test]
    fn agy_with_neither_sign_in_file_is_unknown_not_signed_out() {
        let (a, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // what Antigravity 1.5 keeps in ~/.gemini instead: none of it is a sign-in file
        put(h.path(), ".gemini/antigravity-cli/settings.json", "{}");
        put(h.path(), ".gemini/projects.json", "{}");
        assert_eq!(agy_login(h.path()), Login::Unknown);
        let l = agy_state(h.path(), a.path());
        assert_eq!((l.kind, l.state), ("unknown", "unknown"));
        assert_eq!(l.fix, None, "nothing failed: no fix line");
        assert!(!l.confirmed_failure);
        assert_eq!(l.identity, None);
        assert_eq!(l.label(), "sign-in not checked");
        assert!(
            l.state_reason.contains("outside the files")
                && l.state_reason.contains("a session shows"),
            "{}",
            l.state_reason
        );
        let j = l.to_json();
        assert_eq!(
            (j["state"].as_str(), j["kind"].as_str()),
            (Some("unknown"), Some("unknown"))
        );
        assert!(j["fix"].is_null() && j["account"].is_null());
    }

    #[test]
    fn agy_token_file_email_is_the_account() {
        let (a, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        put(
            h.path(),
            AGY_TOKEN,
            &format!(
                r#"{{"token":{{"access_token":"{FAKE_SECRET}"}},"id_token_email":"j@example.test"}}"#
            ),
        );
        let l = agy_state(h.path(), a.path());
        assert_eq!((l.kind, l.state), ("account", "signed_in"));
        assert_eq!(l.fix, None);
        let i = l.identity.clone().unwrap();
        assert_eq!(i.email.as_deref(), Some("j@example.test"));
        assert!(!l.to_json().to_string().contains(FAKE_SECRET));
    }

    #[test]
    fn agy_shared_google_account_is_the_account() {
        let (a, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        put(
            h.path(),
            GOOGLE_ACCOUNTS,
            r#"{"active":"g@example.test","old":[]}"#,
        );
        let l = agy_state(h.path(), a.path());
        assert_eq!((l.kind, l.state), ("account", "signed_in"));
        assert_eq!(l.fix, None);
        assert_eq!(l.identity.unwrap().email.as_deref(), Some("g@example.test"));
    }

    #[test]
    fn agy_google_accounts_without_active_is_not_signed_in() {
        let (a, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // the file Antigravity shares says nobody is signed in
        put(
            h.path(),
            GOOGLE_ACCOUNTS,
            r#"{"active":null,"old":["g@example.test"]}"#,
        );
        assert_eq!(agy_login(h.path()), Login::None);
        let l = agy_state(h.path(), a.path());
        assert_eq!((l.kind, l.state), ("none", "not_signed_in"));
        assert_eq!(l.fix.as_deref(), Some(AGY_FIX));
        assert_eq!(l.label(), "no login found");
    }

    #[test]
    fn a_refused_start_makes_an_unknown_agy_sign_in_not_signed_in() {
        let (a, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let g = manifest("agy", &[]);
        // recorded the way a session start records it, under the scope it ran with
        let sc = current_scope(&g, None, h.path(), &Env::default());
        note_start(
            a.path(),
            "agy",
            &sc,
            Err("session/new failed: Authentication required"),
        );
        let l = agy_state(h.path(), a.path());
        assert_eq!(l.state, "not_signed_in");
        assert!(l.confirmed_failure);
        assert!(
            l.state_reason.contains("Authentication required"),
            "{}",
            l.state_reason
        );
        assert_eq!(l.fix.as_deref(), Some(AGY_FIX));
        assert_eq!(l.label(), "login refused");
        // a good start of the same scope clears it: the sign-in is unknown again, not signed in
        note_start(a.path(), "agy", &sc, Ok(()));
        let l = agy_state(h.path(), a.path());
        assert_eq!((l.state, l.confirmed_failure), ("unknown", false));
    }

    #[test]
    fn an_agent_with_no_identity_source_is_unknown_too() {
        let h = tempfile::tempdir().unwrap();
        let l = resolve(&manifest("zzz", &[]), None, h.path(), &Env::default(), None);
        assert_eq!((l.kind, l.state), ("unknown", "unknown"));
        assert_eq!(l.state_reason, "no local identity source is known");
        assert_eq!(l.fix, None);
        assert_eq!(l.label(), "sign-in not checked");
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
        clear_start_error(a.path(), "claude", "b");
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
        // qwen settings: the auth type only, whatever else the file holds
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

    // ---- round 2: identity and failure scope ------------------------------------------------

    #[test]
    fn a_parsed_codex_login_holds_no_token_anywhere() {
        let tok = jwt(
            r#"{"email":"a@example.test","https://api.openai.com/auth":{"chatgpt_plan_type":"team"}}"#,
        );
        let payload = tok.split('.').nth(1).unwrap().to_string();
        for mode in ["chatgpt", "apikey"] {
            let a: CodexAuth = serde_json::from_str(&format!(
                r#"{{"auth_mode":"{mode}","OPENAI_API_KEY":"{FAKE_SECRET}","tokens":{{"id_token":"{tok}","access_token":"{FAKE_SECRET}","refresh_token":"{FAKE_SECRET}","account_id":"acct-1"}}}}"#
            ))
            .unwrap();
            // every field of the parsed value, serialized: a token would show up whole or in part
            let all = serde_json::to_string(&a).unwrap();
            assert!(!all.contains(&tok), "{mode}: the id_token is held: {all}");
            assert!(
                !all.contains(&payload),
                "{mode}: its payload is held: {all}"
            );
            assert!(!all.contains(FAKE_SECRET), "{mode}: {all}");
            assert!(!all.contains(".sig"), "{mode}: {all}");
        }
        // the identity still comes out of it
        let d = tempfile::tempdir().unwrap();
        put(
            d.path(),
            ".codex/auth.json",
            &format!(
                r#"{{"auth_mode":"chatgpt","tokens":{{"id_token":"{tok}","account_id":"acct-1"}}}}"#
            ),
        );
        let Login::Account(i) = codex_login(d.path(), &Env::default()) else {
            panic!()
        };
        assert_eq!(i.email.as_deref(), Some("a@example.test"));
        assert_eq!(i.plan.as_deref(), Some("Team"));
    }

    #[test]
    fn two_codex_workspaces_with_one_email_are_two_accounts() {
        let tok = jwt(
            r#"{"email":"a@example.test","https://api.openai.com/auth":{"chatgpt_plan_type":"team"}}"#,
        );
        let login = |acct: &str| {
            let d = tempfile::tempdir().unwrap();
            put(
                d.path(),
                ".codex/auth.json",
                &format!(
                    r#"{{"auth_mode":"chatgpt","tokens":{{"id_token":"{tok}","account_id":"{acct}"}}}}"#
                ),
            );
            let Login::Account(i) = codex_login(d.path(), &Env::default()) else {
                panic!()
            };
            i
        };
        let (w1, w2) = (login("ws-1"), login("ws-2"));
        assert_eq!(w1.email, w2.email);
        assert_ne!(
            w1.key(),
            w2.key(),
            "one workspace's reading must not match the other"
        );
        assert_eq!(
            w1.key(),
            login("ws-1").key(),
            "the same workspace keeps its key"
        );
        // the key carries no email
        assert!(!w1.key().contains('@'), "{}", w1.key());
    }

    #[test]
    fn a_codex_reading_names_its_account_with_the_logins_own_key() {
        let d = tempfile::tempdir().unwrap();
        put(
            d.path(),
            ".codex/auth.json",
            r#"{"auth_mode":"chatgpt","tokens":{"account_id":" FAKE-ACCT-A ","access_token":"FAKE-TOKEN-1"}}"#,
        );
        let login = codex_account(d.path(), &Env::default()).unwrap();
        // the signed-in account: the login itself, label and all
        let same = codex_identity_of("FAKE-ACCT-A", Some(&login)).unwrap();
        assert_eq!(same, login);
        assert_eq!(same.key(), "openai:FAKE-ACCT-A");
        // another account: a bare identity of that id, which never matches the login
        let other = codex_identity_of("FAKE-ACCT-B", Some(&login)).unwrap();
        assert_eq!(other.key(), "openai:FAKE-ACCT-B");
        assert_eq!(other.label(), "OpenAI account");
        assert_eq!(
            codex_identity_of("FAKE-ACCT-A", None).unwrap().key(),
            login.key()
        );
        // an id that is empty names nobody
        assert!(codex_identity_of("  ", Some(&login)).is_none());
        // an API-key login is no account
        put(
            d.path(),
            ".codex/auth.json",
            r#"{"auth_mode":"apikey","OPENAI_API_KEY":"FAKE-TOKEN-1"}"#,
        );
        assert!(codex_account(d.path(), &Env::default()).is_none());
    }

    fn two_build_claude() -> Manifest {
        let t = "name = \"claude\"\ndisplay = \"X\"\ndriver = \"acp\"\nversion_args = [\"--version\"]\nheadless_args = []\n[binary]\nname = \"claude\"\n[[builds]]\nname = \"one\"\nexec = []\n[[builds]]\nname = \"two\"\nexec = []\n";
        toml::from_str(t).unwrap()
    }

    #[test]
    fn a_success_clears_only_the_failure_of_its_own_build() {
        let (a, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        put(
            h.path(),
            ".claude.json",
            r#"{"oauthAccount":{"emailAddress":"a@example.test"}}"#,
        );
        let (m, env) = (two_build_claude(), Env::default());
        let s1 = current_scope(&m, Some("one"), h.path(), &env);
        let s2 = current_scope(&m, Some("two"), h.path(), &env);
        note_start(a.path(), "claude", &s1, Err("Authentication required"));
        note_start(a.path(), "claude", &s2, Ok(()));
        let one = resolve_state(&m, Some("one"), h.path(), a.path(), &env, None);
        assert_eq!(
            one.state, "not_signed_in",
            "build two's success must not clear build one"
        );
        let two = resolve_state(&m, Some("two"), h.path(), a.path(), &env, None);
        assert_eq!(
            two.state, "signed_in",
            "build one's failure is not build two's"
        );
    }

    #[test]
    fn a_gateway_key_failure_does_not_blame_the_plan_login() {
        let (a, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        put(
            h.path(),
            ".claude.json",
            r#"{"oauthAccount":{"emailAddress":"a@example.test"}}"#,
        );
        let (m, env) = (two_build_claude(), Env::default());
        let gw = current_scope_planned(
            &m,
            Some("one"),
            AuthSource::GatewayKey,
            h.path(),
            &env,
            None,
        );
        let plan =
            current_scope_planned(&m, Some("one"), AuthSource::PlanLogin, h.path(), &env, None);
        assert_ne!(gw, plan);
        note_start(a.path(), "claude", &gw, Err("401 unauthorized"));
        let l = resolve_state(&m, Some("one"), h.path(), a.path(), &env, None);
        assert_eq!(
            l.state, "signed_in",
            "the plan login is not blamed for the gateway key"
        );
        // the plan launch of the same build succeeding does not clear the gateway failure
        note_start(a.path(), "claude", &plan, Ok(()));
        let rec = std::fs::read_to_string(a.path().join("account-state.json")).unwrap();
        assert!(rec.contains("unauthorized") || rec.contains("401"), "{rec}");
        // the gateway context itself does show it
        let l = resolve_state_planned(
            &m,
            Some("one"),
            AuthSource::GatewayKey,
            h.path(),
            a.path(),
            &env,
            None,
        );
        assert_eq!(l.state, "not_signed_in");
        assert_eq!(l.kind, "api_key");
        assert!(l.identity.is_none(), "a gateway launch has no plan account");
    }

    #[test]
    fn a_gateway_launch_has_no_plan_account() {
        let h = tempfile::tempdir().unwrap();
        put(
            h.path(),
            ".claude.json",
            r#"{"oauthAccount":{"emailAddress":"a@example.test"}}"#,
        );
        let (m, env) = (two_build_claude(), Env::default());
        let plan = resolve_planned(&m, Some("one"), AuthSource::PlanLogin, h.path(), &env, None);
        assert_eq!(plan.key(), Some(email_key("a@example.test")));
        let l = resolve_planned(
            &m,
            Some("one"),
            AuthSource::GatewayKey,
            h.path(),
            &env,
            None,
        );
        assert_eq!((l.key(), l.kind), (None, "api_key"));
        // the agent's own credential is its plan login (the hub only for dsh)
        assert_eq!(AuthSource::own("claude"), AuthSource::PlanLogin);
        assert_eq!(AuthSource::own("dsh"), AuthSource::Hub);
    }

    #[test]
    fn emails_are_masked_to_a_letter_and_the_domain() {
        assert_eq!(mask_email("zed@example.test"), "z***@example.test");
        assert_eq!(mask_email("nonsense"), "***");
    }

    // ---- round 4: least privilege, and the logins the agents really use ----------------------

    #[test]
    fn the_api_form_of_an_identity_holds_no_full_email() {
        // a display name can be an address too
        let i = Identity::new(
            Some("Zed.Q@Example.test".into()),
            Some("zed@example.test".into()),
            None,
            Some("Max".into()),
            None,
        )
        .unwrap();
        let j = i.to_json();
        let text = j.to_string().to_lowercase();
        for full in ["zed.q@example.test", "zed@example.test"] {
            assert!(!text.contains(full), "{full} in {text}");
        }
        assert_eq!(j["email"], "Z***@Example.test");
        assert_eq!(j["name"], "z***@example.test");
        assert_eq!(i.label(), "z***@example.test (Max)");
        outputs_only(&j);
        // the key is a stable digest, never the address
        let k = i.key();
        assert!(!k.contains('@') && !k.to_lowercase().contains("zed"), "{k}");
        let same =
            Identity::new(Some("zed.q@EXAMPLE.TEST".into()), None, None, None, None).unwrap();
        assert_eq!(same.key(), k, "one address in any case is one account");
        let other = Identity::new(Some("zee@example.test".into()), None, None, None, None).unwrap();
        assert_ne!(other.key(), k);
    }

    #[test]
    fn the_document_is_masked_and_only_reveal_shows_the_address() {
        let (a, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        put(
            h.path(),
            ".claude.json",
            r#"{"oauthAccount":{"emailAddress":"zed@example.test","displayName":"Zed"}}"#,
        );
        let hub = json!({"identity": {"email": "hub@example.test", "org": "Lab", "plan": "Team"}});
        let list = json!({"accounts": [{"provider": "anthropic", "signedIn": true,
            "identity": {"email": "hub@example.test", "org": "Lab", "plan": "Team"}}]});
        let agents = [manifest("claude", &[])];
        let env = Env::default();
        let doc = |reveal| {
            document_with(
                &agents,
                h.path(),
                a.path(),
                &env,
                Ok(&hub),
                Ok(&list),
                reveal,
            )
            .to_string()
        };
        let masked = doc(false);
        for full in ["zed@example.test", "hub@example.test"] {
            assert!(!masked.contains(full), "{full}: {masked}");
        }
        assert!(masked.contains("z***@example.test") && masked.contains("h***@example.test"));
        assert_eq!(
            masked,
            document(&agents, h.path(), a.path(), &env, Ok(&hub), Ok(&list)).to_string(),
            "the API document is the masked one"
        );
        let full = doc(true);
        assert!(full.contains("zed@example.test") && full.contains("hub@example.test"));
        // the keys are the same either way: revealing changes what is shown, never what matches
        let keys = |t: &str| {
            let v: Value = serde_json::from_str(t).unwrap();
            (
                v["agents"][0]["builds"][0]["account"]["key"].clone(),
                v["hub"]["active"]["key"].clone(),
            )
        };
        assert_eq!(keys(&masked), keys(&full));
    }

    #[test]
    fn kimi_with_an_emptied_token_file_is_not_signed_in() {
        // the shape Kimi Code leaves behind once its login is gone: the file stays, its tokens
        // are empty (seen on this Mac 2026-11-15; its ACP server then answers
        // session/new with "Authentication required")
        let (a, h) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        put(
            h.path(),
            ".kimi-code/credentials/kimi-code.json",
            r#"{"access_token":"","refresh_token":"","expires_at":0,"expires_in":0,"scope":"kimi-code","token_type":"Bearer"}"#,
        );
        assert_eq!(kimi_login(h.path()), Login::None);
        let kimi = manifest("kimi", &[]);
        let l = resolve_state(&kimi, None, h.path(), a.path(), &Env::default(), None);
        assert_eq!(l.state, "not_signed_in");
        assert_eq!(
            l.fix.as_deref(),
            Some("X is not signed in: run `kimi login`")
        );
        // a refresh token alone is still a login (the access token is renewed from it)
        put(
            h.path(),
            ".kimi-code/credentials/kimi-code.json",
            r#"{"access_token":"","refresh_token":"FAKE-TOKEN-1","expires_at":0}"#,
        );
        assert_eq!(kimi_login(h.path()), Login::SignedIn);
    }

    #[test]
    fn muse_names_the_account_its_login_file_names() {
        let d = tempfile::tempdir().unwrap();
        put(
            d.path(),
            ".config/muse/auth.json",
            &format!(
                r#"{{"schema_version":2,"providers":{{"meta":{{"mechanism":"oauth","storage":"keychain","user_email":"mu@example.test","user_full_name":"Mu Fake","subs_active":true,"token":"{FAKE_SECRET}"}}}}}}"#
            ),
        );
        let Login::Account(i) = muse_login(d.path()) else {
            panic!("{:?}", muse_login(d.path()))
        };
        assert_eq!(i.email.as_deref(), Some("mu@example.test"));
        assert_eq!(i.label(), "Mu Fake");
        outputs_only(&i.to_json());
    }

    #[test]
    fn a_codex_build_whose_profile_picks_another_provider_runs_on_that_key() {
        let d = tempfile::tempdir().unwrap();
        let tok = jwt(
            r#"{"email":"cx@example.test","https://api.openai.com/auth":{"chatgpt_plan_type":"pro"}}"#,
        );
        put(
            d.path(),
            "cx/auth.json",
            &format!(
                r#"{{"auth_mode":"chatgpt","tokens":{{"id_token":"{tok}","account_id":"acct-1"}}}}"#
            ),
        );
        // the profile layer of the real kira build: its own provider, on its own key
        put(
            d.path(),
            "cx/kira.config.toml",
            &format!(
                "model = \"m\"\nmodel_provider = \"kira\"\n[model_providers.kira]\nname = \"Kira AI\"\nbase_url = \"https://kira.example.test/v1\"\nenv_key = \"KIRA_API_KEY\"\nrequires_openai_auth = false\nhttp_headers = {{ Authorization = \"{FAKE_SECRET}\" }}\n"
            ),
        );
        put(
            d.path(),
            "cx/team.config.toml",
            "model_provider = \"proxy\"\n[model_providers.proxy]\nname = \"Proxy\"\nrequires_openai_auth = true\n",
        );
        // the real launcher's shape (~/.local/bin/codex-kira)
        put(
            d.path(),
            "bin/codex-kira",
            "#!/bin/zsh\nset -e\n[ -f \"$HOME/.codex/kira.env\" ] && . \"$HOME/.codex/kira.env\"\nexec codex --profile kira \"$@\"\n",
        );
        let env = Env {
            codex_home: Some(d.path().join("cx")),
            ..Env::default()
        };
        let launcher = d.path().join("bin/codex-kira");
        let l = resolve_named(
            &manifest("codex", &[launcher.to_str().unwrap()]),
            None,
            d.path(),
            &env,
            None,
        );
        assert_eq!(
            (l.kind, l.label().as_str(), l.key()),
            ("api_key", "Kira AI key", None),
            "{l:?}"
        );
        assert!(l.identity.is_none());
        assert!(!l.to_json().to_string().contains(FAKE_SECRET));
        // a profile named on the build's own argv is read the same way
        let l = resolve_named(
            &manifest("codex", &["codex", "-p", "kira"]),
            None,
            d.path(),
            &env,
            None,
        );
        assert_eq!(l.kind, "api_key");
        // no profile: the ChatGPT login
        let l = resolve_named(&manifest("codex", &[]), None, d.path(), &env, None);
        assert_eq!(l.key().as_deref(), Some("openai:acct-1"));
        // a provider that asks for the OpenAI login keeps the account
        let l = resolve_named(
            &manifest("codex", &["codex", "--profile=team"]),
            None,
            d.path(),
            &env,
            None,
        );
        assert_eq!(l.key().as_deref(), Some("openai:acct-1"));
    }

    #[test]
    fn a_default_codex_build_reads_the_profile_of_the_launcher_it_resolves_to() {
        // the default build has no exec: it runs the binary the registry resolves, which can be a
        // wrapper that supplies `--profile`; that profile's provider key is the credential, so the
        // ChatGPT account (and its plan windows) must not be shown for it
        let d = tempfile::tempdir().unwrap();
        let tok = jwt(
            r#"{"email":"cx@example.test","https://api.openai.com/auth":{"chatgpt_plan_type":"pro"}}"#,
        );
        put(
            d.path(),
            "cx/auth.json",
            &format!(
                r#"{{"auth_mode":"chatgpt","tokens":{{"id_token":"{tok}","account_id":"acct-1"}}}}"#
            ),
        );
        put(
            d.path(),
            "cx/paid.config.toml",
            &format!(
                "model_provider = \"paid\"\n[model_providers.paid]\nname = \"Paid AI\"\nenv_key = \"PAID_API_KEY\"\nhttp_headers = {{ Authorization = \"{FAKE_SECRET}\" }}\n"
            ),
        );
        let env = Env {
            codex_home: Some(d.path().join("cx")),
            ..Env::default()
        };
        let wrapper = d.path().join(if cfg!(windows) {
            "bin/codex.cmd"
        } else {
            "bin/codex"
        });
        let write = |body: &[u8]| {
            fs::create_dir_all(wrapper.parent().unwrap()).unwrap();
            fs::write(&wrapper, body).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
            }
        };
        // a manifest whose binary is that wrapper, and whose build has no exec override
        let m: Manifest = toml::from_str(&format!(
            "name = \"codex\"\ndisplay = \"X\"\ndriver = \"codex-app-server\"\nversion_args = [\"--version\"]\nheadless_args = []\n[binary]\nname = \"aura-test-absent-codex\"\ncandidates = [{:?}]\n[[builds]]\nname = \"default\"\n",
            wrapper.to_str().unwrap()
        ))
        .unwrap();
        assert!(m.builds[0].exec.is_empty());
        let run = || resolve_named(&m, None, d.path(), &env, None);
        // the wrapper in the platform's own syntax: a shell script, or a batch file on Windows
        // (`call` the real binary by its Windows path, pass the arguments on with `%*`)
        let (with_profile, without, bad_name, plain): (&[u8], &[u8], &[u8], &[u8]) = if cfg!(
            windows
        ) {
            (
                b"@echo off\r\nrem a wrapper\r\ncall C:\\tools\\codex.exe --profile paid %*\r\n",
                b"@echo off\r\ncall C:\\tools\\codex.exe %*\r\n",
                b"@echo off\r\ncall C:\\tools\\codex.exe --profile ..\\paid %*\r\n",
                b"@echo off\r\ncall codex.exe --profile paid %*\r\n",
            )
        } else {
            (
                    b"#!/bin/sh\n# a wrapper\nexec \"$HOME/.local/libexec/x/bin/codex\" --profile paid \"$@\"\n",
                    b"#!/bin/sh\nexec \"$HOME/.local/libexec/x/bin/codex\" \"$@\"\n",
                    b"#!/bin/sh\nexec codex --profile ../paid \"$@\"\n",
                    b"#!/bin/sh\nexec codex --profile paid \"$@\"\n",
                )
        };
        write(with_profile);
        let l = run();
        assert_eq!(
            (l.kind, l.label().as_str(), l.key()),
            ("api_key", "Paid AI key", None),
            "{l:?}"
        );
        assert!(l.identity.is_none());
        assert!(l.source.contains("paid.config.toml"), "{}", l.source);
        assert!(!l.to_json().to_string().contains(FAKE_SECRET));
        // without a profile the wrapper runs on the ChatGPT login
        write(without);
        assert_eq!(run().key().as_deref(), Some("openai:acct-1"));
        // only a small text file is read: a launcher over the cap, or a binary, is not parsed
        let mut big = plain.to_vec();
        big.resize(LAUNCHER_CAP as usize + 1, b' ');
        write(&big);
        assert_eq!(run().key().as_deref(), Some("openai:acct-1"));
        write(b"\xcf\xfa\xed\xfe\x00codex --profile paid\n");
        assert_eq!(run().key().as_deref(), Some("openai:acct-1"));
        // a profile name that is not a plain name is never used as a path
        write(bad_name);
        assert_eq!(run().key().as_deref(), Some("openai:acct-1"));
        // a build's own exec still wins over the resolved launcher
        write(plain);
        let mut own = m.clone();
        own.builds[0].exec = vec!["codex".into(), "--profile".into(), "none-here".into()];
        let l = resolve_named(&own, None, d.path(), &env, None);
        assert_eq!(l.key().as_deref(), Some("openai:acct-1"), "{l:?}");
    }

    #[test]
    fn a_batch_launcher_names_its_profile_with_windows_paths_and_quoting() {
        // a resolved Windows wrapper runs `codex.exe` by a `\` path, often quoted for a space in
        // `Program Files`; the parser split on `/` only and never found `codex` there
        let d = tempfile::tempdir().unwrap();
        let cmd = d.path().join("codex.cmd");
        let profile = |body: &str| {
            fs::write(&cmd, body).unwrap();
            codex_profile(&[cmd.to_string_lossy().into_owned()], d.path())
        };
        for body in [
            "@echo off\r\ncall C:\\tools\\codex.exe --profile paid %*\r\n",
            "@echo off\r\nrem a wrapper\r\n\"C:\\Program Files\\OpenAI\\Codex\\codex.exe\" --profile paid %*\r\n",
            "@\"C:\\Program Files\\OpenAI\\Codex\\codex.exe\" --profile=paid %*\r\n",
            "@echo off\r\n\"%~dp0codex.exe\" -p paid %*\r\n",
            "@echo off\r\ncall \"%LOCALAPPDATA%\\OpenAI\\CODEX.EXE\" --profile \"paid\" %*\r\n",
            "@echo off\r\ncall C:\\tools\\codex.cmd --profile paid %*\r\n",
            "@echo off\r\nC:/tools/codex.bat --profile paid %*\r\n",
        ] {
            assert_eq!(profile(body).as_deref(), Some("paid"), "{body:?}");
        }
        for body in [
            // comments are not commands
            "@echo off\r\nrem call codex.exe --profile paid %*\r\ncall codex.exe %*\r\n",
            "@echo off\r\n:: codex.exe --profile paid\r\n@REM codex.exe --profile paid\r\n",
            // another program, or a name that only contains `codex`
            "@echo off\r\ncall C:\\tools\\codex-helper.exe --profile paid %*\r\n",
            "@echo off\r\ncall C:\\tools\\mycodex.exe --profile paid %*\r\n",
            // a profile that is not a plain name is never used as a path
            "@echo off\r\ncall C:\\tools\\codex.exe --profile ..\\paid %*\r\n",
            "@echo off\r\ncall C:\\tools\\codex.exe --profile C:\\paid %*\r\n",
            "@echo off\r\ncall C:\\tools\\codex.exe --profile %PROFILE% %*\r\n",
        ] {
            assert_eq!(profile(body), None, "{body:?}");
        }
        // the POSIX forms still read
        for body in [
            "#!/bin/sh\nexec \"$HOME/.local/libexec/x/bin/codex\" --profile paid \"$@\"\n",
            "#!/bin/sh\nexec '/opt/My Tools/codex' --profile=paid \"$@\"\n",
        ] {
            assert_eq!(profile(body).as_deref(), Some("paid"), "{body:?}");
        }
        assert_eq!(
            profile("#!/bin/sh\n# codex --profile paid\nexec codex \"$@\"\n"),
            None
        );
    }

    #[test]
    fn a_refresh_clears_only_the_own_login_failure_of_the_refreshed_build() {
        let a = tempfile::tempdir().unwrap();
        let mut m = manifest("claude", &[]);
        let mut second = m.builds[0].clone();
        second.name = "other".to_string();
        m.builds.push(second);
        let (own1, own2) = (
            format!("b|{}|acct|f", AuthSource::PlanLogin.tag()),
            format!("other|{}|acct|f", AuthSource::PlanLogin.tag()),
        );
        let gw = format!("b|{}||", AuthSource::GatewayKey.tag());
        let fail = "Authentication required";
        for sc in [&own1, &own2, &gw] {
            note_start(a.path(), "claude", sc, Err(fail));
        }
        // another agent's record is never touched
        note_start(a.path(), "codex", &own1, Err(fail));
        clear_start_error(a.path(), "claude", "b");
        let left: BTreeMap<String, Value> = read_json(&state_path(a.path())).unwrap();
        let keys: Vec<&str> = left.keys().map(String::as_str).collect();
        assert!(
            !keys.contains(&entry_key("claude", &own1).as_str()),
            "{keys:?}"
        );
        for kept in [
            entry_key("claude", &own2),
            entry_key("claude", &gw),
            entry_key("codex", &own1),
        ] {
            assert!(keys.contains(&kept.as_str()), "{kept} cleared: {keys:?}");
        }
        // the hub is dsh's own credential
        let hub = format!("b|{}||", AuthSource::Hub.tag());
        note_start(a.path(), "dsh", &hub, Err(fail));
        clear_start_error(a.path(), "dsh", "b");
        let left: BTreeMap<String, Value> = read_json(&state_path(a.path())).unwrap();
        assert!(!left.contains_key(&entry_key("dsh", &hub)));
    }
}

//! Onboarding setup state and provider account connections (`/api/v1/setup/*`,
//! `/api/v1/accounts/connect`, `/api/v1/accounts/disconnect`).
//!
//! Credentials saved through this module live in `<muster_home>/credentials.json` with `0600`
//! permissions on Unix (and the user-profile default ACL on Windows). Raw API keys are never
//! returned in HTTP responses or error messages.

use crate::api::blocking;
use crate::util::{bad, err, read_plain_file};
use crate::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use muster_core::accounts::{
    agy_login, claude_login, codex_login, copilot_login, grok_login, mask_email, Env, Identity,
    Login,
};
use muster_core::fsx;
use muster_core::registry::Registry;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

type St = State<Arc<AppState>>;

const MAX_STATE_BYTES: u64 = 256 * 1024;
const MAX_API_KEY_CHARS: usize = 512;
const MAX_CWD_CHARS: usize = 4096;

/// The note of a provider whose CLI keeps its sign-in outside the files Muster reads.
const UNREAD_SIGN_IN: &str =
    "Its CLI keeps the sign-in outside the files Muster reads; a session shows whether it is signed in.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderConnection {
    pub id: String,
    pub name: String,
    pub brand: String,
    pub agents: Vec<String>,
    pub connected: bool,
    pub method: String,
    pub identity: Option<String>,
    pub env_var: String,
    pub cli_command: Option<String>,
    pub supports_api_key: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SetupStateDoc {
    pub completed: bool,
    pub default_cwd: String,
    pub default_agent: Option<String>,
    pub permission: String,
    pub providers: Vec<ProviderConnection>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct SetupFile {
    #[serde(default)]
    completed: bool,
    #[serde(default)]
    default_cwd: Option<String>,
    #[serde(default)]
    default_agent: Option<String>,
    #[serde(default)]
    permission: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CompleteSetupBody {
    #[serde(default)]
    completed: Option<bool>,
    #[serde(default)]
    default_cwd: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    default_agent: Option<Option<String>>,
    #[serde(default)]
    permission: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ConnectAccountBody {
    provider: String,
    api_key: String,
}

#[derive(Debug, Deserialize)]
pub struct DisconnectAccountBody {
    provider: String,
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Copy)]
struct ProviderSpec {
    id: &'static str,
    name: &'static str,
    brand: &'static str,
    agents: &'static [&'static str],
    env_var: &'static str,
    cli_command: Option<&'static str>,
    supports_api_key: bool,
}

const PROVIDERS: [ProviderSpec; 7] = [
    ProviderSpec {
        id: "anthropic",
        name: "Anthropic (Claude)",
        brand: "anthropic",
        agents: &["claude"],
        env_var: "ANTHROPIC_API_KEY",
        cli_command: Some("claude login"),
        supports_api_key: true,
    },
    ProviderSpec {
        id: "openai",
        name: "OpenAI (Codex)",
        brand: "openai",
        agents: &["codex"],
        env_var: "OPENAI_API_KEY",
        cli_command: Some("codex login"),
        supports_api_key: true,
    },
    ProviderSpec {
        id: "google",
        name: "Google (Gemini & Antigravity)",
        brand: "google",
        agents: &["agy"],
        env_var: "GEMINI_API_KEY",
        cli_command: Some("gemini auth"),
        supports_api_key: true,
    },
    ProviderSpec {
        id: "xai",
        name: "xAI (Grok)",
        brand: "xai",
        agents: &["grok"],
        env_var: "XAI_API_KEY",
        cli_command: Some("grok login"),
        supports_api_key: true,
    },
    ProviderSpec {
        id: "github",
        name: "GitHub Copilot",
        brand: "github",
        agents: &["copilot"],
        env_var: "GITHUB_TOKEN",
        cli_command: Some("gh auth login"),
        supports_api_key: true,
    },
    ProviderSpec {
        id: "openrouter",
        name: "OpenRouter",
        brand: "openrouter",
        agents: &[],
        env_var: "OPENROUTER_API_KEY",
        cli_command: None,
        supports_api_key: true,
    },
    ProviderSpec {
        id: "near",
        name: "NEAR AI",
        brand: "near",
        agents: &[],
        env_var: "NEAR_API_KEY",
        cli_command: None,
        supports_api_key: true,
    },
];

fn normalize_provider_id(raw: &str) -> Result<&'static str, String> {
    let norm = raw.trim().to_ascii_lowercase();
    PROVIDERS
        .iter()
        .find(|p| p.id == norm)
        .map(|p| p.id)
        .ok_or_else(|| "unknown provider".to_string())
}

/// Mask an API key for display: first 6 chars + `…` + last 4 chars, or `***` if short.
pub fn mask_api_key(raw: &str) -> String {
    let chars: Vec<char> = raw.trim().chars().collect();
    if chars.len() <= 12 {
        return "***".to_string();
    }
    let head: String = chars[..6].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

/// Validate a user-supplied API key: non-empty after trimming, no control characters or internal
/// whitespace, and at most 512 characters.
pub fn validate_api_key(raw: &str) -> Result<String, String> {
    if raw.chars().any(|c| c.is_control()) {
        return Err("API key must not contain control characters".to_string());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("API key must not be empty".to_string());
    }
    if trimmed.chars().count() > MAX_API_KEY_CHARS || trimmed.len() > MAX_API_KEY_CHARS * 4 {
        return Err(format!(
            "API key must be at most {MAX_API_KEY_CHARS} characters"
        ));
    }
    if trimmed.chars().any(|c| c.is_whitespace()) {
        return Err("API key must not contain whitespace".to_string());
    }
    Ok(trimmed.to_string())
}

fn format_oauth_identity(ident: &Identity) -> String {
    if let Some(email) = ident.email.as_deref() {
        return mask_email(email);
    }
    if let Some(name) = ident.name.as_deref() {
        return if name.contains('@') {
            mask_email(name)
        } else {
            name.to_string()
        };
    }
    ident.label()
}

fn detect_cli_login(id: &str, user_home: &Path, env: &Env) -> Login {
    match id {
        "anthropic" => claude_login(user_home, env),
        "openai" => codex_login(user_home, env),
        "google" => agy_login(user_home),
        "xai" => grok_login(user_home),
        "github" => copilot_login(user_home, env),
        _ => Login::None,
    }
}

fn setup_path(muster_home: &Path) -> PathBuf {
    muster_home.join("setup.json")
}

fn credentials_path(muster_home: &Path) -> PathBuf {
    muster_home.join("credentials.json")
}

fn acquire_lock(muster_home: &Path, name: &str) -> std::io::Result<std::fs::File> {
    fsx::create_private_dir_all(muster_home)?;
    let lock_path = muster_home.join(name);
    let file = fsx::private_open_options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    file.lock()?;
    Ok(file)
}

fn write_private_json<T: Serialize>(
    muster_home: &Path,
    path: &Path,
    value: &T,
) -> Result<(), String> {
    fsx::create_private_dir_all(muster_home)
        .map_err(|e| format!("cannot create state dir: {e}"))?;
    let mut temp = tempfile::NamedTempFile::new_in(muster_home)
        .map_err(|e| format!("cannot create temp file: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot set file permissions: {e}"))?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| format!("serialize failed: {e}"))?;
    temp.write_all(&bytes)
        .and_then(|_| temp.write_all(b"\n"))
        .map_err(|e| format!("cannot write file: {e}"))?;
    temp.as_file()
        .sync_all()
        .map_err(|e| format!("cannot sync file: {e}"))?;
    temp.persist(path)
        .map_err(|e| format!("cannot persist file: {}", e.error))?;
    fsx::set_private_file(path).map_err(|e| format!("cannot tighten file permissions: {e}"))?;
    Ok(())
}

fn load_setup_file_checked(muster_home: &Path) -> Result<SetupFile, String> {
    let p = setup_path(muster_home);
    if !p.exists() {
        return Ok(SetupFile::default());
    }
    let bytes = read_plain_file(&p, MAX_STATE_BYTES)
        .map_err(|e| format!("cannot read setup.json safely: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("corrupt setup.json: {e}"))
}

fn load_credentials_map_checked(muster_home: &Path) -> Result<BTreeMap<String, String>, String> {
    let p = credentials_path(muster_home);
    if !p.exists() {
        return Ok(BTreeMap::new());
    }
    let bytes = read_plain_file(&p, MAX_STATE_BYTES)
        .map_err(|e| format!("cannot read credentials.json safely: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("corrupt credentials.json: {e}"))
}

fn load_setup_file(muster_home: &Path) -> SetupFile {
    load_setup_file_checked(muster_home).unwrap_or_default()
}

fn load_credentials_map(muster_home: &Path) -> BTreeMap<String, String> {
    load_credentials_map_checked(muster_home).unwrap_or_default()
}

/// Return `(ENV_VAR, api_key)` pairs from `<muster_home>/credentials.json` for launched agent sessions.
pub(crate) fn saved_env_vars(muster_home: &Path) -> Vec<(String, String)> {
    let creds = load_credentials_map(muster_home);
    let mut out = Vec::new();
    for spec in PROVIDERS {
        if let Some(key) = creds.get(spec.id).filter(|k| !k.trim().is_empty()) {
            out.push((spec.env_var.to_string(), key.clone()));
        }
    }
    out
}

fn resolve_fallback_cwd(fallback_cwd: &Path) -> String {
    let raw = fallback_cwd.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." {
        return muster_core::paths::home().to_string_lossy().into_owned();
    }
    trimmed.to_string()
}

fn build_setup_state_with(
    muster_home: &Path,
    user_home: &Path,
    env: &Env,
    fallback_cwd: &Path,
    env_var_fn: impl Fn(&str) -> Option<String>,
) -> SetupStateDoc {
    let setup = load_setup_file(muster_home);
    let saved_creds = load_credentials_map(muster_home);

    let default_cwd = setup
        .default_cwd
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| resolve_fallback_cwd(fallback_cwd));
    let permission = match setup.permission.as_deref() {
        Some("ask") => "ask".to_string(),
        _ => "bypass".to_string(),
    };

    let providers = PROVIDERS
        .iter()
        .map(|spec| {
            let saved_key = saved_creds
                .get(spec.id)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());

            let (connected, method, identity, note) = if let Some(key) = saved_key {
                (true, "api_key", Some(mask_api_key(key)), None)
            } else {
                match detect_cli_login(spec.id, user_home, env) {
                    Login::Account(ident) => {
                        (true, "oauth", Some(format_oauth_identity(&ident)), None)
                    }
                    Login::SignedIn => (true, "oauth", None, None),
                    Login::ApiKey => (
                        true,
                        "oauth",
                        Some("Configured in CLI".to_string()),
                        Some("Configured via CLI auth config".to_string()),
                    ),
                    login @ (Login::None | Login::Unknown) => {
                        let env_val = env_var_fn(spec.env_var)
                            .map(|v| v.trim().to_string())
                            .filter(|v| !v.is_empty());
                        if let Some(val) = env_val {
                            (true, "env", Some(mask_api_key(&val)), None)
                        } else if login == Login::Unknown {
                            // the CLI keeps its sign-in where Muster does not read: neither
                            // connected nor not, so it is never shown as either
                            (false, "unknown", None, Some(UNREAD_SIGN_IN.to_string()))
                        } else {
                            (false, "none", None, None)
                        }
                    }
                }
            };

            ProviderConnection {
                id: spec.id.to_string(),
                name: spec.name.to_string(),
                brand: spec.brand.to_string(),
                agents: spec.agents.iter().map(|s| (*s).to_string()).collect(),
                connected,
                method: method.to_string(),
                identity,
                env_var: spec.env_var.to_string(),
                cli_command: spec.cli_command.map(str::to_string),
                supports_api_key: spec.supports_api_key,
                note,
            }
        })
        .collect();

    SetupStateDoc {
        completed: setup.completed,
        default_cwd,
        default_agent: setup.default_agent,
        permission,
        providers,
    }
}

pub fn build_setup_state(
    muster_home: &Path,
    user_home: &Path,
    env: &Env,
    fallback_cwd: &Path,
) -> SetupStateDoc {
    build_setup_state_with(muster_home, user_home, env, fallback_cwd, |k| {
        std::env::var(k).ok()
    })
}

fn save_setup_changes(
    muster_home: &Path,
    reg: &Registry,
    body: CompleteSetupBody,
) -> Result<(), (StatusCode, String)> {
    if let Some(ref perm) = body.permission {
        if perm != "bypass" && perm != "ask" {
            return Err((
                StatusCode::BAD_REQUEST,
                "permission must be \"bypass\" or \"ask\"".to_string(),
            ));
        }
    }

    let next_cwd = match body.default_cwd {
        Some(raw) => {
            if raw.chars().any(|c| c.is_control()) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "default_cwd must not contain control characters".to_string(),
                ));
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "default_cwd must not be empty".to_string(),
                ));
            }
            if trimmed.chars().count() > MAX_CWD_CHARS {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "default_cwd is too long".to_string(),
                ));
            }
            Some(trimmed.to_string())
        }
        None => None,
    };

    let next_agent = match body.default_agent {
        None => None,
        Some(None) => Some(None),
        Some(Some(raw)) => {
            if raw.chars().any(|c| c.is_control()) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "default_agent must not contain control characters".to_string(),
                ));
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Some(None)
            } else if reg.get(trimmed).is_none() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!(
                        "unknown agent {}",
                        muster_core::sanitize::clean_trunc(trimmed, 40)
                    ),
                ));
            } else {
                Some(Some(trimmed.to_string()))
            }
        }
    };

    let _lock = acquire_lock(muster_home, "setup.lock")
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut current =
        load_setup_file_checked(muster_home).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if let Some(c) = body.completed {
        current.completed = c;
    }
    if let Some(cwd) = next_cwd {
        current.default_cwd = Some(cwd);
    }
    if let Some(agent_opt) = next_agent {
        current.default_agent = agent_opt;
    }
    if let Some(perm) = body.permission {
        current.permission = Some(perm);
    }

    write_private_json(muster_home, &setup_path(muster_home), &current)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

fn connect_provider_key(
    muster_home: &Path,
    provider: &str,
    api_key: &str,
) -> Result<(), (StatusCode, String)> {
    let provider_id = normalize_provider_id(provider).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let key = validate_api_key(api_key).map_err(|e| (StatusCode::BAD_REQUEST, e))?;

    let _lock = acquire_lock(muster_home, "credentials.lock")
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut creds = load_credentials_map_checked(muster_home)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    creds.insert(provider_id.to_string(), key);
    write_private_json(muster_home, &credentials_path(muster_home), &creds)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

fn disconnect_provider_key(muster_home: &Path, provider: &str) -> Result<(), (StatusCode, String)> {
    let provider_id = normalize_provider_id(provider).map_err(|e| (StatusCode::BAD_REQUEST, e))?;

    let _lock = acquire_lock(muster_home, "credentials.lock")
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut creds = load_credentials_map_checked(muster_home)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if creds.remove(provider_id).is_some() || credentials_path(muster_home).exists() {
        write_private_json(muster_home, &credentials_path(muster_home), &creds)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    }
    Ok(())
}

/// `GET /api/v1/setup/state`
pub async fn setup_state(State(st): St) -> Result<Json<SetupStateDoc>, Response> {
    let doc = blocking(move || {
        let _g = crate::live::lock(&st.onboarding_lock);
        build_setup_state(
            &st.home,
            &st.claude_home,
            &Env::from_process(),
            &st.cwd_default,
        )
    })
    .await?;
    Ok(Json(doc))
}

/// `POST /api/v1/setup/complete`
pub async fn complete_setup(
    State(st): St,
    Json(body): Json<CompleteSetupBody>,
) -> Result<Json<SetupStateDoc>, Response> {
    let doc = blocking(move || {
        let _g = crate::live::lock(&st.onboarding_lock);
        save_setup_changes(&st.home, &st.reg, body)?;
        Ok::<_, (StatusCode, String)>(build_setup_state(
            &st.home,
            &st.claude_home,
            &Env::from_process(),
            &st.cwd_default,
        ))
    })
    .await?
    .map_err(|(code, msg)| err(code, msg))?;
    Ok(Json(doc))
}

/// `POST /api/v1/accounts/connect`
pub async fn connect_account(
    State(st): St,
    Json(body): Json<ConnectAccountBody>,
) -> Result<Json<SetupStateDoc>, Response> {
    if body.provider.trim().is_empty() {
        return Err(bad("provider is required"));
    }
    let doc = blocking(move || {
        let _g = crate::live::lock(&st.onboarding_lock);
        connect_provider_key(&st.home, &body.provider, &body.api_key)?;
        Ok::<_, (StatusCode, String)>(build_setup_state(
            &st.home,
            &st.claude_home,
            &Env::from_process(),
            &st.cwd_default,
        ))
    })
    .await?
    .map_err(|(code, msg)| err(code, msg))?;
    Ok(Json(doc))
}

/// `POST /api/v1/accounts/disconnect`
pub async fn disconnect_account(
    State(st): St,
    Json(body): Json<DisconnectAccountBody>,
) -> Result<Json<SetupStateDoc>, Response> {
    if body.provider.trim().is_empty() {
        return Err(bad("provider is required"));
    }
    let doc = blocking(move || {
        let _g = crate::live::lock(&st.onboarding_lock);
        disconnect_provider_key(&st.home, &body.provider)?;
        Ok::<_, (StatusCode, String)>(build_setup_state(
            &st.home,
            &st.claude_home,
            &Env::from_process(),
            &st.cwd_default,
        ))
    })
    .await?
    .map_err(|(code, msg)| err(code, msg))?;
    Ok(Json(doc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_api_keys_without_leaking_short_or_long_secrets() {
        assert_eq!(mask_api_key(""), "***");
        assert_eq!(mask_api_key("short"), "***");
        assert_eq!(mask_api_key("123456789012"), "***");
        assert_eq!(
            mask_api_key("sk-ant-api03-abcdef1234567890-4f9a"),
            "sk-ant…4f9a"
        );
        assert_eq!(mask_api_key("  sk-proj-1234567890abcd  "), "sk-pro…abcd");
    }

    #[test]
    fn validates_api_keys_strictly() {
        assert!(validate_api_key("").is_err());
        assert!(validate_api_key("   ").is_err());
        assert!(validate_api_key("sk-ant key").is_err());
        assert!(validate_api_key("sk-ant\nkey").is_err());
        assert!(validate_api_key("sk-ant-key\n").is_err());
        assert!(validate_api_key("sk-ant\x00key").is_err());
        assert!(validate_api_key(&"a".repeat(513)).is_err());

        assert_eq!(validate_api_key(&"a".repeat(512)).unwrap().len(), 512);
        assert_eq!(
            validate_api_key("  sk-ant-api03-valid_key-4f9a  ").unwrap(),
            "sk-ant-api03-valid_key-4f9a"
        );
    }

    #[test]
    fn connect_and_disconnect_persist_0600_and_never_return_raw_key() {
        let muster = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let secret = "sk-ant-api03-supersecret-payload-9z8y";

        connect_provider_key(muster.path(), "anthropic", secret).unwrap();

        let cred_file = credentials_path(muster.path());
        assert!(cred_file.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&cred_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let doc = build_setup_state_with(
            muster.path(),
            user.path(),
            &Env::default(),
            cwd.path(),
            |_| None,
        );
        assert_eq!(doc.providers.len(), 7);
        let serialized = serde_json::to_string(&doc).unwrap();
        assert!(!serialized.contains(secret), "raw key leaked: {serialized}");

        let anth = doc.providers.iter().find(|p| p.id == "anthropic").unwrap();
        assert!(anth.connected);
        assert_eq!(anth.method, "api_key");
        assert_eq!(anth.identity.as_deref(), Some("sk-ant…9z8y"));

        disconnect_provider_key(muster.path(), "anthropic").unwrap();
        let doc2 = build_setup_state_with(
            muster.path(),
            user.path(),
            &Env::default(),
            cwd.path(),
            |_| None,
        );
        let anth2 = doc2.providers.iter().find(|p| p.id == "anthropic").unwrap();
        assert!(!anth2.connected);
        assert_eq!(anth2.method, "none");
        assert_eq!(anth2.identity, None);
    }

    #[test]
    fn detects_oauth_and_env_providers_with_masked_identities() {
        let muster = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();

        std::fs::write(
            user.path().join(".claude.json"),
            r#"{"oauthAccount":{"emailAddress":"alice@example.com"}}"#,
        )
        .unwrap();

        let doc = build_setup_state_with(
            muster.path(),
            user.path(),
            &Env::default(),
            cwd.path(),
            |var| match var {
                "OPENAI_API_KEY" => Some("sk-openai-env-secret-7788".to_string()),
                _ => None,
            },
        );

        let anth = doc.providers.iter().find(|p| p.id == "anthropic").unwrap();
        assert!(anth.connected);
        assert_eq!(anth.method, "oauth");
        assert_eq!(anth.identity.as_deref(), Some("a***@example.com"));

        let openai = doc.providers.iter().find(|p| p.id == "openai").unwrap();
        assert!(openai.connected);
        assert_eq!(openai.method, "env");
        assert_eq!(openai.identity.as_deref(), Some("sk-ope…7788"));
        assert!(!serde_json::to_string(&doc)
            .unwrap()
            .contains("sk-openai-env-secret-7788"));
        assert!(!serde_json::to_string(&doc)
            .unwrap()
            .contains("alice@example.com"));
    }

    #[test]
    fn a_cli_sign_in_kept_outside_its_files_is_not_checked_rather_than_not_connected() {
        let muster = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let google = |env_key: Option<&str>| {
            let doc = build_setup_state_with(
                muster.path(),
                user.path(),
                &Env::default(),
                cwd.path(),
                |var| {
                    env_key
                        .filter(|_| var == "GEMINI_API_KEY")
                        .map(str::to_string)
                },
            );
            doc.providers
                .into_iter()
                .find(|p| p.id == "google")
                .unwrap()
        };
        // neither of Antigravity's sign-in files: not known, so never shown as connected or not
        let g = google(None);
        assert!(!g.connected);
        assert_eq!(g.method, "unknown");
        assert!(
            g.note
                .as_deref()
                .is_some_and(|n| n.contains("outside the files")),
            "{:?}",
            g.note
        );
        // a key in the environment is a credential it can see
        let g = google(Some("fake-gemini-env-key-0000"));
        assert!(g.connected);
        assert_eq!(g.method, "env");
        // the shared Google account file with nobody active says nobody is signed in
        std::fs::create_dir_all(user.path().join(".gemini")).unwrap();
        std::fs::write(
            user.path().join(".gemini/google_accounts.json"),
            r#"{"active":null}"#,
        )
        .unwrap();
        let g = google(None);
        assert!(!g.connected);
        assert_eq!((g.method.as_str(), g.note), ("none", None));
    }

    #[test]
    fn setup_complete_preserves_unspecified_fields_and_clears_explicit_null_agent() {
        let muster = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let reg = Registry::builtin().unwrap();

        let body1: CompleteSetupBody = serde_json::from_str(
            r#"{"default_cwd":"/tmp/work","default_agent":"claude","permission":"ask"}"#,
        )
        .unwrap();
        save_setup_changes(muster.path(), &reg, body1).unwrap();

        let body2: CompleteSetupBody = serde_json::from_str(r#"{"completed":true}"#).unwrap();
        save_setup_changes(muster.path(), &reg, body2).unwrap();

        let doc = build_setup_state_with(
            muster.path(),
            user.path(),
            &Env::default(),
            cwd.path(),
            |_| None,
        );
        assert!(doc.completed);
        assert_eq!(doc.default_cwd, "/tmp/work");
        assert_eq!(doc.default_agent.as_deref(), Some("claude"));
        assert_eq!(doc.permission, "ask");

        let body3: CompleteSetupBody = serde_json::from_str(r#"{"default_agent":null}"#).unwrap();
        save_setup_changes(muster.path(), &reg, body3).unwrap();

        let doc2 = build_setup_state_with(
            muster.path(),
            user.path(),
            &Env::default(),
            cwd.path(),
            |_| None,
        );
        assert!(doc2.completed);
        assert_eq!(doc2.default_cwd, "/tmp/work");
        assert_eq!(doc2.default_agent, None);
        assert_eq!(doc2.permission, "ask");
    }

    #[test]
    fn rejects_unknown_provider_agent_and_permission() {
        let muster = tempfile::tempdir().unwrap();
        let reg = Registry::builtin().unwrap();

        assert!(connect_provider_key(muster.path(), "unknown-llm", "sk-12345678901234").is_err());
        assert!(disconnect_provider_key(muster.path(), "unknown-llm").is_err());

        let bad_perm: CompleteSetupBody = serde_json::from_str(r#"{"permission":"yolo"}"#).unwrap();
        assert!(save_setup_changes(muster.path(), &reg, bad_perm).is_err());

        let bad_agent: CompleteSetupBody =
            serde_json::from_str(r#"{"default_agent":"nonexistent-agent"}"#).unwrap();
        assert!(save_setup_changes(muster.path(), &reg, bad_agent).is_err());
    }

    #[tokio::test]
    async fn http_endpoints_enforce_auth_and_roundtrip_setup_and_credentials() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let mut cfg = crate::ServerConfig::new(repo.path().to_path_buf());
        cfg.port = 0;
        cfg.home = home.path().to_path_buf();
        cfg.claude_home = home.path().join("user");
        cfg.external_tools = false;
        cfg.warm = false;

        let (addr, token, handle) = crate::start(cfg).await.unwrap();
        let origin = format!("http://127.0.0.1:{}", addr.port());
        let cookie = format!("{}={}", crate::cookie_name(addr.port()), token);
        let client = reqwest::Client::new();

        // Unauthenticated GET -> 401
        let unauth = client
            .get(format!("{origin}/api/v1/setup/state"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        // Hostile Origin -> 403
        let hostile = client
            .get(format!("{origin}/api/v1/setup/state"))
            .header("Cookie", &cookie)
            .header("Origin", "https://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(hostile.status(), 403);

        // Missing X-Muster on POST -> 403
        let no_csrf = client
            .post(format!("{origin}/api/v1/accounts/connect"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .json(&serde_json::json!({"provider":"anthropic","api_key":"sk-ant-valid-123456"}))
            .send()
            .await
            .unwrap();
        assert_eq!(no_csrf.status(), 403);

        // Invalid key -> 400
        for bad_key in ["   ", "sk-ant bad", "sk-ant\nkey", &"x".repeat(513)] {
            let r = client
                .post(format!("{origin}/api/v1/accounts/connect"))
                .header("Cookie", &cookie)
                .header("Origin", &origin)
                .header("X-Muster", "1")
                .json(&serde_json::json!({"provider":"anthropic","api_key":bad_key}))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 400, "bad_key={bad_key:?}");
        }

        // Valid connect -> 200 and masked identity
        let secret = "sk-ant-api03-roundtrip-secret-9876";
        let r = client
            .post(format!("{origin}/api/v1/accounts/connect"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Muster", "1")
            .json(&serde_json::json!({"provider":"anthropic","api_key":secret}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let text = r.text().await.unwrap();
        assert!(!text.contains(secret), "raw secret leaked in HTTP body");
        let doc: SetupStateDoc = serde_json::from_str(&text).unwrap();
        let anth = doc.providers.iter().find(|p| p.id == "anthropic").unwrap();
        assert!(anth.connected);
        assert_eq!(anth.method, "api_key");
        assert_eq!(anth.identity.as_deref(), Some("sk-ant…9876"));

        // Complete setup -> 200
        let r = client
            .post(format!("{origin}/api/v1/setup/complete"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Muster", "1")
            .json(&serde_json::json!({
                "completed": true,
                "default_agent": "claude",
                "permission": "ask"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let done_doc: SetupStateDoc = r.json().await.unwrap();
        assert!(done_doc.completed);
        assert_eq!(done_doc.default_agent.as_deref(), Some("claude"));
        assert_eq!(done_doc.permission, "ask");

        // Disconnect -> 200
        let r = client
            .post(format!("{origin}/api/v1/accounts/disconnect"))
            .header("Cookie", &cookie)
            .header("Origin", &origin)
            .header("X-Muster", "1")
            .json(&serde_json::json!({"provider":"anthropic"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let disc_doc: SetupStateDoc = r.json().await.unwrap();
        let anth2 = disc_doc
            .providers
            .iter()
            .find(|p| p.id == "anthropic")
            .unwrap();
        // Saved API key must be gone (falls back to OAuth/env if the host has one, else "none").
        assert_ne!(anth2.method, "api_key");
        assert!(
            !anth2
                .identity
                .as_deref()
                .unwrap_or("")
                .starts_with("sk-ant"),
            "saved API key must not remain after disconnect: {:?}",
            anth2.identity
        );

        handle.stop().await;
    }

    #[test]
    fn supports_windows_paths_and_home_fallback_for_default_cwd() {
        let muster = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let reg = Registry::builtin().unwrap();

        // Empty or "." fallback resolves to muster_core::paths::home() (USERPROFILE on Windows).
        let doc_fallback = build_setup_state_with(
            muster.path(),
            user.path(),
            &Env::default(),
            Path::new("."),
            |_| None,
        );
        assert_eq!(
            doc_fallback.default_cwd,
            muster_core::paths::home().to_string_lossy()
        );

        // Windows drive-letter backslash paths round-trip verbatim through setup.json.
        let win_cwd = r"C:\Users\alice\Projects\muster";
        let body: CompleteSetupBody =
            serde_json::from_value(serde_json::json!({ "default_cwd": win_cwd })).unwrap();
        save_setup_changes(muster.path(), &reg, body).unwrap();

        let doc = build_setup_state_with(
            muster.path(),
            user.path(),
            &Env::default(),
            Path::new("."),
            |_| None,
        );
        assert_eq!(doc.default_cwd, win_cwd);
    }
}

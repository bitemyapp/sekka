//! Cloud models a person can use with their own account: Anthropic's Claude
//! and OpenAI's GPT, each through an API key kept in the desktop's keyring
//! ([`crate::secrets`]). Tasuke stays local first: a cloud model runs only
//! when the person picks one, and then what it's sent leaves the computer.

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Where a cloud model runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CloudProvider {
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
    /// Google via unmodified official Antigravity ACP (`antigravity acp --stdio`).
    #[serde(rename = "google")]
    Google,
}

impl CloudProvider {
    pub const ALL: [CloudProvider; 3] = [CloudProvider::Anthropic, CloudProvider::OpenAi, CloudProvider::Google];

    /// As in config.toml and on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            CloudProvider::Anthropic => "anthropic",
            CloudProvider::OpenAi => "openai",
            CloudProvider::Google => "google",
        }
    }

    pub fn parse(s: &str) -> Option<CloudProvider> {
        match s.trim().to_ascii_lowercase().as_str() {
            "anthropic" | "claude" => Some(CloudProvider::Anthropic),
            "openai" | "gpt" | "chatgpt" => Some(CloudProvider::OpenAi),
            "google" | "gemini" | "antigravity" | "agy" => Some(CloudProvider::Google),
            _ => None,
        }
    }

    /// The company, as people know it.
    pub fn company(self) -> &'static str {
        match self {
            CloudProvider::Anthropic => "Anthropic",
            CloudProvider::OpenAi => "OpenAI",
            CloudProvider::Google => "Google",
        }
    }

    /// The models' family name.
    pub fn family(self) -> &'static str {
        match self {
            CloudProvider::Anthropic => "Claude",
            CloudProvider::OpenAi => "GPT",
            CloudProvider::Google => "Gemini (ACP)",
        }
    }

    /// Whether this provider delegates turns to an unmodified official ACP
    /// binary rather than calling an HTTP LLM API directly from Tasuke.
    pub fn uses_acp(self) -> bool {
        self == CloudProvider::Google
    }

    /// The API's root, `…/v1`. `TASUKE_ANTHROPIC_BASE_URL` and
    /// `TASUKE_OPENAI_BASE_URL` point it elsewhere (tests, a proxy).
    pub fn api_base(self) -> String {
        let (var, default) = match self {
            CloudProvider::Anthropic => ("TASUKE_ANTHROPIC_BASE_URL", "https://api.anthropic.com/v1"),
            CloudProvider::OpenAi => ("TASUKE_OPENAI_BASE_URL", "https://api.openai.com/v1"),
            CloudProvider::Google => return String::new(),
        };
        std::env::var(var).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_owned())
    }

    /// Where a person makes a key (or installs the official ACP binary).
    pub fn keys_page(self) -> &'static str {
        match self {
            CloudProvider::Anthropic => "https://console.anthropic.com/settings/keys",
            CloudProvider::OpenAi => "https://platform.openai.com/api-keys",
            CloudProvider::Google => "https://antigravity.google",
        }
    }

    /// How the provider's keys start, to catch a paste of the wrong thing.
    pub fn key_prefix(self) -> &'static str {
        match self {
            CloudProvider::Anthropic => "sk-ant-api",
            CloudProvider::OpenAi => "sk-",
            CloudProvider::Google => "",
        }
    }

    /// The environment variable the provider's own tools read; Tasuke's
    /// command line takes a key from it when the keyring has none.
    pub fn env_var(self) -> &'static str {
        match self {
            CloudProvider::Anthropic => "ANTHROPIC_API_KEY",
            CloudProvider::OpenAi => "OPENAI_API_KEY",
            CloudProvider::Google => "",
        }
    }

    /// A context window to assume when the model list doesn't say.
    pub fn default_context(self) -> u64 {
        match self {
            CloudProvider::Anthropic => 1_000_000,
            CloudProvider::OpenAi => 272_000,
            CloudProvider::Google => 1_000_000,
        }
    }
}

impl fmt::Display for CloudProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.company())
    }
}

/// An API key. It never prints: [`ApiKey::hint`] shows its ends.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// A pasted key, trimmed of whitespace and quotes; `None` when empty.
    pub fn new(s: &str) -> Option<ApiKey> {
        let k = s.trim().trim_matches(|c| c == '"' || c == '\'').trim();
        (!k.is_empty() && !k.contains(char::is_whitespace)).then(|| ApiKey(k.to_owned()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    /// "sk-ant-…3f9a": enough to tell keys apart.
    pub fn hint(&self) -> String {
        let k = &self.0;
        let head: String = k.chars().take_while(|c| *c != '-').chain(std::iter::once('-')).collect();
        let head = if k.starts_with("sk-ant-") { "sk-ant-".to_owned() } else { head };
        let tail: String = k.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        format!("{head}…{tail}")
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ApiKey({})", self.hint())
    }
}

/// A model the account can use, as the provider lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudModelInfo {
    pub id: String,
    pub name: String,
    /// Its context window, when the list says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
}

/// Why a key didn't check out, in words a person can act on.
#[derive(Clone, Debug, PartialEq)]
pub enum CheckError {
    /// The provider doesn't know the key.
    Rejected,
    /// The key works but the account can't pay for requests.
    Billing(String),
    /// Nothing answered.
    Unreachable(String),
    Other {
        status: u16,
        message: String,
    },
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckError::Rejected => write!(f, "the key wasn't accepted; check that it was copied whole"),
            CheckError::Billing(m) => write!(f, "the account can't pay for requests yet: {m}"),
            CheckError::Unreachable(e) => write!(f, "couldn't reach the service: {e}"),
            CheckError::Other { status, message } => write!(f, "the service answered {status}: {message}"),
        }
    }
}

/// Honest User-Agent header sent on direct cloud API requests.
pub const USER_AGENT: &str = concat!("tasuke/", env!("CARGO_PKG_VERSION"));

/// Reject consumer OAuth tokens for providers whose Terms of Service restrict
/// third-party harnesses to standard Console API keys (e.g. Anthropic `sk-ant-oat…`).
pub fn rejected_oauth_token_reason(provider: CloudProvider, key: &ApiKey) -> Option<&'static str> {
    if provider == CloudProvider::Anthropic && key.expose().starts_with("sk-ant-oat") {
        return Some(
            "Anthropic consumer OAuth tokens (sk-ant-oat…) are not permitted in third-party apps; use an Anthropic Console API key (sk-ant-api…) instead.",
        );
    }
    None
}

/// Request headers that carry the key.
pub fn auth_headers(provider: CloudProvider, key: &ApiKey) -> Vec<(&'static str, String)> {
    match provider {
        CloudProvider::Anthropic => {
            vec![
                ("x-api-key", key.expose().to_owned()),
                ("anthropic-version", ANTHROPIC_VERSION.to_owned()),
                ("User-Agent", USER_AGENT.to_owned()),
            ]
        }
        CloudProvider::OpenAi => vec![
            ("Authorization", format!("Bearer {}", key.expose())),
            ("User-Agent", USER_AGENT.to_owned()),
        ],
        CloudProvider::Google => Vec::new(),
    }
}

/// The Messages API version Tasuke speaks.
pub const ANTHROPIC_VERSION: &str = "2026-10-21";

/// How a cloud provider is authenticated for a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloudAuth {
    /// A standard developer API key (from the keyring or environment variable).
    ApiKey {
        key: ApiKey,
        from_env: bool,
    },
    /// A ChatGPT Plus/Pro/Workspace subscription authorized via "Sign in with ChatGPT".
    ChatGptSubscription {
        access_token: ApiKey,
        label: String,
        email: Option<String>,
        client_id: String,
    },
}

impl CloudAuth {
    pub fn bearer(&self) -> &ApiKey {
        match self {
            CloudAuth::ApiKey { key, .. } => key,
            CloudAuth::ChatGptSubscription { access_token, .. } => access_token,
        }
    }

    pub fn is_subscription(&self) -> bool {
        matches!(self, CloudAuth::ChatGptSubscription { .. })
    }
}

/// Resolve credentials for `provider`: for OpenAI, an active ChatGPT
/// subscription session (refreshing automatically when near expiry) takes
/// precedence over an API key in the keyring or `OPENAI_API_KEY`.
pub fn auth_for(provider: CloudProvider, paths: &crate::config::Paths) -> Result<Option<CloudAuth>, crate::chatgpt::SignInError> {
    if provider.uses_acp() {
        // ACP providers own their own authentication inside the unmodified official CLI;
        // Tasuke never reads or holds their OAuth tokens.
        return Ok(None);
    }
    if provider == CloudProvider::OpenAi
        && let Some((access_token, account)) = crate::chatgpt::active_access_token(paths)?
    {
        return Ok(Some(CloudAuth::ChatGptSubscription {
            access_token,
            label: account.label(),
            email: account.email,
            client_id: account.client_id,
        }));
    }
    if let Some(key) = crate::secrets::lookup(provider) {
        if let Some(reason) = rejected_oauth_token_reason(provider, &key) {
            return Err(crate::chatgpt::SignInError::Declined(reason.to_owned()));
        }
        return Ok(Some(CloudAuth::ApiKey { key, from_env: false }));
    }
    if !provider.env_var().is_empty()
        && let Some(key) = std::env::var(provider.env_var()).ok().and_then(|k| ApiKey::new(&k))
    {
        if let Some(reason) = rejected_oauth_token_reason(provider, &key) {
            return Err(crate::chatgpt::SignInError::Declined(reason.to_owned()));
        }
        return Ok(Some(CloudAuth::ApiKey { key, from_env: true }));
    }
    Ok(None)
}

/// Check a key or OAuth bearer token by listing the account's models: free,
/// and proof that the credential works.
pub fn check(provider: CloudProvider, key: &ApiKey) -> Result<Vec<CloudModelInfo>, CheckError> {
    if provider.uses_acp() {
        return Err(CheckError::Other {
            status: 400,
            message: "Google uses official Antigravity ACP sign-in (`tasuke account login google`), not an API key."
                .into(),
        });
    }
    if let Some(reason) = rejected_oauth_token_reason(provider, key) {
        return Err(CheckError::Other { status: 400, message: reason.to_owned() });
    }
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(30)))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let url = match provider {
        CloudProvider::Anthropic => format!("{}/models?limit=100", provider.api_base()),
        CloudProvider::OpenAi => format!("{}/models", provider.api_base()),
        CloudProvider::Google => unreachable!("handled above"),
    };
    let mut req = agent.get(url);
    for (k, v) in auth_headers(provider, key) {
        req = req.header(k, &v);
    }
    let resp = req.call().map_err(|e| CheckError::Unreachable(e.to_string()))?;
    let status = resp.status().as_u16();
    let text = resp.into_body().read_to_string().unwrap_or_default();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let message = v
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| v.get("detail").and_then(Value::as_str))
        .map(str::to_owned)
        .unwrap_or_else(|| text.chars().take(200).collect());
    match status {
        200 => Ok(models_of(provider, &v)),
        401 | 403 => Err(CheckError::Rejected),
        402 => Err(CheckError::Billing(message)),
        429 if v.pointer("/error/code").and_then(Value::as_str) == Some("insufficient_quota") => {
            Err(CheckError::Billing(message))
        }
        _ => Err(CheckError::Other { status, message }),
    }
}

/// The chat models in a `/v1/models` answer. Supports both API-key responses
/// (`data[].id`) and ChatGPT plan OAuth responses (`models[].slug`).
pub fn models_of(provider: CloudProvider, v: &Value) -> Vec<CloudModelInfo> {
    if provider == CloudProvider::OpenAi
        && let Some(models) = v.get("models").and_then(Value::as_array)
    {
        return models
            .iter()
            .filter_map(|m| {
                // Keep models marked visible for list display when `visibility` is present.
                if let Some(vis) = m.get("visibility").and_then(Value::as_str)
                    && vis != "list"
                {
                    return None;
                }
                let id = m.get("slug").or_else(|| m.get("id")).and_then(Value::as_str)?.to_owned();
                if id.is_empty() {
                    return None;
                }
                let name = m
                    .get("display_name")
                    .or_else(|| m.get("name"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| id.clone());
                let context = m
                    .get("context_window")
                    .or_else(|| m.get("max_input_tokens"))
                    .and_then(Value::as_u64);
                Some(CloudModelInfo { id, name, context })
            })
            .collect();
    }
    let items = v.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut out: Vec<(i64, CloudModelInfo)> = items
        .iter()
        .filter_map(|m| {
            let id = m.get("id").and_then(Value::as_str)?.to_owned();
            if !chat_model(provider, &id) {
                return None;
            }
            let name = m.get("display_name").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| id.clone());
            let context = m.get("max_input_tokens").and_then(Value::as_u64);
            let created = m.get("created").and_then(Value::as_i64).unwrap_or(0);
            Some((created, CloudModelInfo { id, name, context }))
        })
        .collect();
    // Anthropic lists newest first; OpenAI by nothing in particular.
    if provider == CloudProvider::OpenAi {
        out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    }
    out.into_iter().map(|(_, m)| m).collect()
}

/// Whether a listed model is one to chat with (OpenAI lists speech,
/// images and embeddings too).
fn chat_model(provider: CloudProvider, id: &str) -> bool {
    match provider {
        CloudProvider::Anthropic => id.starts_with("claude-"),
        CloudProvider::OpenAi => {
            const NOT: [&str; 9] =
                ["audio", "tts", "transcribe", "realtime", "embedding", "image", "search", "moderation", "instruct"];
            (id.starts_with("gpt-") || id.starts_with('o')) && !NOT.iter().any(|n| id.contains(n))
        }
        CloudProvider::Google => !id.is_empty(),
    }
}

/// What a person's config names: a provider and its model id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CloudModelRef {
    pub provider: CloudProvider,
    pub id: String,
}

impl CloudModelRef {
    /// "anthropic/claude-sonnet-5-5": the key measured speeds are kept under.
    pub fn key(&self) -> String {
        format!("{}/{}", self.provider.as_str(), self.id)
    }

    /// "anthropic/claude-sonnet-5-5" or "anthropic:claude-sonnet-5-5".
    pub fn parse(s: &str) -> Option<CloudModelRef> {
        let (p, id) = s.split_once(['/', ':'])?;
        let provider = CloudProvider::parse(p)?;
        let id = id.trim();
        (!id.is_empty()).then(|| CloudModelRef { provider, id: id.to_owned() })
    }
}

impl fmt::Display for CloudModelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.key())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_key_never_prints_whole() {
        let k = ApiKey::new("  sk-ant-api03-abcdefghijklmnop1234\n").expect("a key");
        assert_eq!(k.expose(), "sk-ant-api03-abcdefghijklmnop1234");
        assert_eq!(k.hint(), "sk-ant-…1234");
        assert!(!format!("{k:?}").contains("abcdefgh"));
        assert_eq!(ApiKey::new("sk-proj-xyz9876").expect("a key").hint(), "sk-…9876");
        assert_eq!(ApiKey::new("   "), None);
        assert_eq!(ApiKey::new("two words"), None);
    }

    #[test]
    fn the_model_lists_keep_chat_models() {
        let anthropic = json!({"data": [
            {"id": "claude-opus-5-5", "display_name": "Claude Opus 5.5", "max_input_tokens": 1000000},
            {"id": "claude-haiku-5-5", "display_name": "Claude Haiku 5.5"},
        ]});
        let m = models_of(CloudProvider::Anthropic, &anthropic);
        assert_eq!(m.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["claude-opus-5-5", "claude-haiku-5-5"]);
        assert_eq!(m[0].name, "Claude Opus 5.5");
        assert_eq!(m[0].context, Some(1_000_000));
        let openai = json!({"data": [
            {"id": "gpt-6-luna", "created": 2},
            {"id": "text-embedding-3-large", "created": 9},
            {"id": "gpt-6.1-terra", "created": 3},
            {"id": "gpt-4o-transcribe", "created": 5},
            {"id": "dall-e-3", "created": 1},
        ]});
        let m = models_of(CloudProvider::OpenAi, &openai);
        assert_eq!(m.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["gpt-6.1-terra", "gpt-6-luna"]);
        let chatgpt = json!({"models": [
            {"slug": "gpt-6.2-sol", "display_name": "GPT-6.2 Sol", "visibility": "list", "context_window": 272000},
            {"slug": "internal-hidden", "display_name": "Hidden", "visibility": "hide"},
            {"slug": "gpt-6.1-terra", "display_name": "GPT-6.1 Terra", "visibility": "list"},
        ]});
        let cm = models_of(CloudProvider::OpenAi, &chatgpt);
        assert_eq!(cm.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["gpt-6.2-sol", "gpt-6.1-terra"]);
        assert_eq!(cm[0].name, "GPT-6.2 Sol");
        assert_eq!(cm[0].context, Some(272_000));
    }

    #[test]
    fn refs_parse_both_ways_people_write_them() {
        let r = CloudModelRef::parse("anthropic/claude-sonnet-5-5").expect("a ref");
        assert_eq!(r, CloudModelRef { provider: CloudProvider::Anthropic, id: "claude-sonnet-5-5".into() });
        assert_eq!(CloudModelRef::parse("openai:gpt-6-luna").map(|r| r.key()).as_deref(), Some("openai/gpt-6-luna"));
        assert_eq!(CloudModelRef::parse("google/default").map(|r| r.key()).as_deref(), Some("google/default"));
        assert_eq!(CloudModelRef::parse("antigravity:gemini-3-pro").map(|r| r.key()).as_deref(), Some("google/gemini-3-pro"));
        assert_eq!(CloudModelRef::parse("gemma-4-31b"), None);
    }

    #[test]
    fn anthropic_oauth_tokens_are_rejected_and_google_uses_acp() {
        let oat = ApiKey::new("sk-ant-oat01-consumer-token-should-never-be-used").unwrap();
        assert!(rejected_oauth_token_reason(CloudProvider::Anthropic, &oat).is_some());
        assert!(matches!(check(CloudProvider::Anthropic, &oat), Err(CheckError::Other { status: 400, .. })));

        let api = ApiKey::new("sk-ant-api03-console-key-1234567890").unwrap();
        assert!(rejected_oauth_token_reason(CloudProvider::Anthropic, &api).is_none());

        assert!(CloudProvider::Google.uses_acp());
        assert!(!CloudProvider::Anthropic.uses_acp());
        assert!(!CloudProvider::OpenAi.uses_acp());
        let dummy = ApiKey::new("AIzaSyFakeKey1234567890").unwrap();
        assert!(matches!(check(CloudProvider::Google, &dummy), Err(CheckError::Other { status: 400, .. })));
    }
}

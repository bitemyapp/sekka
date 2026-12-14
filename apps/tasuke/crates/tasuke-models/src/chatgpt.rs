//! OpenAI "Sign in with ChatGPT" (open-source token sharing): lets a person
//! sign in with their ChatGPT Plus, Pro, or Workspace subscription and run
//! eligible Responses API models on `https://api.openai.com/v1` without a
//! separate pay-as-you-go API key.
//!
//! Follows OpenAI's official open-source OAuth 2.0 + OIDC + PKCE protocol:
//! - Persistent host identifier (`ext_agent_host_id`, `urn:uuid:…`) stored once
//!   for this computer.
//! - First-time dynamic client registration via `client_id=dynamic_agent_client`
//!   and `agent_name_hint=Tasuke`, persisting the issued `oaiapp_…` client ID
//!   for all future refreshes and returning sign-ins.
//! - Loopback redirect on `http://127.0.0.1:<port>/auth/callback`.
//! - RS256 ID-token signature validation against OpenAI's published JWKS plus
//!   `iss`, `aud`, `exp`, and `nonce` checks.
//! - Cross-process `flock`-serialized token refresh and atomic `0600` storage
//!   under `~/.config/tasuke/chatgpt-auth.json`.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::cloud::{ApiKey, CloudProvider};
use crate::config::Paths;

/// Default OpenAI OIDC issuer.
pub const DEFAULT_ISSUER: &str = "https://auth.openai.com";
/// First-time dynamic registration entrypoint (never stored or sent to `/token`).
pub const DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
/// Consistent display hint for initial dynamic registration.
pub const AGENT_NAME_HINT: &str = "Tasuke";
/// Required scope authorizing direct ChatGPT subscription plan usage.
pub const PLAN_USAGE_SCOPE: &str = "chatgpt.tokens.use.direct";
/// Complete OIDC + plan usage scope list requested during sign-in.
pub const REQUESTED_SCOPES: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// Loopback callback path kept constant across initial and returning sign-ins.
pub const CALLBACK_PATH: &str = "/auth/callback";
/// Where users manage per-app ChatGPT subscription usage and limits.
pub const CHATGPT_USAGE_SETTINGS_URL: &str = "https://chatgpt.com/#settings/Usage";

/// Refresh access tokens this many seconds before expiry.
const REFRESH_LEAD_SECS: u64 = 90;
/// Clock-skew tolerance for JWT `exp` / `nbf` validation.
const CLOCK_SKEW_SECS: u64 = 60;
/// Default timeout waiting for the user to finish signing in in their browser.
const DEFAULT_SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

fn issuer_base() -> String {
    std::env::var("TASUKE_OPENAI_AUTH_ISSUER")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.trim_end_matches('/').to_owned())
        .unwrap_or_else(|| DEFAULT_ISSUER.to_owned())
}

fn authorize_endpoint() -> String {
    format!("{}/api/accounts/authorize", issuer_base())
}

fn token_endpoint() -> String {
    format!("{}/api/accounts/oauth/token", issuer_base())
}

fn revoke_endpoint() -> String {
    format!("{}/api/accounts/oauth/revoke", issuer_base())
}

fn jwks_endpoint() -> String {
    format!("{}/.well-known/jwks.json", issuer_base())
}

fn resource_uri() -> String {
    CloudProvider::OpenAi.api_base().trim_end_matches('/').to_owned()
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// On-disk record stored at `~/.config/tasuke/chatgpt-auth.json` (mode 0600).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ChatGptStore {
    ext_agent_host_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_client_id: Option<String>,
    #[serde(default)]
    accounts: Vec<ChatGptAccount>,
}

/// One registered ChatGPT account / workspace client on this host.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatGptAccount {
    pub client_id: String,
    pub issuer: String,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(default = "default_bearer")]
    pub token_type: String,
    #[serde(default)]
    pub expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earliest_refresh_at: Option<u64>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub saved_at: u64,
}

fn default_bearer() -> String {
    "Bearer".to_owned()
}

impl fmt::Debug for ChatGptAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatGptAccount")
            .field("client_id", &self.client_id)
            .field("email", &self.email)
            .field("has_access_token", &self.access_token.is_some())
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("plan_usage", &self.has_plan_usage())
            .finish()
    }
}

impl ChatGptAccount {
    /// Whether the user authorized direct ChatGPT plan usage (`chatgpt.tokens.use.direct`).
    pub fn has_plan_usage(&self) -> bool {
        self.scopes.iter().any(|s| s == PLAN_USAGE_SCOPE)
    }

    /// Whether usable credentials (access or refresh token) are currently held.
    pub fn has_session(&self) -> bool {
        self.access_token.is_some() || self.refresh_token.is_some()
    }

    /// Human-readable identifier for settings and status output.
    pub fn label(&self) -> String {
        if let Some(email) = self.email.as_deref().filter(|s| !s.is_empty()) {
            return email.to_owned();
        }
        if let Some(name) = self.name.as_deref().filter(|s| !s.is_empty()) {
            return name.to_owned();
        }
        let tail: String = self.client_id.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
        format!("ChatGPT ({tail})")
    }
}

/// Summary of the local ChatGPT subscription connection (safe to inspect without
/// hitting the network or touching tokens).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatGptStatus {
    /// No active ChatGPT subscription session.
    SignedOut {
        /// A previously registered account on this host, kept so re-signing-in
        /// reuses its issued `client_id`.
        saved_label: Option<String>,
    },
    /// Signed in, with or without direct plan usage permission.
    SignedIn {
        client_id: String,
        label: String,
        email: Option<String>,
        plan_usage: bool,
    },
}

impl ChatGptStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, ChatGptStatus::SignedIn { plan_usage: true, .. })
    }

    pub fn label(&self) -> Option<&str> {
        match self {
            ChatGptStatus::SignedIn { label, .. } => Some(label.as_str()),
            ChatGptStatus::SignedOut { .. } => None,
        }
    }
}

/// Options for [`sign_in`].
#[derive(Clone, Debug)]
pub struct SignInOptions {
    /// Register a brand-new dynamic client even if a saved registration exists.
    pub new_account: bool,
    /// Explicitly request consent (used only when retrying after plan usage was
    /// declined; ordinary returning sign-ins leave this `false`).
    pub force_consent: bool,
    /// Launch the system browser automatically via `xdg-open`.
    pub open_browser: bool,
    /// Maximum wait for the browser loopback callback.
    pub timeout: Duration,
}

impl Default for SignInOptions {
    fn default() -> Self {
        SignInOptions {
            new_account: false,
            force_consent: false,
            open_browser: true,
            timeout: DEFAULT_SIGN_IN_TIMEOUT,
        }
    }
}

/// Outcome of a completed browser sign-in.
#[derive(Clone, Debug)]
pub struct SignInResult {
    pub account: ChatGptAccount,
    pub access_token: ApiKey,
}

/// Outcome of signing out of ChatGPT.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignOutOutcome {
    pub had_session: bool,
    pub revoked_remotely: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignInError {
    Cancelled,
    TimedOut,
    Declined(String),
    PlanUsageNotEnabled,
    ReauthRequired(String),
    Network(String),
    Protocol(String),
    Storage(String),
}

impl fmt::Display for SignInError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SignInError::Cancelled => write!(f, "sign-in was cancelled"),
            SignInError::TimedOut => write!(f, "timed out waiting for ChatGPT sign-in to complete in your browser"),
            SignInError::Declined(m) => {
                if m.is_empty() {
                    write!(f, "ChatGPT sign-in was declined")
                } else {
                    write!(f, "ChatGPT sign-in was declined: {m}")
                }
            }
            SignInError::PlanUsageNotEnabled => write!(
                f,
                "signed in to ChatGPT, but ChatGPT plan usage wasn't enabled; allow plan usage when signing in, or connect an OpenAI API key instead"
            ),
            SignInError::ReauthRequired(m) => write!(f, "ChatGPT session expired ({m}); sign in again in Settings"),
            SignInError::Network(m) => write!(f, "couldn't reach OpenAI authentication: {m}"),
            SignInError::Protocol(m) => write!(f, "unexpected OpenAI sign-in response: {m}"),
            SignInError::Storage(m) => write!(f, "couldn't save ChatGPT credentials: {m}"),
        }
    }
}

impl std::error::Error for SignInError {}

/// Inspect the local ChatGPT subscription state without network calls.
pub fn status(paths: &Paths) -> ChatGptStatus {
    let Ok(store) = read_store_unlocked(&paths.chatgpt_auth_file()) else {
        return ChatGptStatus::SignedOut { saved_label: None };
    };
    if let Some(active_id) = store.active_client_id.as_deref()
        && let Some(acc) = store.accounts.iter().find(|a| a.client_id == active_id && a.has_session())
    {
        return ChatGptStatus::SignedIn {
            client_id: acc.client_id.clone(),
            label: acc.label(),
            email: acc.email.clone(),
            plan_usage: acc.has_plan_usage(),
        };
    }
    let saved_label = store.accounts.first().map(ChatGptAccount::label);
    ChatGptStatus::SignedOut { saved_label }
}

/// Obtain a valid bearer access token for the active ChatGPT subscription,
/// transparently refreshing under a cross-process lock when near expiry.
///
/// Returns `Ok(None)` when no ChatGPT subscription is connected.
pub fn active_access_token(paths: &Paths) -> Result<Option<(ApiKey, ChatGptAccount)>, SignInError> {
    let auth_path = paths.chatgpt_auth_file();
    if !auth_path.exists() {
        return Ok(None);
    }
    let _lock = FileLock::acquire(&paths.chatgpt_auth_lock()).map_err(|e| SignInError::Storage(e.to_string()))?;
    let mut store = read_store_unlocked(&auth_path).map_err(|e| SignInError::Storage(e.to_string()))?;
    let Some(active_id) = store.active_client_id.clone() else {
        return Ok(None);
    };
    let Some(idx) = store.accounts.iter().position(|a| a.client_id == active_id) else {
        return Ok(None);
    };
    if !store.accounts[idx].has_session() || !store.accounts[idx].has_plan_usage() {
        return Ok(None);
    }
    let now = now_unix();
    let needs_refresh = store.accounts[idx].access_token.is_none()
        || now.saturating_add(REFRESH_LEAD_SECS) >= store.accounts[idx].expires_at;

    if !needs_refresh
        && let Some(tok) = store.accounts[idx].access_token.as_deref().and_then(ApiKey::new)
    {
        return Ok(Some((tok, store.accounts[idx].clone())));
    }

    let Some(refresh_token) = store.accounts[idx].refresh_token.clone() else {
        // Access token expired and no refresh token exists; require fresh sign-in.
        clear_account_tokens(&mut store.accounts[idx]);
        store.active_client_id = None;
        let _ = write_store_atomic(&auth_path, &store);
        return Err(SignInError::ReauthRequired("no refresh token available".into()));
    };

    let client_id = store.accounts[idx].client_id.clone();
    match refresh_tokens(&client_id, &refresh_token) {
        Ok(tok) => {
            let acc = &mut store.accounts[idx];
            acc.access_token = Some(tok.access_token.clone());
            if let Some(rt) = tok.refresh_token {
                acc.refresh_token = Some(rt);
            }
            if let Some(id_t) = tok.id_token {
                acc.id_token = Some(id_t);
            }
            if let Some(tt) = tok.token_type {
                acc.token_type = tt;
            }
            if let Some(scopes) = tok.scopes {
                acc.scopes = scopes;
            }
            let saved_at = now_unix();
            acc.saved_at = saved_at;
            acc.expires_at = saved_at.saturating_add(tok.expires_in.unwrap_or(3600));
            acc.earliest_refresh_at = tok.earliest_refresh_at;
            let account = acc.clone();
            write_store_atomic(&auth_path, &store).map_err(|e| SignInError::Storage(e.to_string()))?;
            if !account.has_plan_usage() {
                return Err(SignInError::PlanUsageNotEnabled);
            }
            let key = ApiKey::new(&tok.access_token)
                .ok_or_else(|| SignInError::Protocol("empty access token after refresh".into()))?;
            Ok(Some((key, account)))
        }
        Err(RefreshFailure::Terminal(code)) => {
            // Retain client_id + host_id so signing back in reuses the registration.
            clear_account_tokens(&mut store.accounts[idx]);
            store.active_client_id = None;
            let _ = write_store_atomic(&auth_path, &store);
            Err(SignInError::ReauthRequired(code))
        }
        Err(RefreshFailure::Transient(msg)) => {
            // Preserve credentials untouched on transient failure; if the current
            // access token isn't strictly expired yet, let the caller still try it.
            if now < store.accounts[idx].expires_at
                && let Some(tok) = store.accounts[idx].access_token.as_deref().and_then(ApiKey::new)
            {
                return Ok(Some((tok, store.accounts[idx].clone())));
            }
            Err(SignInError::Network(msg))
        }
    }
}

/// Complete the browser-based "Sign in with ChatGPT" PKCE flow and persist the
/// resulting registration and tokens atomically.
///
/// `on_url` receives a display-safe URL (with any `id_token_hint` redacted)
/// right before opening the system browser.
pub fn sign_in<F>(
    paths: &Paths,
    options: &SignInOptions,
    cancel: &AtomicBool,
    mut on_url: F,
) -> Result<SignInResult, SignInError>
where
    F: FnMut(&str),
{
    let auth_path = paths.chatgpt_auth_file();
    let (host_id, returning) = {
        let _lock = FileLock::acquire(&paths.chatgpt_auth_lock()).map_err(|e| SignInError::Storage(e.to_string()))?;
        let mut store = read_store_unlocked(&auth_path).unwrap_or_default();
        if store.ext_agent_host_id.is_empty() {
            store.ext_agent_host_id = generate_host_uuid()?;
            write_store_atomic(&auth_path, &store).map_err(|e| SignInError::Storage(e.to_string()))?;
        }
        let existing = if options.new_account {
            None
        } else {
            store
                .active_client_id
                .as_deref()
                .and_then(|id| store.accounts.iter().find(|a| a.client_id == id))
                .or_else(|| store.accounts.first())
                .cloned()
        };
        (store.ext_agent_host_id, existing)
    };

    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| SignInError::Network(format!("couldn't open loopback listener on 127.0.0.1: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| SignInError::Network(format!("couldn't read loopback port: {e}")))?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|e| SignInError::Network(format!("couldn't configure loopback listener: {e}")))?;

    let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let verifier = random_base64url(32)?;
    let challenge = pkce_s256(&verifier);
    let state = random_base64url(24)?;
    let nonce = random_base64url(24)?;
    let resource = resource_uri();

    let is_new_registration = returning.is_none();
    let request_client_id = returning.as_ref().map(|a| a.client_id.as_str()).unwrap_or(DYNAMIC_CLIENT_ID);

    let mut params: Vec<(&str, String)> = vec![
        ("client_id", request_client_id.to_owned()),
        ("redirect_uri", redirect_uri.clone()),
        ("response_type", "code".to_owned()),
        ("scope", REQUESTED_SCOPES.to_owned()),
        ("resource", resource.clone()),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256".to_owned()),
        ("state", state.clone()),
        ("nonce", nonce.clone()),
        ("ext_agent_host_id", host_id.clone()),
    ];
    if is_new_registration {
        params.push(("agent_name_hint", AGENT_NAME_HINT.to_owned()));
    } else if let Some(acc) = &returning {
        if let Some(id_tok) = acc.id_token.as_deref().filter(|s| !s.is_empty()) {
            params.push(("id_token_hint", id_tok.to_owned()));
        }
        if let Some(email) = acc.email.as_deref().filter(|s| !s.is_empty()) {
            params.push(("login_hint", email.to_owned()));
        }
    }
    if options.force_consent {
        params.push(("prompt", "consent".to_owned()));
    }

    let auth_url = build_url(&authorize_endpoint(), &params);
    let safe_url = redact_id_token_hint(&auth_url);
    on_url(&safe_url);

    if options.open_browser {
        open_in_browser(&auth_url);
    }

    let cb = wait_for_callback(&listener, &state, cancel, options.timeout)?;
    let issued_client_id = if is_new_registration {
        let Some(cid) = cb.client_id.filter(|c| !c.is_empty() && c != DYNAMIC_CLIENT_ID) else {
            return Err(SignInError::Protocol(
                "initial dynamic registration callback did not include an issued client_id".into(),
            ));
        };
        cid
    } else {
        let expected = returning.as_ref().expect("checked").client_id.clone();
        if let Some(returned) = cb.client_id.filter(|c| !c.is_empty())
            && returned != expected
        {
            return Err(SignInError::Protocol(format!(
                "callback returned unexpected client_id {returned:?} for saved registration"
            )));
        }
        expected
    };

    let tok = exchange_authorization_code(&issued_client_id, &cb.code, &verifier, &redirect_uri, &resource)?;
    let id_token = tok
        .id_token
        .clone()
        .ok_or_else(|| SignInError::Protocol("token response did not include an id_token".into()))?;
    let claims = verify_id_token(&id_token, &issued_client_id, &nonce)?;

    if let Some(prev) = &returning
        && !prev.subject.is_empty()
        && prev.subject != claims.sub
    {
        return Err(SignInError::Protocol(
            "the signed-in ChatGPT account didn't match the selected saved account".into(),
        ));
    }

    let scopes = tok.scopes.unwrap_or_else(|| cb.scopes.clone());
    let saved_at = now_unix();
    let expires_at = saved_at.saturating_add(tok.expires_in.unwrap_or(3600));
    let account = ChatGptAccount {
        client_id: issued_client_id.clone(),
        issuer: claims.iss,
        subject: claims.sub,
        email: claims.email,
        name: claims.name,
        id_token: Some(id_token),
        access_token: Some(tok.access_token.clone()),
        refresh_token: tok.refresh_token,
        token_type: tok.token_type.unwrap_or_else(default_bearer),
        expires_at,
        earliest_refresh_at: tok.earliest_refresh_at,
        scopes,
        saved_at,
    };

    {
        let _lock = FileLock::acquire(&paths.chatgpt_auth_lock()).map_err(|e| SignInError::Storage(e.to_string()))?;
        let mut store = read_store_unlocked(&auth_path).unwrap_or_else(|_| ChatGptStore {
            ext_agent_host_id: host_id.clone(),
            active_client_id: None,
            accounts: Vec::new(),
        });
        if store.ext_agent_host_id.is_empty() {
            store.ext_agent_host_id = host_id;
        }
        if let Some(existing) = store.accounts.iter_mut().find(|a| a.client_id == issued_client_id) {
            *existing = account.clone();
        } else {
            store.accounts.push(account.clone());
        }
        if account.has_plan_usage() {
            store.active_client_id = Some(issued_client_id);
        }
        write_store_atomic(&auth_path, &store).map_err(|e| SignInError::Storage(e.to_string()))?;
    }

    if !account.has_plan_usage() {
        return Err(SignInError::PlanUsageNotEnabled);
    }
    let access_token = ApiKey::new(&tok.access_token)
        .ok_or_else(|| SignInError::Protocol("token response contained an empty access_token".into()))?;
    Ok(SignInResult { account, access_token })
}

/// End the active ChatGPT renewable session: attempts remote refresh-token
/// revocation, then clears local tokens while keeping the issued `client_id`
/// and `ext_agent_host_id` so signing back in later reuses the registration.
pub fn sign_out(paths: &Paths) -> Result<SignOutOutcome, SignInError> {
    let auth_path = paths.chatgpt_auth_file();
    if !auth_path.exists() {
        return Ok(SignOutOutcome { had_session: false, revoked_remotely: true });
    }
    let _lock = FileLock::acquire(&paths.chatgpt_auth_lock()).map_err(|e| SignInError::Storage(e.to_string()))?;
    let mut store = read_store_unlocked(&auth_path).map_err(|e| SignInError::Storage(e.to_string()))?;
    let Some(active_id) = store.active_client_id.take() else {
        return Ok(SignOutOutcome { had_session: false, revoked_remotely: true });
    };
    let mut revoked_remotely = true;
    let mut had_session = false;
    if let Some(acc) = store.accounts.iter_mut().find(|a| a.client_id == active_id) {
        had_session = acc.has_session();
        if let Some(rt) = acc.refresh_token.clone() {
            revoked_remotely = revoke_refresh_token(&acc.client_id, &rt);
        }
        clear_account_tokens(acc);
    }
    write_store_atomic(&auth_path, &store).map_err(|e| SignInError::Storage(e.to_string()))?;
    Ok(SignOutOutcome { had_session, revoked_remotely })
}

fn clear_account_tokens(acc: &mut ChatGptAccount) {
    acc.access_token = None;
    acc.refresh_token = None;
    acc.id_token = None;
    acc.scopes.clear();
    acc.expires_at = 0;
    acc.earliest_refresh_at = None;
}

// ---------------------------------------------------------------------------
// OAuth HTTP exchanges & JWKS ID-token verification
// ---------------------------------------------------------------------------

struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    token_type: Option<String>,
    expires_in: Option<u64>,
    earliest_refresh_at: Option<u64>,
    scopes: Option<Vec<String>>,
}

enum RefreshFailure {
    Terminal(String),
    Transient(String),
}

fn http_agent(timeout_secs: u64) -> ureq::Agent {
    let cfg = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .build();
    ureq::Agent::new_with_config(cfg)
}

fn exchange_authorization_code(
    client_id: &str,
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
    resource: &str,
) -> Result<TokenResponse, SignInError> {
    let body = form_encode(&[
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("code_verifier", code_verifier),
        ("redirect_uri", redirect_uri),
        ("resource", resource),
    ]);
    let resp = http_agent(30)
        .post(&token_endpoint())
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .send(body)
        .map_err(|e| SignInError::Network(e.to_string()))?;
    let status = resp.status().as_u16();
    let text = resp.into_body().read_to_string().unwrap_or_default();
    if status != 200 {
        let msg = extract_oauth_error(&text).unwrap_or_else(|| format!("HTTP {status}"));
        return Err(SignInError::Protocol(format!("token exchange failed: {msg}")));
    }
    parse_token_response(&text)
}

fn refresh_tokens(client_id: &str, refresh_token: &str) -> Result<TokenResponse, RefreshFailure> {
    // Per OpenAI spec: omit `scope` on refresh to retain the existing grant.
    let resource = resource_uri();
    let body = form_encode(&[
        ("grant_type", "refresh_token"),
        ("client_id", client_id),
        ("refresh_token", refresh_token),
        ("resource", &resource),
    ]);
    let resp = http_agent(30)
        .post(&token_endpoint())
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .send(body)
        .map_err(|e| RefreshFailure::Transient(e.to_string()))?;
    let status = resp.status().as_u16();
    let text = resp.into_body().read_to_string().unwrap_or_default();
    if status == 200 {
        return parse_token_response(&text).map_err(|e| RefreshFailure::Transient(e.to_string()));
    }
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let code = v
        .get("error")
        .and_then(Value::as_str)
        .or_else(|| v.pointer("/error/code").and_then(Value::as_str))
        .unwrap_or("");
    if matches!(
        code,
        "invalid_grant"
            | "invalid_refresh_token"
            | "token_expired"
            | "refresh_token_expired"
            | "refresh_token_invalidated"
            | "refresh_token_reused"
            | "invalid_client"
    ) {
        return Err(RefreshFailure::Terminal(code.to_owned()));
    }
    let detail = extract_oauth_error(&text).unwrap_or_else(|| format!("HTTP {status}"));
    if status == 400 || status == 401 {
        Err(RefreshFailure::Terminal(detail))
    } else {
        Err(RefreshFailure::Transient(detail))
    }
}

fn revoke_refresh_token(client_id: &str, refresh_token: &str) -> bool {
    let body = form_encode(&[
        ("token", refresh_token),
        ("token_type_hint", "refresh_token"),
        ("client_id", client_id),
    ]);
    let endpoint = revoke_endpoint();
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(400));
        }
        let Ok(resp) = http_agent(15)
            .post(&endpoint)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .send(body.clone())
        else {
            continue;
        };
        if resp.status().as_u16() == 200 {
            return true;
        }
        if resp.status().as_u16() < 500 {
            return false;
        }
    }
    false
}

fn parse_token_response(text: &str) -> Result<TokenResponse, SignInError> {
    let v: Value = serde_json::from_str(text).map_err(|e| SignInError::Protocol(format!("invalid token JSON: {e}")))?;
    let access_token = v
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| SignInError::Protocol("token response missing access_token".into()))?
        .to_owned();
    let refresh_token = v.get("refresh_token").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let id_token = v.get("id_token").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let token_type = v.get("token_type").and_then(Value::as_str).map(str::to_owned);
    let expires_in = v.get("expires_in").and_then(Value::as_u64);
    let earliest_refresh_at = v.get("earliest_refresh_at").and_then(Value::as_u64);
    let scopes = v.get("scope").and_then(Value::as_str).map(|s| s.split_whitespace().map(str::to_owned).collect());
    Ok(TokenResponse { access_token, refresh_token, id_token, token_type, expires_in, earliest_refresh_at, scopes })
}

struct VerifiedClaims {
    iss: String,
    sub: String,
    email: Option<String>,
    name: Option<String>,
}

fn verify_id_token(id_token: &str, expected_aud: &str, expected_nonce: &str) -> Result<VerifiedClaims, SignInError> {
    let mut parts = id_token.split('.');
    let (Some(h_b64), Some(p_b64), Some(s_b64), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(SignInError::Protocol("id_token is not a 3-part JWT".into()));
    };
    let header_bytes = base64url_decode(h_b64).ok_or_else(|| SignInError::Protocol("invalid JWT header".into()))?;
    let payload_bytes = base64url_decode(p_b64).ok_or_else(|| SignInError::Protocol("invalid JWT payload".into()))?;
    let sig_bytes = base64url_decode(s_b64).ok_or_else(|| SignInError::Protocol("invalid JWT signature".into()))?;

    let header: Value =
        serde_json::from_slice(&header_bytes).map_err(|e| SignInError::Protocol(format!("invalid JWT header: {e}")))?;
    let alg = header.get("alg").and_then(Value::as_str).unwrap_or("");
    if alg != "RS256" {
        return Err(SignInError::Protocol(format!("unsupported id_token alg {alg:?} (expected RS256)")));
    }
    let kid = header.get("kid").and_then(Value::as_str);

    // Fetch JWKS and verify RS256 signature.
    let jwks_resp = http_agent(15)
        .get(&jwks_endpoint())
        .header("Accept", "application/json")
        .call()
        .map_err(|e| SignInError::Network(format!("fetching OpenAI JWKS: {e}")))?;
    if jwks_resp.status().as_u16() != 200 {
        return Err(SignInError::Network(format!("OpenAI JWKS returned HTTP {}", jwks_resp.status().as_u16())));
    }
    let jwks_text = jwks_resp.into_body().read_to_string().unwrap_or_default();
    let jwks: Value =
        serde_json::from_str(&jwks_text).map_err(|e| SignInError::Protocol(format!("invalid JWKS JSON: {e}")))?;
    let keys = jwks
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| SignInError::Protocol("JWKS missing keys array".into()))?;

    let signing_input = format!("{h_b64}.{p_b64}");
    let mut verified = false;
    for k in keys {
        if k.get("kty").and_then(Value::as_str) != Some("RSA") {
            continue;
        }
        if let Some(expected_kid) = kid
            && k.get("kid").and_then(Value::as_str) != Some(expected_kid)
        {
            continue;
        }
        let (Some(n_b64), Some(e_b64)) = (k.get("n").and_then(Value::as_str), k.get("e").and_then(Value::as_str)) else {
            continue;
        };
        let (Some(n), Some(e)) = (base64url_decode(n_b64), base64url_decode(e_b64)) else {
            continue;
        };
        let pubkey = RsaPublicKeyComponents { n, e };
        if pubkey.verify(&RSA_PKCS1_2048_8192_SHA256, signing_input.as_bytes(), &sig_bytes).is_ok() {
            verified = true;
            break;
        }
    }
    if !verified {
        return Err(SignInError::Protocol("id_token signature failed JWKS verification".into()));
    }

    let claims: Value = serde_json::from_slice(&payload_bytes)
        .map_err(|e| SignInError::Protocol(format!("invalid JWT payload: {e}")))?;

    let expected_iss = issuer_base();
    let iss = claims.get("iss").and_then(Value::as_str).unwrap_or("").trim_end_matches('/').to_owned();
    if iss != expected_iss {
        return Err(SignInError::Protocol(format!("id_token issuer mismatch: got {iss:?}, expected {expected_iss:?}")));
    }

    let aud_ok = match claims.get("aud") {
        Some(Value::String(s)) => s == expected_aud,
        Some(Value::Array(arr)) => arr.iter().any(|v| v.as_str() == Some(expected_aud)),
        _ => false,
    };
    if !aud_ok {
        return Err(SignInError::Protocol("id_token audience did not match issued client_id".into()));
    }

    let now = now_unix();
    let exp = claims.get("exp").and_then(Value::as_u64).unwrap_or(0);
    if exp.saturating_add(CLOCK_SKEW_SECS) < now {
        return Err(SignInError::Protocol("id_token is expired".into()));
    }
    if let Some(nbf) = claims.get("nbf").and_then(Value::as_u64)
        && nbf > now.saturating_add(CLOCK_SKEW_SECS)
    {
        return Err(SignInError::Protocol("id_token is not valid yet".into()));
    }

    let nonce = claims.get("nonce").and_then(Value::as_str).unwrap_or("");
    if nonce != expected_nonce {
        return Err(SignInError::Protocol("id_token nonce mismatch".into()));
    }

    let sub = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| SignInError::Protocol("id_token missing sub claim".into()))?
        .to_owned();
    let email = claims.get("email").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let name = claims.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);

    Ok(VerifiedClaims { iss, sub, email, name })
}

// ---------------------------------------------------------------------------
// Loopback HTTP callback server
// ---------------------------------------------------------------------------

struct CallbackParams {
    code: String,
    client_id: Option<String>,
    scopes: Vec<String>,
}

fn wait_for_callback(
    listener: &TcpListener,
    expected_state: &str,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<CallbackParams, SignInError> {
    let deadline = Instant::now() + timeout;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(SignInError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(SignInError::TimedOut);
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let target = first_line.split_whitespace().nth(1).unwrap_or("");
                let (path, query) = target.split_once('?').unwrap_or((target, ""));
                if path != CALLBACK_PATH {
                    write_http_response(&mut stream, 404, "Not Found", "Not found.");
                    continue;
                }
                let pairs = parse_query(query);
                let get = |k: &str| pairs.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
                let returned_state = get("state").unwrap_or_default();
                if returned_state != expected_state {
                    write_http_response(
                        &mut stream,
                        400,
                        "Bad Request",
                        "Sign-in state mismatch. Return to Tasuke and try again.",
                    );
                    return Err(SignInError::Protocol("OAuth state mismatch on loopback callback".into()));
                }
                if let Some(err) = get("error") {
                    let desc = get("error_description").unwrap_or_default();
                    write_http_response(
                        &mut stream,
                        200,
                        "OK",
                        "ChatGPT sign-in wasn't completed. You can close this tab and return to Tasuke.",
                    );
                    if err == "access_denied" {
                        return Err(SignInError::Declined(desc));
                    }
                    let msg = if desc.is_empty() { err } else { format!("{err}: {desc}") };
                    return Err(SignInError::Declined(msg));
                }
                let Some(code) = get("code").filter(|c| !c.is_empty()) else {
                    write_http_response(
                        &mut stream,
                        400,
                        "Bad Request",
                        "Missing authorization code. Return to Tasuke and try again.",
                    );
                    return Err(SignInError::Protocol("callback missing authorization code".into()));
                };
                write_http_response(
                    &mut stream,
                    200,
                    "OK",
                    "Signed in to Tasuke with ChatGPT. You can close this tab and return to Tasuke.",
                );
                let client_id = get("client_id");
                let scopes =
                    get("scope").map(|s| s.split_whitespace().map(str::to_owned).collect()).unwrap_or_default();
                return Ok(CallbackParams { code, client_id, scopes });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => return Err(SignInError::Network(format!("loopback accept failed: {e}"))),
        }
    }
}

fn write_http_response(stream: &mut impl Write, code: u16, status: &str, message: &str) {
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Tasuke · ChatGPT</title>\
         <style>body{{font-family:system-ui,-apple-system,sans-serif;background:#16171f;color:#e7e6ef;\
         display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0}}\
         main{{max-width:440px;padding:28px 32px;border:1px solid #2e3142;border-radius:10px;background:#1d1f2b}}\
         h1{{margin:0 0 10px;font-size:18px}}p{{margin:0;line-height:1.5;color:#b8b7c9}}</style></head>\
         <body><main><h1>Tasuke</h1><p>{message}</p></main></body></html>"
    );
    let resp = format!(
        "HTTP/1.1 {code} {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn open_in_browser(url: &str) {
    let _ = Command::new("xdg-open").arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

// ---------------------------------------------------------------------------
// File lock & atomic 0600 storage
// ---------------------------------------------------------------------------

struct FileLock {
    file: File,
}

impl FileLock {
    fn acquire(path: &Path) -> io::Result<FileLock> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).read(true).write(true).mode(0o600).open(path)?;
        // SAFETY: `file` owns a valid file descriptor; `flock` blocks until the
        // exclusive advisory lock is granted.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(FileLock { file })
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        // SAFETY: unlocks our own valid file descriptor before closing.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn read_store_unlocked(path: &Path) -> io::Result<ChatGptStore> {
    let text = fs::read_to_string(path)?;
    serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn write_store_atomic(path: &Path, store: &ChatGptStore) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    let json = serde_json::to_vec_pretty(store).map_err(io::Error::other)?;
    let mut f = OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(&json)?;
    f.sync_all()?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    drop(f);
    fs::rename(&tmp, path)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Crypto & encoding helpers (PKCE, UUIDv4, base64url, URL encoding)
// ---------------------------------------------------------------------------

fn random_bytes(len: usize) -> Result<Vec<u8>, SignInError> {
    let mut buf = vec![0u8; len];
    SystemRandom::new().fill(&mut buf).map_err(|_| SignInError::Protocol("system CSPRNG unavailable".into()))?;
    Ok(buf)
}

fn random_base64url(len: usize) -> Result<String, SignInError> {
    Ok(base64url_encode(&random_bytes(len)?))
}

fn generate_host_uuid() -> Result<String, SignInError> {
    let mut b = random_bytes(16)?;
    b[6] = (b[6] & 0x0f) | 0x40; // RFC 4122 version 4
    b[8] = (b[8] & 0x3f) | 0x80; // RFC 4122 variant
    Ok(format!(
        "urn:uuid:{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    ))
}

fn pkce_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64url_encode(&digest)
}

fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        }
    }
    out
}

fn base64url_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for &b in s.as_bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => continue,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v))).collect::<Vec<_>>().join("&")
}

fn build_url(base: &str, params: &[(&str, String)]) -> String {
    let q = params
        .iter()
        .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{base}?{q}")
}

fn redact_id_token_hint(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.to_owned();
    };
    let filtered = query
        .split('&')
        .map(|part| if part.starts_with("id_token_hint=") { "id_token_hint=REDACTED" } else { part })
        .collect::<Vec<_>>()
        .join("&");
    format!("{base}?{filtered}")
}

fn parse_query(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(p), String::new()),
        })
        .collect()
}

fn extract_oauth_error(text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text).ok()?;
    let desc = v
        .get("error_description")
        .and_then(Value::as_str)
        .or_else(|| v.pointer("/error/message").and_then(Value::as_str))
        .or_else(|| v.get("detail").and_then(Value::as_str));
    let err = v.get("error").and_then(Value::as_str).or_else(|| v.pointer("/error/code").and_then(Value::as_str));
    match (err, desc) {
        (Some(e), Some(d)) if !d.is_empty() => Some(format!("{e}: {d}")),
        (Some(e), _) if !e.is_empty() => Some(e.to_owned()),
        (_, Some(d)) if !d.is_empty() => Some(d.to_owned()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn pkce_s256_matches_rfc7636_vector() {
        // RFC 7636 Appendix B test vector.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(pkce_s256(verifier), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn host_uuid_uses_urn_uuid_v4_format() {
        let u = generate_host_uuid().unwrap();
        assert!(u.starts_with("urn:uuid:"), "{u}");
        let hex = u.trim_start_matches("urn:uuid:");
        assert_eq!(hex.len(), 36);
        assert_eq!(&hex[14..15], "4");
    }

    #[test]
    fn base64url_and_query_round_trip() {
        let raw = b"\x00\xffhello+world/test==?";
        let enc = base64url_encode(raw);
        assert!(!enc.contains('+') && !enc.contains('/') && !enc.contains('='));
        assert_eq!(base64url_decode(&enc).as_deref(), Some(&raw[..]));

        let q = parse_query("code=abc%2B123&scope=openid+profile+chatgpt.tokens.use.direct&client_id=oaiapp_42");
        assert_eq!(q[0], ("code".into(), "abc+123".into()));
        assert_eq!(q[1], ("scope".into(), "openid profile chatgpt.tokens.use.direct".into()));
        assert_eq!(q[2], ("client_id".into(), "oaiapp_42".into()));
    }

    #[test]
    fn redacts_id_token_hint_without_touching_other_params() {
        let u = "https://auth.openai.com/api/accounts/authorize?client_id=oaiapp_1&id_token_hint=secret.jwt.here&state=xyz";
        let r = redact_id_token_hint(u);
        assert!(!r.contains("secret.jwt.here"));
        assert!(r.contains("id_token_hint=REDACTED"));
        assert!(r.contains("client_id=oaiapp_1"));
    }

    #[test]
    fn token_refresh_and_sign_out_lifecycle() {
        let _env = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-chatgpt-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = Paths::under(&root);

        // Mock OpenAI auth server handling /oauth/token refresh + /oauth/revoke.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let issuer = format!("http://{addr}");
        let srv = std::thread::spawn(move || {
            use std::io::BufRead;
            let mut seen = Vec::new();
            for stream in listener.incoming().take(2) {
                let mut stream = stream.unwrap();
                let mut reader = io::BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body_bytes = vec![0u8; content_len];
                reader.read_exact(&mut body_bytes).unwrap();
                let body = String::from_utf8_lossy(&body_bytes).into_owned();
                seen.push((first.clone(), body));
                if first.contains("/api/accounts/oauth/token") {
                    let json = serde_json::json!({
                        "access_token": "eyJ-new-access-token",
                        "refresh_token": "rt-rotated-2",
                        "token_type": "Bearer",
                        "expires_in": 3600,
                        "scope": REQUESTED_SCOPES,
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                        json.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    let resp = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
            seen
        });

        // SAFETY: guarded by ENV_LOCK across tests in this module.
        unsafe { std::env::set_var("TASUKE_OPENAI_AUTH_ISSUER", &issuer) };

        // Seed an expired access token so active_access_token triggers refresh.
        let seed = ChatGptStore {
            ext_agent_host_id: "urn:uuid:11111111-2222-4333-8444-555555555555".into(),
            active_client_id: Some("oaiapp_test1".into()),
            accounts: vec![ChatGptAccount {
                client_id: "oaiapp_test1".into(),
                issuer: issuer.clone(),
                subject: "sub-1".into(),
                email: Some("alice@example.com".into()),
                name: Some("Alice".into()),
                id_token: Some("old-id".into()),
                access_token: Some("expired-tok".into()),
                refresh_token: Some("rt-1".into()),
                token_type: "Bearer".into(),
                expires_at: 1,
                earliest_refresh_at: None,
                scopes: REQUESTED_SCOPES.split_whitespace().map(str::to_owned).collect(),
                saved_at: 1,
            }],
        };
        write_store_atomic(&paths.chatgpt_auth_file(), &seed).unwrap();
        let mode = fs::metadata(paths.chatgpt_auth_file()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let (tok, acc) = active_access_token(&paths).unwrap().expect("refreshed token");
        assert_eq!(tok.expose(), "eyJ-new-access-token");
        assert_eq!(acc.email.as_deref(), Some("alice@example.com"));
        assert!(status(&paths).is_ready());

        // Sign out revokes the rotated refresh token and retains client_id + host_id.
        let out = sign_out(&paths).unwrap();
        assert_eq!(out, SignOutOutcome { had_session: true, revoked_remotely: true });
        assert!(!status(&paths).is_ready());
        let after = read_store_unlocked(&paths.chatgpt_auth_file()).unwrap();
        assert_eq!(after.ext_agent_host_id, seed.ext_agent_host_id);
        assert_eq!(after.active_client_id, None);
        assert_eq!(after.accounts[0].client_id, "oaiapp_test1");
        assert!(after.accounts[0].access_token.is_none());
        assert!(after.accounts[0].refresh_token.is_none());

        let seen = srv.join().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].1.contains("grant_type=refresh_token"));
        assert!(seen[0].1.contains("client_id=oaiapp_test1"));
        assert!(seen[0].1.contains("refresh_token=rt-1"));
        assert!(!seen[0].1.contains("scope="), "refresh must omit scope to retain grant");
        assert!(seen[1].1.contains("token=rt-rotated-2"));
        assert!(seen[1].1.contains("token_type_hint=refresh_token"));
        assert!(seen[1].1.contains("client_id=oaiapp_test1"));

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::remove_var("TASUKE_OPENAI_AUTH_ISSUER") };
        let _ = fs::remove_dir_all(&root);
    }
}

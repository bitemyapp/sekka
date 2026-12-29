//! Official unmodified Claude Code CLI (`claude`) integration.
//!
//! Runs the user's unmodified official `claude` binary over headless
//! bidirectional NDJSON (`claude -p --input-format stream-json --output-format
//! stream-json`) without reading, extracting, storing, or proxying Anthropic
//! OAuth credentials (`sk-ant-oat…`).
//!
//! Compliance & billing boundaries:
//! - Never reads `~/.claude/.credentials.json` or any `sk-ant-oat…` token.
//! - Never modifies `claude` or spoofs `CLAUDE_CODE_ENTRYPOINT` / client headers.
//! - Authentication stays inside the unmodified `claude` CLI (`claude auth
//!   status` / `claude auth login --claudeai`).
//! - Always removes `ANTHROPIC_API_KEY` from spawned `claude` child processes so
//!   an ambient key cannot silently flip a Claude subscription onto pay-as-you-go
//!   API billing, and never passes `--bare` (which disables OAuth/keychain auth).
//! - Explicit user opt-in is recorded locally in `~/.config/tasuke/claude-cli.json`
//!   (containing only `{"enabled":true}` — zero secrets), so disconnecting
//!   Anthropic in Tasuke leaves the user's terminal `claude` sign-in untouched.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::acp::{extract_https_url, stop_auth_child, terminate_process_group};
use crate::cloud::CloudModelInfo;
use crate::config::Paths;

/// Where subscribers manage Claude plan limits, usage credits, and Extra Usage.
pub const CLAUDE_USAGE_SETTINGS_URL: &str = "https://claude.ai/settings/usage";
/// Default Claude model slug used when a model list isn't specified.
pub const DEFAULT_MODEL_ID: &str = "claude-opus-5-5";

const AUTH_STATUS_TIMEOUT: Duration = Duration::from_secs(10);
const PROBE_INIT_TIMEOUT: Duration = Duration::from_secs(15);
const AUTH_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ClaudeCliLink {
    #[serde(default)]
    enabled: bool,
}

/// Result of probing the official `claude` CLI on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaudeCliStatus {
    /// `claude` was not found on `$PATH` (or `$TASUKE_CLAUDE_BIN`).
    BinaryMissing,
    /// `claude` is installed, but not signed in with a `claude.ai` subscription.
    NotSignedIn { binary: PathBuf, auth_method: Option<String> },
    /// Signed in with `claude.ai` and ready for headless turns.
    Ready {
        binary: PathBuf,
        label: String,
        email: Option<String>,
        subscription_type: Option<String>,
        plan_tier: Option<String>,
        version: Option<String>,
        models: Vec<CloudModelInfo>,
        current_model: Option<String>,
    },
    /// Probing the binary failed unexpectedly.
    Error(String),
}

impl ClaudeCliStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, ClaudeCliStatus::Ready { .. })
    }
}

/// Locate the unmodified `claude` CLI binary.
///
/// Checks `$TASUKE_CLAUDE_BIN` first (explicit override / tests), then searches
/// `$PATH` for `claude`. Never borrows private internal binaries from other apps.
pub fn find_binary() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("TASUKE_CLAUDE_BIN").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("claude");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Build a `Command` for `claude` in subscription mode: strips
/// `ANTHROPIC_API_KEY` so an ambient key cannot flip billing onto the Console API.
pub fn command(binary: &Path) -> Command {
    let mut cmd = Command::new(binary);
    cmd.env_remove("ANTHROPIC_API_KEY");
    cmd
}

/// Whether the user explicitly linked Tasuke to their local `claude` CLI.
pub fn is_linked(paths: &Paths) -> bool {
    let Ok(raw) = fs::read_to_string(paths.claude_cli_link_file()) else {
        return false;
    };
    serde_json::from_str::<ClaudeCliLink>(&raw).is_ok_and(|r| r.enabled)
}

/// Persist or remove Tasuke's opt-in link file (`~/.config/tasuke/claude-cli.json`).
pub fn set_linked(paths: &Paths, enabled: bool) -> io::Result<()> {
    let path = paths.claude_cli_link_file();
    if !enabled {
        return match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        };
    }
    fs::create_dir_all(&paths.config_dir)?;
    let _ = fs::set_permissions(&paths.config_dir, fs::Permissions::from_mode(0o700));
    let tmp = paths.config_dir.join(format!(".claude-cli.json.tmp.{}", std::process::id()));
    let body = serde_json::to_string_pretty(&ClaudeCliLink { enabled: true }).map_err(io::Error::other)?;
    let mut f = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(body.as_bytes())?;
    f.write_all(b"\n")?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, &path)
}

/// Disconnect Tasuke's link to `claude` without logging out the user's terminal session.
pub fn unlink(paths: &Paths) -> io::Result<()> {
    set_linked(paths, false)
}

/// Sign out via `claude auth logout` and unlink Tasuke.
pub fn logout_cli(paths: &Paths) -> io::Result<()> {
    if let Some(binary) = find_binary() {
        let _ = command(&binary).args(["auth", "logout"]).status();
    }
    set_linked(paths, false)
}

fn default_fallback_models() -> Vec<CloudModelInfo> {
    vec![
        CloudModelInfo { id: "claude-opus-5-5".into(), name: "Claude Opus 5.5".into(), context: Some(1_000_000) },
        CloudModelInfo { id: "claude-sonnet-5-5".into(), name: "Claude Sonnet 5.5".into(), context: Some(1_000_000) },
        CloudModelInfo { id: "claude-haiku-5-5".into(), name: "Claude Haiku 5.5".into(), context: Some(1_000_000) },
    ]
}

fn format_subscription_label(sub_type: Option<&str>, email: Option<&str>) -> String {
    let plan = sub_type.map(str::trim).filter(|s| !s.is_empty()).map(|s| {
        if s.to_ascii_lowercase().starts_with("claude") {
            s.to_owned()
        } else {
            let mut chars = s.chars();
            let cap = match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            };
            format!("Claude {cap}")
        }
    });
    match (plan, email.map(str::trim).filter(|e| !e.is_empty())) {
        (Some(p), Some(e)) => format!("{p} · {e}"),
        (Some(p), None) => p,
        (None, Some(e)) => e.to_owned(),
        (None, None) => "Claude subscription".to_owned(),
    }
}

fn format_claude_model_name(display_name: Option<&str>, id: &str) -> String {
    if let Some(raw) = display_name.map(str::trim).filter(|s| !s.is_empty()) {
        let clean = raw.strip_suffix(" (recommended)").unwrap_or(raw).trim();
        if !clean.is_empty() && !clean.starts_with("Default") {
            return if clean.to_ascii_lowercase().starts_with("claude") {
                clean.to_owned()
            } else {
                format!("Claude {clean}")
            };
        }
    }
    id.to_owned()
}

/// Extract available models and default resolved model from a `claude -p`
/// `control_response` (`subtype: "initialize"`) payload.
pub fn parse_init_models(init_resp: &Value) -> (Vec<CloudModelInfo>, Option<String>) {
    let root = init_resp.pointer("/response/response").unwrap_or(init_resp);
    let Some(items) = root.get("models").and_then(Value::as_array) else {
        return (Vec::new(), None);
    };

    let current_model = items
        .iter()
        .find(|m| m.get("value").and_then(Value::as_str) == Some("default"))
        .or_else(|| items.first())
        .and_then(|m| {
            m.get("resolvedModel")
                .or_else(|| m.get("value"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "default")
                .map(str::to_owned)
        });

    let mut primary = Vec::new();
    let mut fallback = Vec::new();
    let mut seen_primary = HashSet::new();
    let mut seen_fallback = HashSet::new();

    for m in items {
        let val = m.get("value").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let resolved = m.get("resolvedModel").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let id = if !resolved.is_empty() { resolved } else { val };
        if id.is_empty() || id == "default" {
            continue;
        }
        let name = format_claude_model_name(m.get("displayName").and_then(Value::as_str), id);
        let info = CloudModelInfo { id: id.to_owned(), name, context: Some(1_000_000) };
        if val != "default" && m.get("overflow").and_then(Value::as_bool) != Some(true) {
            if seen_primary.insert(info.id.clone()) {
                primary.push(info.clone());
            }
        }
        if seen_fallback.insert(info.id.clone()) {
            fallback.push(info);
        }
    }

    let models = if primary.is_empty() { fallback } else { primary };
    (models, current_model)
}

struct AuthStatusResult {
    logged_in: bool,
    auth_method: Option<String>,
    email: Option<String>,
    subscription_type: Option<String>,
    plan_tier: Option<String>,
}

fn run_auth_status(binary: &Path) -> Result<AuthStatusResult, String> {
    let mut child = command(binary)
        .args(["auth", "status"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("starting `{}` auth status: {e}", binary.display()))?;

    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(ref mut s) = stdout {
            let _ = s.read_to_string(&mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(ref mut s) = stderr {
            let _ = s.read_to_string(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + AUTH_STATUS_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) if Instant::now() >= deadline => {
                terminate_process_group(&mut child, Duration::from_millis(200));
                break Err("`claude auth status` timed out".to_owned());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                terminate_process_group(&mut child, Duration::from_millis(200));
                break Err(format!("waiting for `claude auth status`: {e}"));
            }
        }
    };

    let stdout_str = out_handle.join().unwrap_or_default();
    let stderr_str = err_handle.join().unwrap_or_default();
    let status = status?;

    let v: Value = serde_json::from_str(stdout_str.trim()).map_err(|_| {
        let detail = stderr_str.trim();
        if detail.is_empty() && !status.success() {
            format!("`claude auth status` exited with status {}", status.code().unwrap_or(1))
        } else if detail.is_empty() {
            "`claude auth status` returned unexpected output".to_owned()
        } else {
            format!("`claude auth status` failed: {detail}")
        }
    })?;

    let logged_in = v.get("loggedIn").and_then(Value::as_bool).unwrap_or(false);
    let auth_method = v.get("authMethod").and_then(Value::as_str).map(str::to_owned);
    let email = v.get("email").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let subscription_type =
        v.get("subscriptionType").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let plan_tier = v.get("planTier").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);

    Ok(AuthStatusResult { logged_in, auth_method, email, subscription_type, plan_tier })
}

struct InitProbeResult {
    models: Vec<CloudModelInfo>,
    current_model: Option<String>,
    version: Option<String>,
    email: Option<String>,
    subscription_type: Option<String>,
}

/// Run a zero-token `claude -p ... initialize` handshake to discover live models
/// and CLI version without triggering any model request or MCP connector load.
fn probe_initialize(binary: &Path) -> Result<InitProbeResult, String> {
    let mut child = command(binary)
        .args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--permission-prompts",
            "host",
            "--no-session-persistence",
            "--safe-mode",
            "--tools",
            "",
            "--strict-mcp-config",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("starting `{}` initialize probe: {e}", binary.display()))?;

    let Some(mut stdin) = child.stdin.take() else {
        terminate_process_group(&mut child, Duration::from_millis(200));
        return Err("missing stdin pipe for Claude initialize probe".into());
    };
    let Some(stdout) = child.stdout.take() else {
        drop(stdin);
        terminate_process_group(&mut child, Duration::from_millis(200));
        return Err("missing stdout pipe for Claude initialize probe".into());
    };

    let init_req = json!({
        "type": "control_request",
        "request_id": "init_1",
        "request": { "subtype": "initialize" },
    });
    if let Err(e) = writeln!(stdin, "{init_req}").and_then(|()| stdin.flush()) {
        drop(stdin);
        terminate_process_group(&mut child, Duration::from_millis(200));
        return Err(format!("writing Claude initialize probe: {e}"));
    }

    let (tx, rx) = mpsc::channel::<Value>();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(trimmed)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });

    let deadline = Instant::now() + PROBE_INIT_TIMEOUT;
    let mut out = None;
    while out.is_none() {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        let msg = match rx.recv_timeout(rem) {
            Ok(v) => v,
            Err(_) => break,
        };
        if msg.get("type").and_then(Value::as_str) == Some("control_response")
            && msg.pointer("/response/request_id").and_then(Value::as_str) == Some("init_1")
        {
            if msg.pointer("/response/subtype").and_then(Value::as_str) == Some("error") {
                let m = msg.pointer("/response/error").and_then(Value::as_str).unwrap_or("initialize failed");
                out = Some(Err(m.to_owned()));
            } else {
                let (models, current_model) = parse_init_models(&msg);
                let resp = msg.pointer("/response/response").unwrap_or(&Value::Null);
                let version =
                    resp.get("claude_code_version").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
                let email =
                    resp.pointer("/account/email").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
                let subscription_type = resp
                    .pointer("/account/subscriptionType")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                out = Some(Ok(InitProbeResult { models, current_model, version, email, subscription_type }));
            }
        }
    }

    drop(stdin);
    terminate_process_group(&mut child, Duration::from_millis(300));
    let _ = reader.join();

    out.unwrap_or_else(|| Err("Claude Code CLI timed out answering initialize".into()))
}

/// Probe the installed unmodified `claude` CLI: checks `claude auth status`
/// (`loggedIn == true && authMethod == "claude.ai"`) and discovers live models
/// via a zero-token `initialize` control request.
pub fn probe(_paths: &Paths) -> ClaudeCliStatus {
    let Some(binary) = find_binary() else {
        return ClaudeCliStatus::BinaryMissing;
    };
    let auth = match run_auth_status(&binary) {
        Ok(a) => a,
        Err(e) => return ClaudeCliStatus::Error(e),
    };
    if !auth.logged_in || auth.auth_method.as_deref() != Some("claude.ai") {
        return ClaudeCliStatus::NotSignedIn { binary, auth_method: auth.auth_method };
    }

    let (models, current_model, version, email, subscription_type) = match probe_initialize(&binary) {
        Ok(init) => {
            let models = if init.models.is_empty() { default_fallback_models() } else { init.models };
            let current = init.current_model.or_else(|| models.first().map(|m| m.id.clone()));
            (
                models,
                current,
                init.version,
                auth.email.or(init.email),
                auth.subscription_type.or(init.subscription_type),
            )
        }
        Err(_) => {
            let models = default_fallback_models();
            let current = Some(DEFAULT_MODEL_ID.to_owned());
            (models, current, None, auth.email, auth.subscription_type)
        }
    };

    let label = format_subscription_label(subscription_type.as_deref(), email.as_deref());
    ClaudeCliStatus::Ready {
        binary,
        label,
        email,
        subscription_type,
        plan_tier: auth.plan_tier,
        version,
        models,
        current_model,
    }
}

/// Link Tasuke to the local `claude` CLI, launching `claude auth login --claudeai`
/// interactively only when not yet signed in (or when `force_reauth` is true).
pub fn login_interactive(paths: &Paths, force_reauth: bool) -> Result<ClaudeCliStatus, String> {
    let binary = find_binary().ok_or_else(|| {
        "Claude Code CLI (`claude`) wasn't found on PATH. Install Claude Code first, then run `claude auth login`."
            .to_owned()
    })?;
    if !force_reauth {
        let current = probe(paths);
        if current.is_ready() {
            set_linked(paths, true).map_err(|e| format!("saving Tasuke Claude CLI link: {e}"))?;
            return Ok(current);
        }
    }
    let status = command(&binary)
        .args(["auth", "login", "--claudeai"])
        .status()
        .map_err(|e| format!("running `{} auth login --claudeai`: {e}", binary.display()))?;
    if !status.success() {
        return Err(format!("Claude Code login exited with status {}", status.code().unwrap_or(1)));
    }
    let probed = probe(paths);
    if probed.is_ready() {
        set_linked(paths, true).map_err(|e| format!("saving Tasuke Claude CLI link: {e}"))?;
    }
    Ok(probed)
}

/// Connect Tasuke to the local `claude` CLI for the GUI: reuses an existing
/// `claude.ai` sign-in immediately when ready, or spawns `claude auth login
/// --claudeai` and surfaces any printed browser URL through `on_url`.
pub fn login_with_url_callback(
    paths: &Paths,
    cancel: &AtomicBool,
    mut on_url: impl FnMut(&str),
) -> Result<ClaudeCliStatus, String> {
    let binary = find_binary().ok_or_else(|| {
        "Claude Code CLI (`claude`) wasn't found on PATH. Install Claude Code first, then sign in with `claude auth login`."
            .to_owned()
    })?;
    let current = probe(paths);
    if current.is_ready() {
        set_linked(paths, true).map_err(|e| format!("saving Tasuke Claude CLI link: {e}"))?;
        return Ok(current);
    }
    if cancel.load(Ordering::SeqCst) {
        return Err("Sign-in cancelled.".into());
    }

    let mut child = command(&binary)
        .args(["auth", "login", "--claudeai"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("starting `{} auth login --claudeai`: {e}", binary.display()))?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (tx, rx) = mpsc::channel::<String>();
    if let Some(s) = stdout {
        let tx_out = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(s).lines() {
                let Ok(line) = line else { break };
                if tx_out.send(line).is_err() {
                    break;
                }
            }
        });
    }
    if let Some(s) = stderr {
        let tx_err = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(s).lines() {
                let Ok(line) = line else { break };
                if tx_err.send(line).is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);

    let mut seen_url = false;
    let mut last_lines: Vec<String> = Vec::new();
    let deadline = Instant::now() + AUTH_TIMEOUT;

    loop {
        while let Ok(line) = rx.try_recv() {
            if !seen_url
                && let Some(url) = extract_https_url(&line)
            {
                seen_url = true;
                on_url(&url);
            }
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                if last_lines.len() >= 8 {
                    last_lines.remove(0);
                }
                last_lines.push(trimmed.to_owned());
            }
        }
        if cancel.load(Ordering::SeqCst) {
            stop_auth_child(&mut child, Duration::from_millis(300));
            return Err("Sign-in cancelled.".into());
        }
        if Instant::now() > deadline {
            stop_auth_child(&mut child, Duration::from_millis(300));
            return Err("Timed out waiting for Claude Code sign-in to complete.".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                std::thread::sleep(Duration::from_millis(50));
                while let Ok(line) = rx.try_recv() {
                    if !seen_url
                        && let Some(url) = extract_https_url(&line)
                    {
                        seen_url = true;
                        on_url(&url);
                    }
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        if last_lines.len() >= 8 {
                            last_lines.remove(0);
                        }
                        last_lines.push(trimmed.to_owned());
                    }
                }
                if !status.success() {
                    let tail = last_lines.join(" · ");
                    return Err(if tail.is_empty() {
                        "Claude Code sign-in exited unexpectedly. Run `tasuke account login anthropic` in a terminal to sign in."
                            .into()
                    } else {
                        format!(
                            "Claude Code sign-in failed ({tail}). You can also run `tasuke account login anthropic` in a terminal."
                        )
                    });
                }
                let probed = probe(paths);
                if probed.is_ready() {
                    set_linked(paths, true).map_err(|e| format!("saving Tasuke Claude CLI link: {e}"))?;
                    return Ok(probed);
                }
                return Err(match probed {
                    ClaudeCliStatus::NotSignedIn { .. } => {
                        "Claude Code login finished, but `claude auth status` still reports not signed in with Claude.ai. Run `tasuke account login anthropic` in a terminal."
                            .into()
                    }
                    ClaudeCliStatus::Error(e) => e,
                    ClaudeCliStatus::BinaryMissing => "Claude Code CLI (`claude`) disappeared from PATH.".into(),
                    ClaudeCliStatus::Ready { .. } => unreachable!(),
                });
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                stop_auth_child(&mut child, Duration::from_millis(300));
                return Err(format!("waiting on Claude Code sign-in: {e}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn make_fake_claude(dir: &Path, auth_json: &str, init_json: Option<&str>) -> PathBuf {
        let bin = dir.join("fake-claude");
        let log = dir.join("claude-calls.log");
        let init_resp = init_json.unwrap_or(
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"init_1","response":{"claude_code_version":"2.1.346","account":{"email":"user@example.com","subscriptionType":"Claude Max"},"models":[{"value":"default","resolvedModel":"claude-opus-5-5","displayName":"Default (recommended)"},{"value":"opus","resolvedModel":"claude-opus-5-5","displayName":"Opus 5.5"},{"value":"fable","resolvedModel":"claude-fable-5-2","displayName":"Fable 5.2"},{"value":"sonnet","resolvedModel":"claude-sonnet-5-5","displayName":"Sonnet 5.5"},{"value":"haiku","resolvedModel":"claude-haiku-5-5","displayName":"Haiku 5.5"},{"value":"claude-opus-4-6","resolvedModel":"claude-opus-4-6","displayName":"Opus 4.6","overflow":true}]}}}"#,
        );
        let script = format!(
            r#"#!/bin/sh
printf 'ARGS:%s|API_KEY:%s|EP:%s\n' "$*" "${{ANTHROPIC_API_KEY:-unset}}" "${{CLAUDE_CODE_ENTRYPOINT:-unset}}" >> "{log}"
if [ "$1" = "auth" ] && [ "$2" = "status" ]; then
  printf '%s\n' '{auth_json}'
  exit 0
fi
if [ "$1" = "auth" ] && [ "$2" = "login" ]; then
  printf 'Open https://claude.ai/oauth/authorize?code=test123 to continue.\n'
  touch "{dir}/logged-in"
  exit 0
fi
while IFS= read -r line; do
  printf 'STDIN:%s\n' "$line" >> "{log}"
  case "$line" in
    *'"subtype":"initialize"'*)
      printf '%s\n' '{init_resp}'
      ;;
  esac
done
"#,
            log = log.display(),
            dir = dir.display(),
            auth_json = auth_json,
            init_resp = init_resp,
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[test]
    fn command_strips_anthropic_api_key_and_never_spoofs_entrypoint() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-claude-env-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_fake_claude(
            &root,
            r#"{"loggedIn":true,"authMethod":"claude.ai","email":"scott@example.com","subscriptionType":"max","planTier":"max_5x"}"#,
            None,
        );
        let paths = Paths::under(&root);

        let before_key = std::env::var_os("ANTHROPIC_API_KEY");
        let before_bin = std::env::var_os("TASUKE_CLAUDE_BIN");
        // SAFETY: guarded by ENV_LOCK across tests in this module.
        unsafe {
            std::env::set_var("ANTHROPIC_API_KEY", "sk-ant-api03-should-be-stripped");
            std::env::set_var("TASUKE_CLAUDE_BIN", &bin);
        }

        let status = probe(&paths);
        assert!(status.is_ready(), "{status:?}");

        match before_key {
            Some(v) => unsafe { std::env::set_var("ANTHROPIC_API_KEY", v) },
            None => unsafe { std::env::remove_var("ANTHROPIC_API_KEY") },
        }
        match before_bin {
            Some(v) => unsafe { std::env::set_var("TASUKE_CLAUDE_BIN", v) },
            None => unsafe { std::env::remove_var("TASUKE_CLAUDE_BIN") },
        }

        let log = fs::read_to_string(root.join("claude-calls.log")).unwrap();
        assert!(log.contains("API_KEY:unset"), "must strip ANTHROPIC_API_KEY: {log}");
        assert!(log.contains("EP:unset"), "must never spoof CLAUDE_CODE_ENTRYPOINT: {log}");
        assert!(log.contains("--strict-mcp-config"), "must isolate MCP connectors during probe: {log}");
        assert!(!log.contains("--bare"), "must never pass --bare: {log}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn probe_parses_primary_models_and_deduplicates_default_and_overflow() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-claude-models-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_fake_claude(
            &root,
            r#"{"loggedIn":true,"authMethod":"claude.ai","email":"scott@example.com","subscriptionType":"max","planTier":"max_5x"}"#,
            None,
        );
        let paths = Paths::under(&root);
        let before_bin = std::env::var_os("TASUKE_CLAUDE_BIN");
        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::set_var("TASUKE_CLAUDE_BIN", &bin) };

        let status = probe(&paths);
        match before_bin {
            Some(v) => unsafe { std::env::set_var("TASUKE_CLAUDE_BIN", v) },
            None => unsafe { std::env::remove_var("TASUKE_CLAUDE_BIN") },
        }

        match status {
            ClaudeCliStatus::Ready { label, version, models, current_model, .. } => {
                assert_eq!(label, "Claude Max · scott@example.com");
                assert_eq!(version.as_deref(), Some("2.1.346"));
                assert_eq!(current_model.as_deref(), Some("claude-opus-5-5"));
                let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
                assert_eq!(ids, ["claude-opus-5-5", "claude-fable-5-2", "claude-sonnet-5-5", "claude-haiku-5-5"]);
                assert_eq!(models[0].name, "Claude Opus 5.5");
                assert_eq!(models[1].name, "Claude Fable 5.2");
            }
            other => panic!("expected Ready, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn probe_reports_not_signed_in_when_logged_out_or_non_subscription() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-claude-unauth-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_fake_claude(&root, r#"{"loggedIn":false}"#, None);
        let paths = Paths::under(&root);
        let before_bin = std::env::var_os("TASUKE_CLAUDE_BIN");
        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::set_var("TASUKE_CLAUDE_BIN", &bin) };

        let s1 = probe(&paths);
        assert!(matches!(s1, ClaudeCliStatus::NotSignedIn { .. }), "{s1:?}");

        let bin_api = make_fake_claude(&root, r#"{"loggedIn":true,"authMethod":"api_key"}"#, None);
        unsafe { std::env::set_var("TASUKE_CLAUDE_BIN", &bin_api) };
        let s2 = probe(&paths);
        assert!(
            matches!(s2, ClaudeCliStatus::NotSignedIn { auth_method: Some(ref m), .. } if m == "api_key"),
            "{s2:?}"
        );

        match before_bin {
            Some(v) => unsafe { std::env::set_var("TASUKE_CLAUDE_BIN", v) },
            None => unsafe { std::env::remove_var("TASUKE_CLAUDE_BIN") },
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn link_marker_is_opt_in_and_login_extracts_url_and_sets_link() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-claude-login-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = Paths::under(&root);
        assert!(!is_linked(&paths));

        let bin = root.join("fake-claude-login");
        let script = format!(
            r#"#!/bin/sh
if [ "$1" = "auth" ] && [ "$2" = "status" ]; then
  if [ -f "{dir}/authed" ]; then
    printf '%s\n' '{{"loggedIn":true,"authMethod":"claude.ai","email":"a@b.c","subscriptionType":"pro"}}'
  else
    printf '%s\n' '{{"loggedIn":false}}'
  fi
  exit 0
fi
if [ "$1" = "auth" ] && [ "$2" = "login" ]; then
  printf 'Visit https://claude.ai/oauth/authorize?code=xyz to authenticate\n'
  touch "{dir}/authed"
  exit 0
fi
while IFS= read -r line; do
  case "$line" in
    *'"subtype":"initialize"'*)
      printf '%s\n' '{{"type":"control_response","response":{{"subtype":"success","request_id":"init_1","response":{{"models":[{{"value":"sonnet","resolvedModel":"claude-sonnet-5-5","displayName":"Sonnet 5.5"}}]}}}}}}'
      ;;
  esac
done
"#,
            dir = root.display(),
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        let before_bin = std::env::var_os("TASUKE_CLAUDE_BIN");
        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::set_var("TASUKE_CLAUDE_BIN", &bin) };
        let cancel = AtomicBool::new(false);
        let mut urls = Vec::new();
        let res = login_with_url_callback(&paths, &cancel, |u| urls.push(u.to_owned())).unwrap();
        match before_bin {
            Some(v) => unsafe { std::env::set_var("TASUKE_CLAUDE_BIN", v) },
            None => unsafe { std::env::remove_var("TASUKE_CLAUDE_BIN") },
        }

        assert!(res.is_ready());
        assert_eq!(urls, vec!["https://claude.ai/oauth/authorize?code=xyz"]);
        assert!(is_linked(&paths));
        unlink(&paths).unwrap();
        assert!(!is_linked(&paths));
        let _ = fs::remove_dir_all(&root);
    }
}

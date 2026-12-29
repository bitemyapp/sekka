//! Cached on-demand quota probes through official, unmodified local CLIs.
//!
//! Supported read-only probes:
//! - **Anthropic Claude Code** (`claude -p --input-format stream-json --output-format stream-json`
//!   `initialize` + `get_usage` control requests): zero-token official SDK control channel
//!   returning 5-hour, weekly, and model-scoped quotas plus active Claude models.
//! - **Google Antigravity** (`agy usage --json` / `antigravity usage --json`):
//!   official public subcommand returning per-model-group 5-hour and weekly quotas.
//! - **OpenAI ChatGPT / Codex** (`codex app-server` JSON-RPC `account/rateLimits/read`):
//!   official local app-server protocol identifying Tasuke honestly via
//!   `clientInfo: { name: "tasuke", ... }`.
//! - **OpenCode Go** (`opencode api GET /api/provider/opencode-go`, `/api/integration/opencode`,
//!   `/api/model`, and `opencode stats --days 7 --models --json`): official CLI commands
//!   surfacing signed-in OpenCode Go status, active models, and local 7-day activity.
//!
//! Compliance boundaries:
//! - Never reads vendor credential files (`~/.claude/.credentials.json`, `~/.codex/auth.json`, etc.).
//! - Never calls private undocumented HTTP endpoints or spoofs another client's identity.
//! - Enforces hard timeouts, process-group cleanup, and a 60-second cache TTL unless forced.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::acp;
use crate::claude_cli;
use crate::cloud::CloudProvider;
use crate::limits::{
    ExternalLimitSnapshot, LimitAuthKind, RateLimitSnapshot, RateLimitStore, now_unix,
    parse_antigravity_usage_json, parse_claude_usage_json, parse_codex_rate_limits_json, parse_opencode_go_probe,
};

/// Default cooldown between automatic on-demand CLI quota probes.
pub const PROBE_CACHE_TTL_SECS: u64 = 60;
/// Default hard wall-clock timeout per CLI probe.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Result of attempting one provider's official CLI quota probe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProbeState {
    Updated,
    Cached,
    Skipped,
    Unavailable { reason: String },
}

/// Per-provider probe status returned alongside the refreshed [`RateLimitStore`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderProbeOutcome {
    /// Native cloud provider when applicable (`None` for external CLI subscriptions like OpenCode Go).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<CloudProvider>,
    pub source: String,
    #[serde(flatten)]
    pub state: ProbeState,
}

/// Controls which official CLI probes run and whether cached snapshots are reused.
#[derive(Clone, Debug)]
pub struct ProbeOptions {
    /// Bypass [`ttl_secs`] and re-run eligible CLI probes immediately.
    pub force: bool,
    /// Minimum age in seconds before an automatic (non-forced) refresh re-probes.
    pub ttl_secs: u64,
    /// Wall-clock timeout per CLI probe.
    pub timeout: Duration,
    /// Probe `claude -p ...` `get_usage` when installed.
    pub probe_claude: bool,
    /// Probe `agy usage --json` / `antigravity usage --json` when installed.
    pub probe_antigravity: bool,
    /// Probe `codex app-server` `account/rateLimits/read` when installed.
    pub probe_codex: bool,
    /// Probe `opencode api` / `opencode stats` for OpenCode Go when installed.
    pub probe_opencode: bool,
}

impl Default for ProbeOptions {
    fn default() -> Self {
        Self {
            force: false,
            ttl_secs: PROBE_CACHE_TTL_SECS,
            timeout: DEFAULT_PROBE_TIMEOUT,
            probe_claude: true,
            probe_antigravity: true,
            probe_codex: true,
            probe_opencode: true,
        }
    }
}

/// Combined output of [`refresh_limits`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProbeResult {
    pub store: RateLimitStore,
    pub outcomes: Vec<ProviderProbeOutcome>,
    pub updated: bool,
}

/// Locate the official `codex` CLI binary (`$TASUKE_CODEX_BIN` or `$PATH`).
/// Never borrows another app's private internal binaries.
pub fn find_codex_binary() -> Option<PathBuf> {
    find_cli_binary("TASUKE_CODEX_BIN", "codex")
}

/// Locate the official `opencode` CLI binary (`$TASUKE_OPENCODE_BIN` or `$PATH`).
pub fn find_opencode_binary() -> Option<PathBuf> {
    find_cli_binary("TASUKE_OPENCODE_BIN", "opencode")
}

fn find_cli_binary(env_override: &str, name: &str) -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os(env_override).filter(|v| !v.is_empty()) {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Run cached or forced official CLI quota probes, persist any new snapshots
/// atomically to `limits_path` (mode `0600`), and return the updated store.
pub fn refresh_limits(limits_path: &Path, opts: ProbeOptions) -> ProbeResult {
    refresh_limits_with_bins(
        limits_path,
        opts,
        claude_cli::find_binary(),
        acp::find_binary(),
        find_codex_binary(),
        find_opencode_binary(),
        now_unix(),
    )
}

enum ProbePayload {
    Cloud(RateLimitSnapshot),
    External(ExternalLimitSnapshot),
}

fn refresh_limits_with_bins(
    limits_path: &Path,
    opts: ProbeOptions,
    claude_bin: Option<PathBuf>,
    agy_bin: Option<PathBuf>,
    codex_bin: Option<PathBuf>,
    opencode_bin: Option<PathBuf>,
    now_secs: u64,
) -> ProbeResult {
    let mut store = RateLimitStore::load(limits_path);
    let mut outcomes: Vec<ProviderProbeOutcome> = Vec::new();
    let mut jobs: Vec<(
        Option<CloudProvider>,
        &'static str,
        std::thread::JoinHandle<Result<ProbePayload, String>>,
    )> = Vec::new();

    if opts.probe_claude {
        if let Some(bin) = claude_bin {
            if !opts.force
                && is_fresh(&store, CloudProvider::Anthropic, LimitAuthKind::ClaudeCli, "claude-cli", now_secs, opts.ttl_secs)
            {
                outcomes.push(ProviderProbeOutcome {
                    provider: Some(CloudProvider::Anthropic),
                    source: "Claude Code".into(),
                    state: ProbeState::Cached,
                });
            } else {
                let timeout = opts.timeout;
                let handle = std::thread::Builder::new()
                    .name("tasuke-probe-claude".into())
                    .spawn(move || probe_claude_with_binary(&bin, timeout, now_secs).map(ProbePayload::Cloud));
                if let Ok(h) = handle {
                    jobs.push((Some(CloudProvider::Anthropic), "Claude Code", h));
                }
            }
        } else {
            outcomes.push(ProviderProbeOutcome {
                provider: Some(CloudProvider::Anthropic),
                source: "Claude Code".into(),
                state: ProbeState::Skipped,
            });
        }
    }

    if opts.probe_antigravity {
        if let Some(bin) = agy_bin {
            if !opts.force
                && is_fresh(&store, CloudProvider::Google, LimitAuthKind::Acp, "antigravity", now_secs, opts.ttl_secs)
            {
                outcomes.push(ProviderProbeOutcome {
                    provider: Some(CloudProvider::Google),
                    source: "Antigravity CLI".into(),
                    state: ProbeState::Cached,
                });
            } else {
                let timeout = opts.timeout;
                let handle = std::thread::Builder::new()
                    .name("tasuke-probe-agy".into())
                    .spawn(move || probe_antigravity_with_binary(&bin, timeout, now_secs).map(ProbePayload::Cloud));
                if let Ok(h) = handle {
                    jobs.push((Some(CloudProvider::Google), "Antigravity CLI", h));
                }
            }
        } else {
            outcomes.push(ProviderProbeOutcome {
                provider: Some(CloudProvider::Google),
                source: "Antigravity CLI".into(),
                state: ProbeState::Skipped,
            });
        }
    }

    if opts.probe_codex {
        if let Some(bin) = codex_bin {
            if !opts.force
                && is_fresh(&store, CloudProvider::OpenAi, LimitAuthKind::Subscription, "codex-cli", now_secs, opts.ttl_secs)
            {
                outcomes.push(ProviderProbeOutcome {
                    provider: Some(CloudProvider::OpenAi),
                    source: "Codex CLI".into(),
                    state: ProbeState::Cached,
                });
            } else {
                let timeout = opts.timeout;
                let handle = std::thread::Builder::new()
                    .name("tasuke-probe-codex".into())
                    .spawn(move || probe_codex_with_binary(&bin, timeout, now_secs).map(ProbePayload::Cloud));
                if let Ok(h) = handle {
                    jobs.push((Some(CloudProvider::OpenAi), "Codex CLI", h));
                }
            }
        } else {
            outcomes.push(ProviderProbeOutcome {
                provider: Some(CloudProvider::OpenAi),
                source: "Codex CLI".into(),
                state: ProbeState::Skipped,
            });
        }
    }

    if opts.probe_opencode {
        if let Some(bin) = opencode_bin {
            if !opts.force && is_external_fresh(&store, "opencode-go", now_secs, opts.ttl_secs) {
                outcomes.push(ProviderProbeOutcome {
                    provider: None,
                    source: "OpenCode CLI".into(),
                    state: ProbeState::Cached,
                });
            } else {
                let timeout = opts.timeout;
                let handle = std::thread::Builder::new()
                    .name("tasuke-probe-opencode".into())
                    .spawn(move || probe_opencode_go_with_binary(&bin, timeout, now_secs).map(ProbePayload::External));
                if let Ok(h) = handle {
                    jobs.push((None, "OpenCode CLI", h));
                }
            }
        } else {
            outcomes.push(ProviderProbeOutcome {
                provider: None,
                source: "OpenCode CLI".into(),
                state: ProbeState::Skipped,
            });
        }
    }

    let mut updated = false;
    for (provider, source, handle) in jobs {
        match handle.join() {
            Ok(Ok(ProbePayload::Cloud(snap))) => {
                store.upsert(snap);
                updated = true;
                outcomes.push(ProviderProbeOutcome {
                    provider,
                    source: source.into(),
                    state: ProbeState::Updated,
                });
            }
            Ok(Ok(ProbePayload::External(ext))) => {
                store.upsert_external(ext);
                updated = true;
                outcomes.push(ProviderProbeOutcome {
                    provider,
                    source: source.into(),
                    state: ProbeState::Updated,
                });
            }
            Ok(Err(reason)) => {
                outcomes.push(ProviderProbeOutcome {
                    provider,
                    source: source.into(),
                    state: ProbeState::Unavailable { reason },
                });
            }
            Err(_) => {
                outcomes.push(ProviderProbeOutcome {
                    provider,
                    source: source.into(),
                    state: ProbeState::Unavailable { reason: "probe thread panicked".into() },
                });
            }
        }
    }

    if updated {
        // Re-merge against disk in case a passive turn wrote to limits.json while probing.
        let mut on_disk = RateLimitStore::load(limits_path);
        for snap in &store.snapshots {
            on_disk.upsert(snap.clone());
        }
        for ext in &store.external {
            on_disk.upsert_external(ext.clone());
        }
        let _ = on_disk.save(limits_path);
        store = on_disk;
    }

    ProbeResult { store, outcomes, updated }
}

fn is_fresh(
    store: &RateLimitStore,
    provider: CloudProvider,
    auth_kind: LimitAuthKind,
    account_key: &str,
    now_secs: u64,
    ttl_secs: u64,
) -> bool {
    store.snapshots.iter().any(|s| {
        s.provider == provider
            && s.auth_kind == auth_kind
            && s.account_key == account_key
            && !s.windows.is_empty()
            && now_secs.saturating_sub(s.observed_at) < ttl_secs
    })
}

fn is_external_fresh(store: &RateLimitStore, id: &str, now_secs: u64, ttl_secs: u64) -> bool {
    store
        .external
        .iter()
        .any(|e| e.id == id && now_secs.saturating_sub(e.observed_at) < ttl_secs)
}

/// Probe the official Claude Code CLI via zero-token `initialize` + `get_usage` control requests.
pub fn probe_claude_usage(timeout: Duration) -> Result<RateLimitSnapshot, String> {
    let bin = claude_cli::find_binary().ok_or_else(|| "claude CLI not installed".to_owned())?;
    probe_claude_with_binary(&bin, timeout, now_unix())
}

pub(crate) fn probe_claude_with_binary(
    binary: &Path,
    timeout: Duration,
    now_secs: u64,
) -> Result<RateLimitSnapshot, String> {
    let mut cmd = claude_cli::command(binary);
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
        "--tools",
        "",
        "--strict-mcp-config",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .process_group(0);

    let mut child = cmd.spawn().map_err(|e| format!("starting {}: {e}", binary.display()))?;
    let mut stdin = child.stdin.take().ok_or_else(|| "missing stdin pipe".to_owned())?;
    let stdout = child.stdout.take().ok_or_else(|| "missing stdout pipe".to_owned())?;

    let (tx, rx) = mpsc::channel::<Value>();
    let reader = std::thread::Builder::new()
        .name("tasuke-claude-probe-read".into())
        .spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(t)
                    && tx.send(v).is_err()
                {
                    break;
                }
            }
        })
        .map_err(|e| format!("spawning claude reader: {e}"))?;

    let deadline = Instant::now() + timeout;
    let res = (|| -> Result<RateLimitSnapshot, String> {
        let init_req = json!({
            "type": "control_request",
            "request_id": "init-1",
            "request": { "subtype": "initialize" }
        });
        let usage_req = json!({
            "type": "control_request",
            "request_id": "usage-1",
            "request": { "subtype": "get_usage" }
        });
        write_rpc_line(&mut stdin, &init_req)?;
        write_rpc_line(&mut stdin, &usage_req)?;

        let mut init_resp: Option<Value> = None;
        let usage_resp: Value = loop {
            let now = Instant::now();
            if now >= deadline {
                return Err("timed out waiting for claude get_usage".into());
            }
            let wait = (deadline - now).min(Duration::from_millis(100));
            match rx.recv_timeout(wait) {
                Ok(msg) => {
                    if msg.get("type").and_then(Value::as_str) != Some("control_response") {
                        continue;
                    }
                    let req_id = msg.pointer("/response/request_id").and_then(Value::as_str).unwrap_or("");
                    let subtype = msg.pointer("/response/subtype").and_then(Value::as_str).unwrap_or("");
                    if req_id == "init-1" && subtype == "success" {
                        init_resp = Some(msg);
                    } else if req_id == "usage-1" {
                        if subtype != "success" {
                            let err = msg
                                .pointer("/response/error")
                                .and_then(Value::as_str)
                                .unwrap_or("claude get_usage failed");
                            return Err(err.to_owned());
                        }
                        break msg;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("claude exited before returning usage".into());
                }
            }
        };

        parse_claude_usage_json(&usage_resp, init_resp.as_ref(), now_secs)
            .ok_or_else(|| "claude returned no subscription rate-limit windows (sign in with claude.ai)".into())
    })();

    drop(stdin);
    acp::terminate_process_group(&mut child, Duration::from_millis(200));
    let _ = reader.join();
    res
}

/// Probe the official Antigravity CLI via `agy usage --json`.
pub fn probe_antigravity_usage(timeout: Duration) -> Result<RateLimitSnapshot, String> {
    let bin = acp::find_binary().ok_or_else(|| "antigravity / agy CLI not installed".to_owned())?;
    probe_antigravity_with_binary(&bin, timeout, now_unix())
}

pub(crate) fn probe_antigravity_with_binary(
    binary: &Path,
    timeout: Duration,
    now_secs: u64,
) -> Result<RateLimitSnapshot, String> {
    let mut cmd = acp::command(binary);
    cmd.args(["usage", "--json"]);
    let (status, out_str, err_str) = run_command_bounded(cmd, timeout, "agy usage")?;
    let trimmed = out_str.trim();

    if !status.success() {
        let msg = first_line(if !err_str.trim().is_empty() { err_str.trim() } else { trimmed });
        return Err(if msg.is_empty() { format!("agy usage exited with {status}") } else { msg });
    }
    if trimmed.is_empty() {
        return Err("agy usage returned empty output".into());
    }
    let parsed: Value = serde_json::from_str(trimmed).map_err(|_| {
        let hint = first_line(trimmed);
        if hint.is_empty() { "agy usage did not return JSON".into() } else { hint }
    })?;
    parse_antigravity_usage_json(&parsed, now_secs)
        .ok_or_else(|| "agy usage response did not contain quota buckets".into())
}

/// Probe the official Codex CLI via `codex app-server` JSON-RPC `account/rateLimits/read`.
pub fn probe_codex_rate_limits(timeout: Duration) -> Result<RateLimitSnapshot, String> {
    let bin = find_codex_binary().ok_or_else(|| "codex CLI not installed".to_owned())?;
    probe_codex_with_binary(&bin, timeout, now_unix())
}

pub(crate) fn probe_codex_with_binary(
    binary: &Path,
    timeout: Duration,
    now_secs: u64,
) -> Result<RateLimitSnapshot, String> {
    let mut cmd = Command::new(binary);
    cmd.arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);

    let mut child = cmd.spawn().map_err(|e| format!("starting {}: {e}", binary.display()))?;
    let mut stdin = child.stdin.take().ok_or_else(|| "missing stdin pipe".to_owned())?;
    let stdout = child.stdout.take().ok_or_else(|| "missing stdout pipe".to_owned())?;

    let (tx, rx) = mpsc::channel::<Value>();
    let reader = std::thread::Builder::new()
        .name("tasuke-codex-probe-read".into())
        .spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(t)
                    && tx.send(v).is_err()
                {
                    break;
                }
            }
        })
        .map_err(|e| format!("spawning codex reader: {e}"))?;

    let deadline = Instant::now() + timeout;
    let res = (|| -> Result<RateLimitSnapshot, String> {
        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": {
                    "name": acp::CLIENT_NAME,
                    "title": acp::CLIENT_TITLE,
                    "version": acp::CLIENT_VERSION,
                }
            }
        });
        write_rpc_line(&mut stdin, &init)?;
        wait_rpc_response(&rx, 1, deadline)?;

        let initialized = json!({ "jsonrpc": "2.0", "method": "initialized" });
        write_rpc_line(&mut stdin, &initialized)?;

        let read = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "account/rateLimits/read",
            "params": { "excludeResetCreditDetails": true }
        });
        write_rpc_line(&mut stdin, &read)?;
        let resp = wait_rpc_response(&rx, 2, deadline)?;
        let result = resp.get("result").ok_or_else(|| "codex rateLimits response missing result".to_owned())?;
        parse_codex_rate_limits_json(result, now_secs)
            .ok_or_else(|| "codex returned no ChatGPT rate-limit windows (sign in with ChatGPT in codex)".into())
    })();

    drop(stdin);
    acp::terminate_process_group(&mut child, Duration::from_millis(200));
    let _ = reader.join();
    res
}

/// Probe the official OpenCode CLI for **OpenCode Go** status, available models, and 7d stats.
pub fn probe_opencode_go(timeout: Duration) -> Result<ExternalLimitSnapshot, String> {
    let bin = find_opencode_binary().ok_or_else(|| "opencode CLI not installed".to_owned())?;
    probe_opencode_go_with_binary(&bin, timeout, now_unix())
}

pub(crate) fn probe_opencode_go_with_binary(
    binary: &Path,
    timeout: Duration,
    now_secs: u64,
) -> Result<ExternalLimitSnapshot, String> {
    let deadline = Instant::now() + timeout;
    let rem = || deadline.saturating_duration_since(Instant::now());

    let provider_json = run_opencode_json(binary, &["api", "GET", "/api/provider/opencode-go"], rem())?;
    let integration_json = run_opencode_json(binary, &["api", "GET", "/api/integration/opencode"], rem()).ok();
    let models_json = run_opencode_json(binary, &["api", "GET", "/api/model"], rem()).ok();
    let stats_json = run_opencode_json(binary, &["stats", "--days", "7", "--models", "--json"], rem()).ok();

    parse_opencode_go_probe(
        &provider_json,
        integration_json.as_ref(),
        models_json.as_ref(),
        stats_json.as_ref(),
        now_secs,
    )
    .ok_or_else(|| "OpenCode Go is not enabled in opencode".into())
}

fn run_opencode_json(binary: &Path, args: &[&str], timeout: Duration) -> Result<Value, String> {
    if timeout.is_zero() {
        return Err("timed out waiting for opencode".into());
    }
    let mut cmd = Command::new(binary);
    cmd.args(args);
    let (status, out, err) = run_command_bounded(cmd, timeout, "opencode")?;
    let trimmed = out.trim();
    if !status.success() {
        let msg = first_line(if !err.trim().is_empty() { err.trim() } else { trimmed });
        return Err(if msg.is_empty() { format!("opencode exited with {status}") } else { msg });
    }
    serde_json::from_str(trimmed).map_err(|_| {
        let hint = first_line(trimmed);
        if hint.is_empty() { "opencode did not return JSON".into() } else { hint }
    })
}

fn run_command_bounded(
    mut cmd: Command,
    timeout: Duration,
    label: &str,
) -> Result<(std::process::ExitStatus, String, String), String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = cmd.spawn().map_err(|e| format!("running {label}: {e}"))?;
    let mut stdout = child.stdout.take().ok_or_else(|| "missing stdout pipe".to_owned())?;
    let mut stderr = child.stderr.take().ok_or_else(|| "missing stderr pipe".to_owned())?;

    let (tx, rx) = mpsc::channel::<(Vec<u8>, Vec<u8>)>();
    let reader = std::thread::Builder::new()
        .name(format!("tasuke-{label}-read"))
        .spawn(move || {
            let mut out = Vec::new();
            let mut err = Vec::new();
            let _ = stdout.read_to_end(&mut out);
            let _ = stderr.read_to_end(&mut err);
            let _ = tx.send((out, err));
        })
        .map_err(|e| format!("spawning reader: {e}"))?;

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    acp::terminate_process_group(&mut child, Duration::from_millis(200));
                    let _ = reader.join();
                    return Err(format!("timed out waiting for {label}"));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                acp::terminate_process_group(&mut child, Duration::from_millis(200));
                let _ = reader.join();
                return Err(format!("waiting on {label}: {e}"));
            }
        }
    };

    let (out_bytes, err_bytes) = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    let _ = reader.join();
    Ok((
        status,
        String::from_utf8_lossy(&out_bytes).into_owned(),
        String::from_utf8_lossy(&err_bytes).into_owned(),
    ))
}

fn write_rpc_line(stdin: &mut impl Write, v: &Value) -> Result<(), String> {
    let line = format!("{v}\n");
    stdin.write_all(line.as_bytes()).map_err(|e| format!("writing JSON-RPC: {e}"))?;
    stdin.flush().map_err(|e| format!("flushing JSON-RPC: {e}"))
}

fn wait_rpc_response(rx: &mpsc::Receiver<Value>, expected_id: u64, deadline: Instant) -> Result<Value, String> {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err("timed out waiting for codex app-server".into());
        }
        let wait = (deadline - now).min(Duration::from_millis(100));
        match rx.recv_timeout(wait) {
            Ok(msg) => {
                if msg.get("id").and_then(Value::as_u64) == Some(expected_id) {
                    if let Some(err) = msg.get("error") {
                        let m = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("JSON-RPC error");
                        return Err(m.to_owned());
                    }
                    return Ok(msg);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("codex app-server exited before responding".into());
            }
        }
    }
}

fn first_line(s: &str) -> String {
    s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(180).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn probes_claude_antigravity_codex_and_opencode_and_caches_by_ttl() {
        let dir = std::env::temp_dir().join(format!("tasuke-limits-probe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let claude_calls = dir.join("claude-calls.log");
        let claude = write_script(
            &dir,
            "fake-claude",
            &format!(
                r#"echo "called" >> "{}"
while IFS= read -r line; do
  case "$line" in
    *'"subtype":"initialize"'*)
      echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"init-1","response":{{"models":[{{"value":"opus","displayName":"Opus 5.5"}},{{"value":"sonnet","displayName":"Sonnet 5.5"}}],"account":{{"email":"scott@example.com","subscriptionType":"Claude Max"}}}}}}}}'
      ;;
    *'"subtype":"get_usage"'*)
      echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"usage-1","response":{{"subscription_type":"max","rate_limits_available":true,"rate_limits":{{"limits":[{{"kind":"session","group":"session","percent":12,"severity":"normal","resets_at":null}},{{"kind":"weekly_all","group":"weekly","percent":75,"percent_precise":74.3,"severity":"warning","resets_at":"2026-12-20T05:00:00+00:00"}},{{"kind":"weekly_scoped","group":"weekly","percent":100,"severity":"critical","resets_at":"2026-12-20T05:00:00+00:00","scope":{{"model":{{"display_name":"Fable"}}}},"scope_key":"fable"}}],"extra_usage":{{"is_enabled":false}}}}}}}}}}'
      exit 0
      ;;
  esac
done"#,
                claude_calls.display()
            ),
        );

        let agy_log = dir.join("agy-calls.log");
        let agy = write_script(
            &dir,
            "fake-agy",
            &format!(
                r#"echo "$@" >> "{}"
cat <<'EOF'
{{"status":"SUCCESS","command":{{"name":"usage","data":{{"groups":[{{"name":"Gemini Models","description":"Models within this group: Gemini 4 Neon","buckets":[{{"id":"gemini-5h","window":"5h","remaining_fraction":0.72,"reset_time":"2026-12-18T20:15:53Z"}}]}}]}}}}}}
EOF"#,
                agy_log.display()
            ),
        );

        let codex_seen = dir.join("codex-init.log");
        let codex = write_script(
            &dir,
            "fake-codex",
            &format!(
                r#"while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      echo "$line" > "{}"
      echo '{{"id":1,"result":{{"userAgent":"tasuke"}}}}'
      ;;
    *'"method":"account/rateLimits/read"'*)
      echo '{{"id":2,"result":{{"ordinaryUsageAllowed":true,"rateLimits":{{"limitId":"codex","primary":{{"usedPercent":45,"windowDurationMins":10080,"resetsAt":1797963157}},"planType":"plus"}}}}}}'
      ;;
  esac
done"#,
                codex_seen.display()
            ),
        );

        let opencode = write_script(
            &dir,
            "fake-opencode",
            r#"case "$*" in
  *"/api/provider/opencode-go"*)
    echo '{"data":{"id":"opencode-go","name":"OpenCode Go","activation":"enabled"}}'
    ;;
  *"/api/integration/opencode"*)
    echo '{"data":{"id":"opencode","methods":[{"id":"device","form":[{"key":"server","default":"https://opencode.ai/console"}]}],"connections":[{"label":"Default","method":"oauth"}]}}'
    ;;
  *"/api/model"*)
    echo '{"data":[{"id":"qwen4-max","providerID":"opencode-go","type":"chat","name":"Qwen4 Max"},{"id":"claude-haiku-5-5","providerID":"opencode-go","type":"chat","name":"Claude Haiku 5.5"}]}'
    ;;
  *"stats"*)
    echo '{"sessions":2,"prompts":9,"tokens":{"input":42000,"output":3000}}'
    ;;
esac"#,
        );

        let limits_path = dir.join("limits.json");
        let opts = ProbeOptions {
            force: false,
            ttl_secs: 60,
            timeout: Duration::from_secs(5),
            probe_claude: true,
            probe_antigravity: true,
            probe_codex: true,
            probe_opencode: true,
        };
        let first = refresh_limits_with_bins(
            &limits_path,
            opts.clone(),
            Some(claude.clone()),
            Some(agy.clone()),
            Some(codex.clone()),
            Some(opencode.clone()),
            1_797_617_000,
        );
        assert!(first.updated);
        assert_eq!(first.store.snapshots.len(), 3);
        assert_eq!(first.store.external.len(), 1);
        assert_eq!(first.store.external[0].id, "opencode-go");
        assert_eq!(first.store.external[0].models, vec!["Claude Haiku 5.5", "Qwen4 Max"]);
        assert!(first.outcomes.iter().all(|o| o.state == ProbeState::Updated), "{:?}", first.outcomes);

        // Verify Claude snapshot parsed 5h, weekly, and Fable weekly scoped windows.
        let claude_snap = first
            .store
            .for_provider(CloudProvider::Anthropic, Some(LimitAuthKind::ClaudeCli))
            .expect("claude snap");
        assert_eq!(claude_snap.windows.len(), 3);
        assert!(claude_snap.windows.iter().any(|w| w.id == "seven_day_fable" && w.label == "Fable · Weekly"));

        // Verify honest clientInfo was sent to codex app-server.
        let init_line = fs::read_to_string(&codex_seen).unwrap();
        assert!(init_line.contains(r#""name":"tasuke""#), "unexpected init: {init_line}");

        // Second non-forced call within TTL should hit cache without spawning any CLI.
        let second = refresh_limits_with_bins(
            &limits_path,
            opts.clone(),
            Some(claude.clone()),
            Some(agy.clone()),
            Some(codex.clone()),
            Some(opencode.clone()),
            1_797_617_030,
        );
        assert!(!second.updated);
        assert!(second.outcomes.iter().all(|o| o.state == ProbeState::Cached));
        assert_eq!(fs::read_to_string(&agy_log).unwrap().lines().count(), 1);
        assert_eq!(fs::read_to_string(&claude_calls).unwrap().lines().count(), 1);

        // Forced call bypasses TTL and probes again.
        let forced = refresh_limits_with_bins(
            &limits_path,
            ProbeOptions { force: true, ..opts },
            Some(claude),
            Some(agy),
            Some(codex),
            Some(opencode),
            1_797_617_035,
        );
        assert!(forced.updated);
        assert!(forced.outcomes.iter().all(|o| o.state == ProbeState::Updated));
        assert_eq!(fs::read_to_string(&agy_log).unwrap().lines().count(), 2);
        assert_eq!(fs::read_to_string(&claude_calls).unwrap().lines().count(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_unavailable_when_agy_is_signed_out() {
        let dir = std::env::temp_dir().join(format!("tasuke-limits-probe-err-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let agy = write_script(&dir, "fake-agy-err", r#"echo "Error: Please sign in to view account usage.""#);
        let err = probe_antigravity_with_binary(&agy, Duration::from_secs(3), 1_797_617_000).unwrap_err();
        assert!(err.contains("Please sign in"), "err was: {err}");
        let _ = fs::remove_dir_all(&dir);
    }
}

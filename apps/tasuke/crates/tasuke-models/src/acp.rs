//! Official Google Antigravity Agent Client Protocol (ACP) integration.
//!
//! Runs the unmodified `antigravity` / `agy` CLI over stdio JSON-RPC (`acp --stdio`)
//! and identifies Tasuke honestly via `clientInfo: { name: "tasuke", ... }`.
//!
//! Compliance boundaries:
//! - Tasuke never reads, extracts, stores, or proxies Google OAuth tokens.
//! - Authentication is owned entirely by the unmodified `antigravity` / `agy`
//!   CLI (ACP `authenticate` for browser sign-in, `acp --login` for interactive
//!   terminal sign-in), which also chooses where the sign-in is kept: the desktop
//!   keyring, or a file under `--gemini-dir` in an SSH session (see [`command`]).
//!   Tasuke's own `--gemini-dir` separates Antigravity's settings, logs and
//!   conversations, but not a sign-in in the keyring.
//! - Never spoofs another client's `clientInfo.name` (e.g. `zed`, `xcode`, `t3code`).

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::cloud::CloudModelInfo;
use crate::config::Paths;

/// Honest ACP client identifier sent in `initialize.params.clientInfo.name`.
pub const CLIENT_NAME: &str = "tasuke";
/// Human-readable ACP client title sent in `initialize.params.clientInfo.title`.
pub const CLIENT_TITLE: &str = "Tasuke";
/// ACP client version sent in `initialize.params.clientInfo.version`.
pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Relative `--app-data-dir` name passed to `antigravity acp` (must not be absolute).
pub const APP_DATA_DIR_NAME: &str = "tasuke-antigravity";
/// Default model slug used when a user selects `google/default` (Antigravity's own default).
pub const DEFAULT_MODEL_ID: &str = "default";
/// ACP `authenticate` method ID for personal Google browser OAuth.
pub const OAUTH_PERSONAL_METHOD_ID: &str = "oauth-personal";

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const AUTH_TIMEOUT: Duration = Duration::from_secs(300);

/// Result of probing the official Antigravity ACP server on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcpStatus {
    /// Neither `antigravity` nor `agy` was found on `$PATH` (or `$TASUKE_ANTIGRAVITY_BIN`).
    BinaryMissing,
    /// The binary is installed and speaks ACP, but the user has not signed in yet.
    NotSignedIn { binary: PathBuf, agent_name: String },
    /// Signed in and ready; lists the models Antigravity exposes to `clientInfo.name = "tasuke"`.
    Ready {
        binary: PathBuf,
        agent_name: String,
        models: Vec<CloudModelInfo>,
        current_model: Option<String>,
    },
    /// The binary could not be initialized or returned an unexpected error.
    Error(String),
}

impl AcpStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, AcpStatus::Ready { .. })
    }
}

/// Locate the official `antigravity` or `agy` CLI binary.
///
/// Checks `$TASUKE_ANTIGRAVITY_BIN` first (explicit override / tests), then
/// searches `$PATH` for `antigravity` and `agy`. Never borrows another app's
/// private internal binaries (such as `~/.t3/tools/`).
pub fn find_binary() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("TASUKE_ANTIGRAVITY_BIN").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for name in ["antigravity", "agy"] {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Ensure Tasuke's isolated `--gemini-dir` exists with mode `0700`.
pub fn ensure_gemini_dir(paths: &Paths) -> io::Result<PathBuf> {
    let dir = paths.antigravity_gemini_dir();
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    fs::create_dir_all(&dir)?;
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    Ok(dir)
}

/// Build the honest ACP `initialize` JSON-RPC request.
pub fn initialize_request(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": {},
            "clientInfo": {
                "name": CLIENT_NAME,
                "title": CLIENT_TITLE,
                "version": CLIENT_VERSION,
            }
        }
    })
}

/// What marks an SSH session to Antigravity (any one of them does).
const SSH_SESSION_VARS: [&str; 3] = ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"];

/// The Antigravity command, with the environment every Tasuke process must
/// start it in.
///
/// Antigravity keeps its sign-in in the desktop keyring, except when it sees
/// an SSH variable: then it uses a file under `--gemini-dir`, and neither place
/// looks in the other. A shell on the desktop can inherit such a variable (T3
/// Code sets `SSH_CONNECTION` for its Antigravity agents), and there `tasuke
/// account list` would say "not signed in" to an account the window and the
/// agent service are using. On this computer's own desktop the variables are
/// dropped, so all of Tasuke sees one sign-in. A real SSH login has no
/// `WAYLAND_DISPLAY` and is left alone: it may have no keyring to unlock.
pub fn command(binary: &Path) -> Command {
    let mut cmd = Command::new(binary);
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        for var in SSH_SESSION_VARS {
            cmd.env_remove(var);
        }
    }
    cmd
}

/// Standard arguments for spawning the unmodified `antigravity acp --stdio` server.
pub fn stdio_args(gemini_dir: &Path) -> Vec<String> {
    stdio_args_for_mode(gemini_dir, false)
}

/// Arguments for spawning `antigravity acp --stdio`, optionally enabling
/// `--dangerously-skip-permissions` when the user selected Bypass permissions.
pub fn stdio_args_for_mode(gemini_dir: &Path, bypass_permissions: bool) -> Vec<String> {
    let mut args = vec![
        "acp".into(),
        "--stdio".into(),
        "--gemini-dir".into(),
        gemini_dir.display().to_string(),
        "--app-data-dir".into(),
        APP_DATA_DIR_NAME.into(),
    ];
    if bypass_permissions {
        args.push("--dangerously-skip-permissions".into());
    }
    args
}

/// Terminate an ACP child process and its entire process group (spawned with
/// `.process_group(0)`): send `SIGTERM` first so it can flush state, wait up
/// to `grace` for both the child and its group to exit, then escalate to
/// `SIGKILL` and reap the child.
pub fn terminate_process_group(child: &mut Child, grace: Duration) {
    let pgid = child.id() as libc::pid_t;
    let mut reaped = false;
    if pgid > 1 {
        // SAFETY: `pgid` came from `Command::process_group(0)` on this unreaped child.
        unsafe {
            libc::kill(-pgid, libc::SIGTERM);
        }
        let deadline = std::time::Instant::now() + grace;
        while std::time::Instant::now() < deadline {
            if !reaped && matches!(child.try_wait(), Ok(Some(_))) {
                reaped = true;
            }
            // SAFETY: signal 0 only checks whether any process remains in the group.
            let group_gone = unsafe { libc::kill(-pgid, 0) } != 0;
            if reaped && group_gone {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // SAFETY: as above.
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    } else {
        let _ = child.kill();
    }
    if !reaped {
        let _ = child.wait();
    }
}

/// Probe the installed Antigravity ACP binary: run `initialize` + `session/new`
/// to check auth status and discover available models without reading any token files.
pub fn probe(paths: &Paths) -> AcpStatus {
    let Some(binary) = find_binary() else {
        return AcpStatus::BinaryMissing;
    };
    let gemini_dir = match ensure_gemini_dir(paths) {
        Ok(d) => d,
        Err(e) => return AcpStatus::Error(format!("preparing Antigravity data dir: {e}")),
    };
    let cwd = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from("/tmp"));

    let mut child = match command(&binary)
        .args(stdio_args(&gemini_dir))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return AcpStatus::Error(format!("starting {}: {e}", binary.display())),
    };

    let Some(mut stdin) = child.stdin.take() else {
        terminate_process_group(&mut child, Duration::from_millis(200));
        return AcpStatus::Error("missing stdin pipe".into());
    };
    let Some(stdout) = child.stdout.take() else {
        terminate_process_group(&mut child, Duration::from_millis(200));
        return AcpStatus::Error("missing stdout pipe".into());
    };

    let init_line = format!("{}\n", initialize_request(1));
    let new_session_line = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": {
                "cwd": cwd.display().to_string(),
                "mcpServers": [],
            }
        })
    );
    // Keep stdin open until `session/new` replies: closing stdin on Antigravity
    // ACP cancels the server's request context, which aborts silent keyring
    // sign-in and causes `session/new` to falsely report `Authentication required`.
    if let Err(e) = stdin.write_all(init_line.as_bytes()).and_then(|()| stdin.flush()) {
        drop(stdin);
        terminate_process_group(&mut child, Duration::from_millis(200));
        return AcpStatus::Error(format!("writing ACP initialize: {e}"));
    }

    let (tx, rx) = mpsc::channel::<Value>();
    let reader_thread = std::thread::spawn(move || {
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

    let deadline = std::time::Instant::now() + PROBE_TIMEOUT;
    let mut agent_name = "Antigravity".to_owned();
    let mut init_ok = false;
    let mut result = None;

    while result.is_none() {
        let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
            break;
        };
        let msg = match rx.recv_timeout(rem) {
            Ok(v) => v,
            Err(_) => break,
        };
        match msg.get("id").and_then(Value::as_u64) {
            Some(1) => {
                if let Some(err) = msg.get("error") {
                    let m = err.get("message").and_then(Value::as_str).unwrap_or("initialize failed");
                    result = Some(AcpStatus::Error(m.to_owned()));
                } else {
                    init_ok = true;
                    if let Some(n) = msg.pointer("/result/agentInfo/name").and_then(Value::as_str)
                        && !n.is_empty()
                    {
                        agent_name = n.to_owned();
                    }
                    if let Err(e) = stdin.write_all(new_session_line.as_bytes()).and_then(|()| stdin.flush()) {
                        result = Some(AcpStatus::Error(format!("writing ACP session/new: {e}")));
                    }
                }
            }
            Some(2) => {
                if let Some(err) = msg.get("error") {
                    let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
                    let m = err.get("message").and_then(Value::as_str).unwrap_or("session/new failed");
                    if code == -32000 || m.to_ascii_lowercase().contains("auth") {
                        result = Some(AcpStatus::NotSignedIn { binary: binary.clone(), agent_name: agent_name.clone() });
                    } else {
                        result = Some(AcpStatus::Error(m.to_owned()));
                    }
                } else if let Some(res) = msg.get("result") {
                    let (models, current_model) = parse_session_models(res);
                    result = Some(AcpStatus::Ready {
                        binary: binary.clone(),
                        agent_name: agent_name.clone(),
                        models,
                        current_model,
                    });
                }
            }
            _ => {}
        }
    }

    drop(stdin);
    terminate_process_group(&mut child, Duration::from_millis(300));
    let _ = reader_thread.join();

    result.unwrap_or_else(|| {
        if init_ok {
            AcpStatus::Error("Antigravity ACP server timed out answering session/new".into())
        } else {
            AcpStatus::Error("Antigravity ACP server did not respond to initialize".into())
        }
    })
}

/// Extract `models.availableModels` and `models.currentModelId` from an ACP
/// `session/new` or `session/load` result.
pub fn parse_session_models(result: &Value) -> (Vec<CloudModelInfo>, Option<String>) {
    let current = result
        .pointer("/models/currentModelId")
        .or_else(|| result.pointer("/models/current_model_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let arr = result
        .pointer("/models/availableModels")
        .or_else(|| result.pointer("/models/available_models"))
        .and_then(Value::as_array);
    let mut models: Vec<CloudModelInfo> = arr
        .map(|items| {
            items
                .iter()
                .filter_map(|m| {
                    let id = m
                        .get("modelId")
                        .or_else(|| m.get("model_id"))
                        .or_else(|| m.get("id"))
                        .and_then(Value::as_str)?
                        .trim()
                        .to_owned();
                    if id.is_empty() {
                        return None;
                    }
                    let name = m
                        .get("name")
                        .or_else(|| m.get("displayName"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| s.trim().to_owned())
                        .unwrap_or_else(|| id.clone());
                    Some(CloudModelInfo { id, name, context: None })
                })
                .collect()
        })
        .unwrap_or_default();
    if models.is_empty()
        && let Some(ref cur) = current
    {
        models.push(CloudModelInfo { id: cur.clone(), name: cur.clone(), context: None });
    }
    (models, current)
}

/// Launch the official interactive `antigravity acp --login` command (for CLI use).
pub fn login_interactive(paths: &Paths) -> Result<AcpStatus, String> {
    let binary = find_binary().ok_or_else(|| {
        "Antigravity CLI (`antigravity` or `agy`) wasn't found on PATH. Install Antigravity from Sekka's catalog first."
            .to_owned()
    })?;
    let gemini_dir = ensure_gemini_dir(paths).map_err(|e| format!("preparing Antigravity data dir: {e}"))?;
    let status = command(&binary)
        .args([
            "acp",
            "--login",
            "--gemini-dir",
            &gemini_dir.display().to_string(),
            "--app-data-dir",
            APP_DATA_DIR_NAME,
        ])
        .status()
        .map_err(|e| format!("running `{} acp --login`: {e}", binary.display()))?;
    if !status.success() {
        return Err(format!("Antigravity login exited with status {}", status.code().unwrap_or(1)));
    }
    Ok(probe(paths))
}

/// Wait briefly for an ACP auth child to exit after its stdin is closed, then
/// terminate only that process (never its process group, because `xdg-open` may
/// have launched the user's web browser in the same group).
pub(crate) fn stop_auth_child(child: &mut Child, grace: Duration) {
    let deadline = std::time::Instant::now() + grace;
    while std::time::Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Choose the personal Google OAuth method ID advertised by `initialize`,
/// falling back to [`OAUTH_PERSONAL_METHOD_ID`].
fn select_oauth_method_id(init_result: &Value) -> String {
    if let Some(methods) = init_result.get("authMethods").and_then(Value::as_array) {
        if methods.iter().any(|m| m.get("id").and_then(Value::as_str) == Some(OAUTH_PERSONAL_METHOD_ID)) {
            return OAUTH_PERSONAL_METHOD_ID.to_owned();
        }
        if let Some(id) = methods
            .iter()
            .filter_map(|m| m.get("id").and_then(Value::as_str))
            .find(|id| id.starts_with("oauth"))
        {
            return id.to_owned();
        }
    }
    OAUTH_PERSONAL_METHOD_ID.to_owned()
}

/// Complete Google browser sign-in for the GUI over the official ACP stdio
/// `authenticate` (`oauth-personal`) flow.
///
/// Unlike `antigravity acp --login` (which is interactive terminal auth that
/// uses `https://antigravity.google/oauth-callback` and waits for an
/// authorization code on stdin), ACP `authenticate` starts Antigravity's own
/// local loopback callback server, opens the user's browser via `xdg-open`,
/// exchanges the code inside Antigravity, and saves its own credentials. The
/// browser isn't opened when Antigravity already has a sign-in it can use.
pub fn login_with_url_callback(
    paths: &Paths,
    cancel: &std::sync::atomic::AtomicBool,
    mut on_url: impl FnMut(&str),
) -> Result<AcpStatus, String> {
    use std::sync::atomic::Ordering;

    let binary = find_binary().ok_or_else(|| {
        "Antigravity CLI (`antigravity` or `agy`) wasn't found on PATH. Install Antigravity from Sekka's catalog first."
            .to_owned()
    })?;
    let gemini_dir = ensure_gemini_dir(paths).map_err(|e| format!("preparing Antigravity data dir: {e}"))?;
    let mut child = command(&binary)
        .args(stdio_args(&gemini_dir))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("starting `{} acp --stdio`: {e}", binary.display()))?;

    let mut stdin = match child.stdin.take() {
        Some(s) => s,
        None => {
            stop_auth_child(&mut child, Duration::from_millis(200));
            return Err("missing stdin pipe for Antigravity ACP sign-in".into());
        }
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => {
            drop(stdin);
            stop_auth_child(&mut child, Duration::from_millis(200));
            return Err("missing stdout pipe for Antigravity ACP sign-in".into());
        }
    };
    let stderr = child.stderr.take();

    let (tx_rpc, rx_rpc) = mpsc::channel::<Value>();
    let (tx_err, rx_err) = mpsc::channel::<String>();

    let tx_err_from_out = tx_err.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                if tx_rpc.send(v).is_err() {
                    break;
                }
            } else {
                let _ = tx_err_from_out.send(line);
            }
        }
    });
    if let Some(stderr) = stderr {
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                if tx_err.send(line).is_err() {
                    break;
                }
            }
        });
    } else {
        drop(tx_err);
    }

    let mut seen_url = false;
    let mut last_lines: Vec<String> = Vec::new();
    let mut drain_stderr = |rx_err: &mpsc::Receiver<String>| {
        while let Ok(line) = rx_err.try_recv() {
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
    };

    let init_line = format!("{}\n", initialize_request(1));
    if let Err(e) = stdin.write_all(init_line.as_bytes()).and_then(|()| stdin.flush()) {
        drop(stdin);
        stop_auth_child(&mut child, Duration::from_millis(300));
        return Err(format!("writing ACP initialize: {e}"));
    }

    let init_deadline = std::time::Instant::now() + PROBE_TIMEOUT;
    let method_id = loop {
        drain_stderr(&rx_err);
        if cancel.load(Ordering::SeqCst) {
            drop(stdin);
            stop_auth_child(&mut child, Duration::from_secs(1));
            return Err("Sign-in cancelled.".into());
        }
        if std::time::Instant::now() > init_deadline {
            drop(stdin);
            stop_auth_child(&mut child, Duration::from_secs(1));
            return Err("Antigravity ACP server did not respond to initialize.".into());
        }
        match rx_rpc.recv_timeout(Duration::from_millis(100)) {
            Ok(msg) if msg.get("id").and_then(Value::as_u64) == Some(1) => {
                if let Some(err) = msg.get("error") {
                    let m = err.get("message").and_then(Value::as_str).unwrap_or("initialize failed");
                    drop(stdin);
                    stop_auth_child(&mut child, Duration::from_secs(1));
                    return Err(format!("Antigravity sign-in failed: {m}"));
                }
                let result = msg.get("result").unwrap_or(&Value::Null);
                break select_oauth_method_id(result);
            }
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                drop(stdin);
                stop_auth_child(&mut child, Duration::from_millis(300));
                drain_stderr(&rx_err);
                let tail = last_lines.join(" · ");
                return Err(if tail.is_empty() {
                    "Antigravity ACP server exited before initialize completed.".into()
                } else {
                    format!("Antigravity sign-in failed: {tail}")
                });
            }
        }
    };

    let auth_line = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "authenticate",
            "params": {
                "methodId": method_id,
            }
        })
    );
    if let Err(e) = stdin.write_all(auth_line.as_bytes()).and_then(|()| stdin.flush()) {
        drop(stdin);
        stop_auth_child(&mut child, Duration::from_millis(300));
        return Err(format!("writing ACP authenticate: {e}"));
    }

    let deadline = std::time::Instant::now() + AUTH_TIMEOUT;
    loop {
        drain_stderr(&rx_err);
        if cancel.load(Ordering::SeqCst) {
            // Closing stdin tells Antigravity to cancel the pending browser sign-in cleanly.
            drop(stdin);
            stop_auth_child(&mut child, Duration::from_secs(1));
            return Err("Sign-in cancelled.".into());
        }
        if std::time::Instant::now() > deadline {
            drop(stdin);
            stop_auth_child(&mut child, Duration::from_secs(1));
            return Err("Timed out waiting for Google sign-in to complete.".into());
        }
        match rx_rpc.recv_timeout(Duration::from_millis(100)) {
            Ok(msg) if msg.get("id").and_then(Value::as_u64) == Some(2) => {
                drop(stdin);
                stop_auth_child(&mut child, Duration::from_secs(1));
                if let Some(err) = msg.get("error") {
                    let m = err.get("message").and_then(Value::as_str).unwrap_or("authentication failed");
                    let low = m.to_ascii_lowercase();
                    if low.contains("no browser is available") || low.contains("couldn't open a web browser") {
                        return Err(format!(
                            "{m} You can also run `tasuke account login google` in a terminal to sign in with an authorization code."
                        ));
                    }
                    return Err(format!("Antigravity sign-in failed: {m}"));
                }
                return Ok(probe(paths));
            }
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(status) = child.try_wait().map_err(|e| format!("waiting on sign-in: {e}"))? {
                    drop(stdin);
                    drain_stderr(&rx_err);
                    let tail = last_lines.join(" · ");
                    return Err(if tail.is_empty() {
                        format!(
                            "Antigravity sign-in exited unexpectedly with status {}",
                            status.code().unwrap_or(1)
                        )
                    } else {
                        format!("Antigravity sign-in failed: {tail}")
                    });
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                drop(stdin);
                stop_auth_child(&mut child, Duration::from_millis(300));
                drain_stderr(&rx_err);
                let tail = last_lines.join(" · ");
                return Err(if tail.is_empty() {
                    "Antigravity ACP server exited before sign-in finished.".into()
                } else {
                    format!("Antigravity sign-in failed: {tail}")
                });
            }
        }
    }
}

/// Sign out of Antigravity ACP and remove Tasuke's local `--gemini-dir` session data.
/// On the desktop, this also clears Antigravity's shared keyring sign-in.
pub fn logout(paths: &Paths) -> io::Result<()> {
    if let Some(binary) = find_binary() {
        let gemini_dir = paths.antigravity_gemini_dir();
        if gemini_dir.exists()
            && let Ok(mut child) = command(&binary)
                .args(stdio_args(&gemini_dir))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()
        {
            if let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) {
                let (tx, rx) = mpsc::channel::<Value>();
                let reader = std::thread::spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        if let Ok(v) = serde_json::from_str::<Value>(line.trim())
                            && tx.send(v).is_err()
                        {
                            break;
                        }
                    }
                });
                let _ = writeln!(stdin, "{}", initialize_request(1));
                let _ = stdin.flush();
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                let mut sent_logout = false;
                while let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) {
                    let Ok(msg) = rx.recv_timeout(rem) else { break };
                    match msg.get("id").and_then(Value::as_u64) {
                        Some(1) if !sent_logout => {
                            sent_logout = true;
                            let _ = writeln!(
                                stdin,
                                "{}",
                                json!({"jsonrpc": "2.0", "id": 2, "method": "logout", "params": {}})
                            );
                            let _ = stdin.flush();
                        }
                        Some(2) => break,
                        _ => {}
                    }
                }
                drop(stdin);
                terminate_process_group(&mut child, Duration::from_millis(300));
                let _ = reader.join();
            } else {
                terminate_process_group(&mut child, Duration::from_millis(300));
            }
        }
    }
    let dir = paths.data_dir.join("antigravity");
    match fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub(crate) fn extract_https_url(line: &str) -> Option<String> {
    let idx = line.find("https://")?;
    let rest = &line[idx..];
    let url: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | '<' | '>' | ')' | ']'))
        .collect();
    (url.len() > "https://".len()).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn fake_acp_script(dir: &Path, session_response: &str) -> PathBuf {
        let p = dir.join("fake-antigravity");
        let log = dir.join("seen-requests.jsonl");
        let script = format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentInfo":{{"name":"Fake Antigravity ACP","version":"1.0.0"}}}}}}'
      ;;
    *'"method":"session/new"'*)
      printf '%s\n' '{session_response}'
      ;;
  esac
done
"#,
            log = log.display(),
            session_response = session_response,
        );
        fs::write(&p, script).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn probe_sends_honest_client_info_and_detects_unauthenticated() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-acp-unauth-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = Paths::under(&root);
        let bin = fake_acp_script(&root, r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}"#);
        // SAFETY: guarded by ENV_LOCK across tests in this module.
        unsafe { std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin) };

        let status = probe(&paths);
        assert!(matches!(status, AcpStatus::NotSignedIn { ref agent_name, .. } if agent_name == "Fake Antigravity ACP"), "{status:?}");

        let seen = fs::read_to_string(root.join("seen-requests.jsonl")).unwrap();
        assert!(seen.contains(r#""name":"tasuke""#), "must send honest clientInfo.name: {seen}");
        assert!(seen.contains(r#""title":"Tasuke""#), "{seen}");

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::remove_var("TASUKE_ANTIGRAVITY_BIN") };
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn probe_parses_ready_models_from_session_new() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-acp-ready-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = Paths::under(&root);
        let bin = fake_acp_script(
            &root,
            r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s-1","models":{"currentModelId":"gemini-3-pro","availableModels":[{"modelId":"gemini-3-pro","name":"Gemini 3 Pro"},{"modelId":"gemini-3-flash","name":"Gemini 3 Flash"}]}}}"#,
        );
        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin) };

        let status = probe(&paths);
        match status {
            AcpStatus::Ready { agent_name, models, current_model, .. } => {
                assert_eq!(agent_name, "Fake Antigravity ACP");
                assert_eq!(current_model.as_deref(), Some("gemini-3-pro"));
                assert_eq!(models.len(), 2);
                assert_eq!(models[0].id, "gemini-3-pro");
                assert_eq!(models[1].name, "Gemini 3 Flash");
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::remove_var("TASUKE_ANTIGRAVITY_BIN") };
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn probe_keeps_stdin_open_until_session_new_completes() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-acp-stdin-open-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = Paths::under(&root);
        let bin = root.join("fake-antigravity-stdin-check");
        // Mimics real `agy acp --stdio`: if stdin closes while `session/new` is
        // in flight, context cancellation aborts silent auth and returns -32000.
        let script = r#"#!/bin/sh
# Only bash can tell a read that timed out from one at the end.
[ -n "$BASH_VERSION" ] || exec bash "$0" "$@"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"Fake Antigravity ACP","version":"1.0.0"}}}'
      ;;
    *'"method":"session/new"'*)
      # Non-blocking read of 1 byte with a short timeout: returns 0 (EOF) if
      # stdin is already closed, or >128 (timeout) if stdin is still open.
      if IFS= read -r -t 0.15 _extra; then
        printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}'
      else
        rc=$?
        if [ "$rc" -gt 128 ]; then
          printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s-open","models":{"currentModelId":"gemini-4-neon-high","availableModels":[{"modelId":"gemini-4-neon-high","name":"Gemini 4 Neon (High)"}]}}}'
        else
          printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required (stdin closed early)"}}'
        fi
      fi
      ;;
  esac
done
"#;
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin) };

        let status = probe(&paths);
        match status {
            AcpStatus::Ready { models, current_model, .. } => {
                assert_eq!(current_model.as_deref(), Some("gemini-4-neon-high"));
                assert_eq!(models.len(), 1);
            }
            other => panic!("expected Ready when stdin stays open, got {other:?}"),
        }

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::remove_var("TASUKE_ANTIGRAVITY_BIN") };
        let _ = fs::remove_dir_all(&root);
    }

    /// Antigravity keeps its sign-in in the keyring, but in a file when it sees
    /// an SSH variable. A desktop shell that inherited one must still find the
    /// sign-in the window made; a real SSH login is left to Antigravity.
    #[test]
    fn an_inherited_ssh_variable_does_not_hide_the_desktop_sign_in() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-acp-ssh-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = Paths::under(&root);
        let bin = root.join("fake-antigravity-ssh");
        // Signed in through the keyring only, as `agy` 1.5.14 is after the window's sign-in.
        let script = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"authMethods":[{"id":"oauth-personal"}]}}'
      ;;
    *'"method":"authenticate"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{}}'
      ;;
    *'"method":"session/new"'*)
      if [ -n "$SSH_CONNECTION$SSH_CLIENT$SSH_TTY" ]; then
        printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}'
      else
        printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s-1","models":{"currentModelId":"gemini-4-neon-high","availableModels":[{"modelId":"gemini-4-neon-high","name":"Gemini 4 Neon (High)"}]}}}'
      fi
      ;;
  esac
done
"#;
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        let vars = ["TASUKE_ANTIGRAVITY_BIN", "WAYLAND_DISPLAY", "SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"];
        let before = vars.map(|v| (v, std::env::var_os(v)));
        let mut on_desktop = Vec::new();
        // SAFETY (all of these): guarded by ENV_LOCK.
        unsafe {
            std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin);
            std::env::set_var("WAYLAND_DISPLAY", "wayland-test");
        }
        for var in SSH_SESSION_VARS {
            unsafe {
                SSH_SESSION_VARS.iter().for_each(|v| std::env::remove_var(v));
                std::env::set_var(var, "1.2.3.4 5 6.7.8.9 22");
            }
            on_desktop.push((var, probe(&paths)));
        }
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let login = login_with_url_callback(&paths, &cancel, |_| {});
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
        let over_ssh = probe(&paths);
        for (v, old) in before {
            match old {
                Some(old) => unsafe { std::env::set_var(v, old) },
                None => unsafe { std::env::remove_var(v) },
            }
        }

        for (var, status) in on_desktop {
            assert!(status.is_ready(), "with {var} on the desktop: {status:?}");
        }
        assert!(matches!(login, Ok(AcpStatus::Ready { .. })), "{login:?}");
        assert!(matches!(over_ssh, AcpStatus::NotSignedIn { .. }), "a real SSH login: {over_ssh:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_url_finds_google_oauth_link() {
        assert_eq!(
            extract_https_url("Open https://accounts.google.com/o/oauth2/auth?foo=1 to sign in.").as_deref(),
            Some("https://accounts.google.com/o/oauth2/auth?foo=1")
        );
    }

    #[test]
    fn login_uses_acp_authenticate_oauth_personal_and_probes_ready() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-acp-login-ok-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = Paths::under(&root);
        let log = root.join("login-requests.jsonl");
        let authed_marker = root.join("authed");
        let bin = root.join("fake-antigravity-auth");
        let script = format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentInfo":{{"name":"Fake Antigravity ACP","version":"1.0.0"}},"authMethods":[{{"id":"oauth-personal","name":"Log in with Google"}},{{"id":"gemini-api-key","name":"API key"}}]}} }}'
      ;;
    *'"method":"authenticate"'*)
      touch "{marker}"
      printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{}}}}'
      ;;
    *'"method":"session/new"'*)
      if [ -f "{marker}" ]; then
        printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s-1","models":{{"currentModelId":"gemini-3-pro","availableModels":[{{"modelId":"gemini-3-pro","name":"Gemini 3 Pro"}}]}}}}}}'
      else
        printf '%s\n' '{{"jsonrpc":"2.0","id":2,"error":{{"code":-32000,"message":"Authentication required"}}}}'
      fi
      ;;
  esac
done
"#,
            log = log.display(),
            marker = authed_marker.display(),
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin) };
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let status = login_with_url_callback(&paths, &cancel, |_| {}).expect("login should succeed");
        match status {
            AcpStatus::Ready { agent_name, models, .. } => {
                assert_eq!(agent_name, "Fake Antigravity ACP");
                assert_eq!(models.len(), 1);
                assert_eq!(models[0].id, "gemini-3-pro");
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        let seen = fs::read_to_string(&log).unwrap();
        assert!(seen.contains(r#""method":"authenticate""#), "{seen}");
        assert!(seen.contains(r#""methodId":"oauth-personal""#), "{seen}");
        assert!(seen.contains(r#""name":"tasuke""#), "{seen}");

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::remove_var("TASUKE_ANTIGRAVITY_BIN") };
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn login_surfaces_no_browser_error_with_cli_hint() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-acp-login-err-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = Paths::under(&root);
        let bin = root.join("fake-antigravity-nobrowser");
        let script = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"authMethods":[{"id":"oauth-personal"}]}}'
      ;;
    *'"method":"authenticate"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"No browser is available here."}}'
      ;;
  esac
done
"#;
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin) };
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let err = login_with_url_callback(&paths, &cancel, |_| {}).unwrap_err();
        assert!(err.contains("No browser is available"), "{err}");
        assert!(err.contains("tasuke account login google"), "{err}");

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::remove_var("TASUKE_ANTIGRAVITY_BIN") };
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn login_cancels_cleanly_while_waiting_for_browser() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-acp-login-cancel-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = Paths::under(&root);
        let bin = root.join("fake-antigravity-hang");
        let script = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"authMethods":[{"id":"oauth-personal"}]}}'
      ;;
    *'"method":"authenticate"'*)
      # Wait until stdin closes (like real agy waiting on browser callback).
      cat >/dev/null
      ;;
  esac
done
"#;
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin) };
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_bg = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            cancel_bg.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let err = login_with_url_callback(&paths, &cancel, |_| {}).unwrap_err();
        assert_eq!(err, "Sign-in cancelled.");

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::remove_var("TASUKE_ANTIGRAVITY_BIN") };
        let _ = fs::remove_dir_all(&root);
    }
}

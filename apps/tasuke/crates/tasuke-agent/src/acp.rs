//! Official Google Antigravity Agent Client Protocol (ACP) turn runner.
//!
//! When `CloudProvider::Google` (`Wire::Acp`) is selected, Tasuke delegates the
//! entire turn to the unmodified official `antigravity acp --stdio` binary over
//! standard ACP JSON-RPC rather than calling Google's HTTP endpoints from
//! `tasuke-agent`. Tasuke identifies itself honestly via `clientInfo: { name:
//! "tasuke", ... }`, never accesses Google OAuth tokens, and surfaces
//! `session/request_permission` requests through Tasuke's native approval cards.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tasuke_models::{Paths, PermissionMode, acp as acp_model};

use crate::agent::Control;
use crate::chat::Message;
use crate::event::{Approval, Decision, Event, FinishReason, Level, ToolCall, ToolOutput, ToolStatus, Usage};
use crate::harness::WrapperSpec;
use crate::ids::{CallId, Timestamp, Tokens, TurnNumber};
use crate::memory::Memory;
use crate::options::{Options, home_dir};
use crate::session::{Record, Session, SessionTurnLock, Writer};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const CANCEL_GRACE: Duration = Duration::from_millis(500);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(400);
const DEFAULT_ACP_IDLE_SECS: u64 = 900;
const MAX_WARM_ENTRIES: usize = 2;
const REAPER_MIN_SLEEP: Duration = Duration::from_millis(50);
const REAPER_MAX_SLEEP: Duration = Duration::from_secs(5);
const TITLE_TIMEOUT: Duration = Duration::from_secs(20);

struct AcpOut<'a> {
    ctl: &'a Control,
    writer: Option<Writer>,
    turn: TurnNumber,
    pending: Option<Event>,
    resolved_model: Option<String>,
    lock: Option<SessionTurnLock>,
}

impl AcpOut<'_> {
    fn send(&mut self, event: Event) {
        self.ctl.send(event.clone());
        match (&mut self.pending, &event) {
            (Some(Event::TextDelta { text: a }), Event::TextDelta { text: b }) => a.push_str(b),
            (Some(Event::ReasoningDelta { text: a }), Event::ReasoningDelta { text: b }) => a.push_str(b),
            _ => {
                self.flush();
                if matches!(event, Event::TextDelta { .. } | Event::ReasoningDelta { .. }) {
                    self.pending = Some(event);
                } else {
                    self.record(&Record::Event { turn: self.turn, event });
                }
            }
        }
    }

    fn send_live(&self, event: Event) {
        self.ctl.send(event);
    }

    fn flush(&mut self) {
        if let Some(e) = self.pending.take() {
            self.record(&Record::Event { turn: self.turn, event: e });
        }
    }

    fn record(&mut self, record: &Record) {
        if let Some(w) = &mut self.writer
            && let Err(e) = w.append(record)
        {
            log::warn!("tasuke(acp): writing the session: {e}");
            self.writer = None;
        }
    }

    /// End the turn after writing and syncing `TurnFinished` and releasing the session lock.
    fn finish(mut self, reason: FinishReason, usage: Usage) {
        let resolved_model = self.resolved_model.take();
        let event = Event::TurnFinished { reason, usage, decode_tps: None, resolved_model };
        self.flush();
        self.record(&Record::Event { turn: self.turn, event: event.clone() });
        if let Some(w) = &mut self.writer {
            let _ = w.sync();
        }
        let AcpOut { ctl, writer, lock, .. } = self;
        drop(writer);
        drop(lock);
        ctl.send(event);
    }
}

struct AcpProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    reader: Option<std::thread::JoinHandle<()>>,
    next_id: u64,
}

impl AcpProcess {
    fn spawn(spec: WrapperSpec, paths: &Paths, bypass_permissions: bool) -> Result<Self, String> {
        let mut cmd = spec.build_command(paths, bypass_permissions)?;
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("starting {} ACP server: {e}", spec.display_name))?;
        let stdin = child.stdin.take().ok_or_else(|| "missing stdin pipe".to_owned())?;
        let stdout = child.stdout.take().ok_or_else(|| "missing stdout pipe".to_owned())?;
        let (tx, rx) = mpsc::channel::<Value>();
        let reader = std::thread::Builder::new()
            .name("tasuke-acp-read".into())
            .spawn(move || {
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
            })
            .map_err(|e| format!("spawning ACP reader thread: {e}"))?;
        Ok(Self { child, stdin: Some(stdin), rx, reader: Some(reader), next_id: 1 })
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn write_json(&mut self, v: &Value) -> Result<(), String> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("ACP server stdin already closed".into());
        };
        let line = format!("{v}\n");
        stdin.write_all(line.as_bytes()).map_err(|e| format!("writing to ACP server: {e}"))?;
        stdin.flush().map_err(|e| format!("flushing ACP server: {e}"))
    }

    fn initialize(&mut self, ctl: Option<&Control>, timeout: Duration) -> Result<(), RpcError> {
        let init_id = self.alloc_id();
        let init_req = acp_model::initialize_request(init_id);
        self.write_json(&init_req).map_err(RpcError::Transport)?;
        let deadline = Instant::now() + timeout;
        loop {
            if ctl.is_some_and(Control::cancelled) {
                return Err(RpcError::Cancelled);
            }
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                return Err(RpcError::Transport("Antigravity ACP server timed out during initialize".into()));
            };
            match self.rx.recv_timeout(rem.min(POLL_INTERVAL)) {
                Ok(msg) if msg.get("id").and_then(Value::as_u64) == Some(init_id) => {
                    if let Some(err) = msg.get("error") {
                        let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
                        let message = err.get("message").and_then(Value::as_str).unwrap_or("initialize failed").to_owned();
                        return Err(RpcError::Server { code, message });
                    }
                    return Ok(());
                }
                Ok(_) => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(RpcError::Transport("Antigravity ACP server exited during initialize".into()));
                }
            }
        }
    }

    fn call(&mut self, method: &str, params: Value, ctl: &Control, timeout: Duration) -> Result<Value, RpcError> {
        self.call_opt(method, params, Some(ctl), timeout)
    }

    fn call_opt(
        &mut self,
        method: &str,
        params: Value,
        ctl: Option<&Control>,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let id = self.alloc_id();
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.write_json(&req).map_err(RpcError::Transport)?;
        let deadline = Instant::now() + timeout;
        loop {
            if ctl.is_some_and(Control::cancelled) {
                return Err(RpcError::Cancelled);
            }
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                return Err(RpcError::Transport(format!("ACP {method} timed out")));
            };
            match self.rx.recv_timeout(rem.min(POLL_INTERVAL)) {
                Ok(msg) => {
                    if msg.get("id").and_then(Value::as_u64) == Some(id) {
                        if let Some(err) = msg.get("error") {
                            let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
                            let message = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("ACP request failed")
                                .to_owned();
                            return Err(RpcError::Server { code, message });
                        }
                        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(RpcError::Transport(format!("ACP server closed before answering {method}")));
                }
            }
        }
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn drain_and_check_alive(&mut self) -> bool {
        if !self.is_alive() {
            return false;
        }
        loop {
            match self.rx.try_recv() {
                Ok(_) => continue,
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(mpsc::TryRecvError::Disconnected) => return false,
            }
        }
    }

    fn shutdown(mut self) {
        // Close stdin first so the ACP server sees EOF, then terminate the entire
        // process group (SIGTERM -> grace -> SIGKILL) so no helper subprocesses survive.
        drop(self.stdin.take());
        acp_model::terminate_process_group(&mut self.child, SHUTDOWN_GRACE);
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WarmKey {
    spec_id: &'static str,
    binary_path: PathBuf,
    bypass_permissions: bool,
    config_dir: PathBuf,
    data_dir: PathBuf,
    runtime_dir: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LoadedSession {
    session_id: String,
    cwd: String,
    mcp_key: String,
    resolved_model: Option<String>,
    mode_id: Option<&'static str>,
    model_id: String,
}

struct WarmEntry {
    key: WarmKey,
    proc: AcpProcess,
    last_session: Option<LoadedSession>,
    idle_since: Instant,
}

#[derive(Default)]
struct WarmPoolState {
    entries: Vec<WarmEntry>,
}

struct WarmTitleEntry {
    key: WarmKey,
    proc: AcpProcess,
    idle_since: Instant,
}

static WARM_POOL: OnceLock<Mutex<WarmPoolState>> = OnceLock::new();
static TITLE_POOL: OnceLock<Mutex<Option<WarmTitleEntry>>> = OnceLock::new();
static REAPER_STARTED: AtomicBool = AtomicBool::new(false);

fn warm_pool() -> &'static Mutex<WarmPoolState> {
    WARM_POOL.get_or_init(|| Mutex::new(WarmPoolState::default()))
}

fn title_pool() -> &'static Mutex<Option<WarmTitleEntry>> {
    TITLE_POOL.get_or_init(|| Mutex::new(None))
}

fn ensure_acp_reaper() {
    if !REAPER_STARTED.swap(true, Ordering::AcqRel) {
        let _ = std::thread::Builder::new().name("tasuke-acp-reaper".into()).spawn(run_acp_reaper);
    }
}

pub(crate) fn acp_idle_timeout() -> Duration {
    match std::env::var("TASUKE_ACP_IDLE_SECS") {
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(0) => Duration::ZERO,
            Ok(secs) => Duration::from_secs(secs),
            Err(_) => Duration::from_secs(DEFAULT_ACP_IDLE_SECS),
        },
        Err(_) => Duration::from_secs(DEFAULT_ACP_IDLE_SECS),
    }
}

pub(crate) fn acp_pool_disabled() -> bool {
    if let Ok(v) = std::env::var("TASUKE_ACP_DISABLE_POOL") {
        let v = v.trim();
        if v == "1" || v.eq_ignore_ascii_case("true") {
            return true;
        }
    }
    acp_idle_timeout().is_zero()
}

fn take_warm(key: &WarmKey) -> Option<(AcpProcess, Option<LoadedSession>)> {
    if acp_pool_disabled() {
        return None;
    }
    let timeout = acp_idle_timeout();
    let now = Instant::now();
    let (matched, to_shutdown) = {
        let mut state = warm_pool().lock().unwrap_or_else(|e| e.into_inner());
        let mut stale = Vec::new();
        let mut i = 0;
        while i < state.entries.len() {
            if timeout.is_zero() || now.saturating_duration_since(state.entries[i].idle_since) >= timeout {
                stale.push(state.entries.remove(i));
            } else {
                i += 1;
            }
        }
        let found = state.entries.iter().rposition(|e| e.key == *key).map(|idx| state.entries.remove(idx));
        (found, stale)
    };
    for entry in to_shutdown {
        entry.proc.shutdown();
    }
    let mut entry = matched?;
    if entry.proc.drain_and_check_alive() {
        Some((entry.proc, entry.last_session))
    } else {
        entry.proc.shutdown();
        None
    }
}

fn park_warm(key: WarmKey, mut proc: AcpProcess, last_session: LoadedSession) {
    if acp_pool_disabled() || !proc.drain_and_check_alive() {
        proc.shutdown();
        return;
    }
    let evicted = {
        let mut state = warm_pool().lock().unwrap_or_else(|e| e.into_inner());
        let mut removed = Vec::new();
        let mut i = 0;
        while i < state.entries.len() {
            if !state.entries[i].proc.drain_and_check_alive() {
                removed.push(state.entries.remove(i));
            } else {
                i += 1;
            }
        }
        while state.entries.len() >= MAX_WARM_ENTRIES {
            removed.push(state.entries.remove(0));
        }
        state.entries.push(WarmEntry {
            key,
            proc,
            last_session: Some(last_session),
            idle_since: Instant::now(),
        });
        removed
    };
    ensure_acp_reaper();
    for entry in evicted {
        entry.proc.shutdown();
    }
}

fn take_warm_title(key: &WarmKey) -> Option<AcpProcess> {
    if acp_pool_disabled() {
        return None;
    }
    let timeout = acp_idle_timeout();
    let now = Instant::now();
    let found = {
        let mut slot = title_pool().lock().unwrap_or_else(|e| e.into_inner());
        slot.take()
    };
    let mut entry = found?;
    if entry.key == *key
        && !timeout.is_zero()
        && now.saturating_duration_since(entry.idle_since) < timeout
        && entry.proc.drain_and_check_alive()
    {
        Some(entry.proc)
    } else {
        entry.proc.shutdown();
        None
    }
}

fn park_warm_title(key: WarmKey, mut proc: AcpProcess) {
    if acp_pool_disabled() || !proc.drain_and_check_alive() {
        proc.shutdown();
        return;
    }
    let prev = {
        let mut slot = title_pool().lock().unwrap_or_else(|e| e.into_inner());
        slot.replace(WarmTitleEntry { key, proc, idle_since: Instant::now() })
    };
    ensure_acp_reaper();
    if let Some(old) = prev {
        old.proc.shutdown();
    }
}

fn run_acp_reaper() {
    loop {
        let sleep_for = {
            let timeout = acp_idle_timeout();
            let now = Instant::now();
            let (mut expired, has_warm) = {
                let mut state = warm_pool().lock().unwrap_or_else(|e| e.into_inner());
                let mut expired = Vec::new();
                let mut i = 0;
                while i < state.entries.len() {
                    let is_stale = timeout.is_zero()
                        || now.saturating_duration_since(state.entries[i].idle_since) >= timeout
                        || !state.entries[i].proc.drain_and_check_alive();
                    if is_stale {
                        expired.push(state.entries.remove(i));
                    } else {
                        i += 1;
                    }
                }
                (expired, !state.entries.is_empty())
            };
            let expired_title = {
                let mut slot = title_pool().lock().unwrap_or_else(|e| e.into_inner());
                let stale = slot.as_mut().is_some_and(|e| {
                    timeout.is_zero()
                        || now.saturating_duration_since(e.idle_since) >= timeout
                        || !e.proc.drain_and_check_alive()
                });
                if stale { slot.take() } else { None }
            };
            let has_title = !expired_title.is_some()
                && title_pool().lock().unwrap_or_else(|e| e.into_inner()).is_some();
            for entry in expired.drain(..) {
                entry.proc.shutdown();
            }
            if let Some(entry) = expired_title {
                entry.proc.shutdown();
            }
            if (!has_warm && !has_title) || timeout.is_zero() {
                REAPER_MAX_SLEEP
            } else {
                timeout.clamp(REAPER_MIN_SLEEP, REAPER_MAX_SLEEP)
            }
        };
        std::thread::sleep(sleep_for);
    }
}

/// Shut down any idle warm ACP child processes retained for fast consecutive turns
/// and title generation.
pub fn shutdown_warm_acp() {
    crate::claude_cli::shutdown_warm_claude();
    if let Some(pool) = WARM_POOL.get() {
        let drained = {
            let mut state = pool.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut state.entries)
        };
        for entry in drained {
            entry.proc.shutdown();
        }
    }
    if let Some(pool) = TITLE_POOL.get() {
        let title_entry = {
            let mut slot = pool.lock().unwrap_or_else(|e| e.into_inner());
            slot.take()
        };
        if let Some(entry) = title_entry {
            entry.proc.shutdown();
        }
    }
}

enum RpcError {
    Cancelled,
    Transport(String),
    Server { code: i64, message: String },
}

/// Run one user turn through an external ACP wrapper harness described by [`WrapperSpec`].
pub(crate) fn run(
    spec: WrapperSpec,
    session: &Session,
    text: &str,
    options: Options,
    ctl: &Control,
    lock: Option<SessionTurnLock>,
) {
    let (_history, last) = session.history().unwrap_or_else(|_| (Vec::new(), TurnNumber(0)));
    let turn = last.next();
    let writer = match Writer::open(session) {
        Ok(w) => Some(w),
        Err(e) => {
            ctl.send(Event::Notice { level: Level::Warning, text: format!("This conversation can't be saved: {e}") });
            None
        }
    };
    let mut out = AcpOut { ctl, writer, turn, pending: None, resolved_model: None, lock };
    let attachments = crate::session::stage_attachments(&session.files_dir(), turn, &options.attachments);
    let mut options = options;
    options.attachments = attachments.clone();
    out.record(&Record::User { turn, text: text.to_owned(), attachments: attachments.clone(), at: Timestamp::now() });
    out.send(Event::TurnStarted {
        turn,
        provider: options.provider,
        model: (!options.model.is_empty()).then(|| options.model.clone()),
        host: None,
    });

    let (reason, assistant_text, usage) = run_inner(spec, session, text, &options, ctl, &mut out);
    if !assistant_text.trim().is_empty() {
        let user_msg = if attachments.is_empty() {
            Message::user(text.to_owned())
        } else {
            let mut parts = Vec::new();
            if !text.is_empty() {
                parts.push(crate::chat::Part::Text { text: text.to_owned() });
            }
            for att in &attachments {
                if att.is_image() {
                    parts.push(crate::chat::Part::Image { path: att.path.clone() });
                } else {
                    parts.push(crate::chat::Part::File {
                        path: att.path.clone(),
                        name: att.name.clone(),
                        mime: att.mime.clone(),
                    });
                }
            }
            Message::new(crate::chat::Role::User, crate::chat::Content::Parts(parts))
        };
        out.record(&Record::Message { message: user_msg });
        out.record(&Record::Message { message: Message::assistant(assistant_text) });
    }
    out.finish(reason, usage);
}

enum AttemptOutcome {
    Finished {
        reason: FinishReason,
        assistant_text: String,
        usage: Usage,
        park: Option<(AcpProcess, LoadedSession)>,
    },
    RetryCold,
}

impl AttemptOutcome {
    fn aborted(reason: FinishReason) -> Self {
        Self::Finished { reason, assistant_text: String::new(), usage: Usage::default(), park: None }
    }
}

fn run_inner(
    spec: WrapperSpec,
    session: &Session,
    text: &str,
    options: &Options,
    ctl: &Control,
    out: &mut AcpOut<'_>,
) -> (FinishReason, String, Usage) {
    let Some(binary_path) = spec.find_binary() else {
        out.send(Event::Error {
            text: spec.install_hint.into(),
            retryable: false,
        });
        return (FinishReason::Failed, String::new(), Usage::default());
    };

    let paths = Paths {
        config_dir: Paths::from_env().config_dir,
        data_dir: options.data_dir.path().to_path_buf(),
        runtime_dir: Paths::from_env().runtime_dir,
    };

    let perm_mode = options.effective_permission_mode();
    let bypass_permissions = spec.should_pass_bypass_flag(options.act, perm_mode);
    let warm_key = WarmKey {
        spec_id: spec.id,
        binary_path,
        bypass_permissions,
        config_dir: paths.config_dir.clone(),
        data_dir: paths.data_dir.clone(),
        runtime_dir: paths.runtime_dir.clone(),
    };

    for attempt in 0..2 {
        let allow_warm = attempt == 0;
        match run_attempt(spec, &paths, &warm_key, perm_mode, bypass_permissions, session, text, options, ctl, out, allow_warm) {
            AttemptOutcome::RetryCold => continue,
            AttemptOutcome::Finished { reason, assistant_text, usage, park } => {
                if let Some((proc, loaded)) = park {
                    park_warm(warm_key, proc, loaded);
                }
                return (reason, assistant_text, usage);
            }
        }
    }

    (FinishReason::Failed, String::new(), Usage::default())
}

#[allow(clippy::too_many_arguments)]
fn run_attempt(
    spec: WrapperSpec,
    paths: &Paths,
    warm_key: &WarmKey,
    perm_mode: PermissionMode,
    bypass_permissions: bool,
    session: &Session,
    text: &str,
    options: &Options,
    ctl: &Control,
    out: &mut AcpOut<'_>,
    allow_warm: bool,
) -> AttemptOutcome {
    let warm = if allow_warm { take_warm(warm_key) } else { None };
    let used_warm = warm.is_some();
    let (mut proc, last_session) = match warm {
        Some((p, ls)) => (p, ls),
        None => {
            let mut p = match AcpProcess::spawn(spec, paths, bypass_permissions) {
                Ok(p) => p,
                Err(e) => {
                    out.send(Event::Error { text: e, retryable: true });
                    return AttemptOutcome::aborted(FinishReason::Failed);
                }
            };
            // 1. Honest ACP initialize handshake (`clientInfo.name = "tasuke"`).
            match p.initialize(Some(ctl), HANDSHAKE_TIMEOUT) {
                Ok(()) => {}
                Err(RpcError::Cancelled) => {
                    p.shutdown();
                    return AttemptOutcome::aborted(FinishReason::Cancelled);
                }
                Err(RpcError::Server { message, .. }) => {
                    p.shutdown();
                    out.send(Event::Error {
                        text: format!("Antigravity ACP initialize failed: {message}"),
                        retryable: false,
                    });
                    return AttemptOutcome::aborted(FinishReason::Failed);
                }
                Err(RpcError::Transport(e)) => {
                    p.shutdown();
                    out.send(Event::Error { text: e, retryable: true });
                    return AttemptOutcome::aborted(FinishReason::Failed);
                }
            }
            (p, None)
        }
    };

    // 2. Resume existing ACP session for this conversation, or start a new one.
    let cwd: PathBuf = options
        .working_dir
        .clone()
        .filter(|d| d.is_dir())
        .unwrap_or_else(home_dir);
    let cwd_str = cwd.display().to_string();
    let mcp_servers: Vec<Value> = if spec.capabilities.stdio_mcp_servers {
        crate::mcp_bridge::acp_mcp_server_entry(options).into_iter().collect()
    } else {
        Vec::new()
    };
    let mcp_key = serde_json::to_string(&mcp_servers).unwrap_or_default();

    let model = options.model.trim();
    let existing_state = session.acp_session_state();
    let existing_id = existing_state.as_ref().map(|(id, _)| id.clone());
    let existing_synced = existing_state.as_ref().map(|(_, t)| *t).unwrap_or(TurnNumber(0));
    let cached = last_session.as_ref().filter(|ls| {
        Some(ls.session_id.as_str()) == existing_id.as_deref()
            && ls.cwd == cwd_str
            && ls.mcp_key == mcp_key
            && !(model == spec.default_model_slug
                && !ls.model_id.is_empty()
                && ls.model_id != spec.default_model_slug)
    });

    let mut acp_session_id = None;
    let mut handoff_after = TurnNumber(0);
    let mut prev_mode_id: Option<&'static str> = None;
    let mut prev_model_id: Option<String> = None;
    if let Some(ls) = cached {
        acp_session_id = Some(ls.session_id.clone());
        handoff_after = existing_synced;
        out.resolved_model = ls.resolved_model.clone();
        prev_mode_id = ls.mode_id;
        prev_model_id = Some(ls.model_id.clone());
    } else if let Some(existing_id) = existing_id {
        let load_params = json!({
            "sessionId": existing_id,
            "cwd": cwd_str,
            "mcpServers": mcp_servers,
        });
        match proc.call("session/load", load_params, ctl, HANDSHAKE_TIMEOUT) {
            Ok(res) => {
                out.resolved_model = acp_model::parse_session_models(&res).1;
                acp_session_id = Some(existing_id);
                handoff_after = existing_synced;
            }
            Err(RpcError::Cancelled) => {
                proc.shutdown();
                return AttemptOutcome::aborted(FinishReason::Cancelled);
            }
            Err(RpcError::Transport(_)) if allow_warm && used_warm && !proc.is_alive() => {
                proc.shutdown();
                return AttemptOutcome::RetryCold;
            }
            Err(_) => {
                // Fall back cleanly to creating a fresh ACP session.
            }
        }
    }

    if acp_session_id.is_none() {
        let append_context = build_appended_context(options, !mcp_servers.is_empty());
        let mut new_params = json!({
            "cwd": cwd_str,
            "mcpServers": mcp_servers,
        });
        if spec.capabilities.system_prompt_append && !append_context.is_empty() {
            new_params["_meta"] = json!({
                "antigravity": {
                    "systemPrompt": {
                        "append": append_context,
                    }
                }
            });
        }
        match proc.call("session/new", new_params, ctl, HANDSHAKE_TIMEOUT) {
            Ok(res) => {
                let Some(sid) = res
                    .get("sessionId")
                    .or_else(|| res.get("session_id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    proc.shutdown();
                    out.send(Event::Error {
                        text: "Antigravity ACP returned no sessionId".into(),
                        retryable: false,
                    });
                    return AttemptOutcome::aborted(FinishReason::Failed);
                };
                out.record(&Record::AcpSession {
                    session_id: sid.to_owned(),
                    synced_turn: None,
                    at: Timestamp::now(),
                });
                out.resolved_model = acp_model::parse_session_models(&res).1;
                acp_session_id = Some(sid.to_owned());
                handoff_after = TurnNumber(0);
            }
            Err(RpcError::Cancelled) => {
                proc.shutdown();
                return AttemptOutcome::aborted(FinishReason::Cancelled);
            }
            Err(RpcError::Server { code, message }) => {
                proc.shutdown();
                let friendly = if code == -32000 || message.to_ascii_lowercase().contains("auth") {
                    "Not signed in to Google (Antigravity ACP). Run `tasuke account login google` or connect Google in Models.".to_owned()
                } else {
                    format!("Antigravity ACP session/new failed: {message}")
                };
                out.send(Event::Error { text: friendly, retryable: false });
                return AttemptOutcome::aborted(FinishReason::Failed);
            }
            Err(RpcError::Transport(e)) => {
                proc.shutdown();
                if allow_warm && used_warm {
                    return AttemptOutcome::RetryCold;
                }
                out.send(Event::Error { text: e, retryable: true });
                return AttemptOutcome::aborted(FinishReason::Failed);
            }
        }
    }

    let acp_sid = acp_session_id.expect("acp_session_id set above");

    // 2b. Align the wrapped agent's ACP execution mode with Tasuke's Act / PermissionMode.
    let active_mode_id = if spec.capabilities.session_modes {
        let acp_mode_id = spec.acp_mode_id(options.act, perm_mode);
        if prev_mode_id != Some(acp_mode_id) {
            let set_mode_params = json!({
                "sessionId": acp_sid,
                "modeId": acp_mode_id,
            });
            match proc.call("session/set_mode", set_mode_params, ctl, HANDSHAKE_TIMEOUT) {
                Ok(_) => {}
                Err(RpcError::Cancelled) => {
                    proc.shutdown();
                    return AttemptOutcome::aborted(FinishReason::Cancelled);
                }
                Err(RpcError::Transport(e)) => {
                    proc.shutdown();
                    if allow_warm && used_warm {
                        return AttemptOutcome::RetryCold;
                    }
                    out.send(Event::Error { text: e, retryable: true });
                    return AttemptOutcome::aborted(FinishReason::Failed);
                }
                Err(_) => {}
            }
        }
        Some(acp_mode_id)
    } else {
        None
    };

    // 3. Optional model selection (only when user picked a specific model id).
    let mut cached_model_id = if model == spec.default_model_slug { model.to_owned() } else { String::new() };
    if !model.is_empty() && model != spec.default_model_slug {
        if prev_model_id.as_deref() == Some(model) {
            cached_model_id = model.to_owned();
        } else {
            let set_params = json!({
                "sessionId": acp_sid,
                "modelId": model,
            });
            match proc.call("session/set_model", set_params, ctl, HANDSHAKE_TIMEOUT) {
                Ok(res) => {
                    out.resolved_model = acp_model::parse_session_models(&res).1.or_else(|| Some(model.to_owned()));
                    cached_model_id = model.to_owned();
                }
                Err(RpcError::Cancelled) => {
                    proc.shutdown();
                    return AttemptOutcome::aborted(FinishReason::Cancelled);
                }
                Err(RpcError::Transport(e)) => {
                    proc.shutdown();
                    if allow_warm && used_warm {
                        return AttemptOutcome::RetryCold;
                    }
                    out.send(Event::Error { text: e, retryable: true });
                    return AttemptOutcome::aborted(FinishReason::Failed);
                }
                Err(RpcError::Server { message, .. }) => {
                    // Never credit a rejected selection with the answer.
                    out.resolved_model.get_or_insert_with(|| spec.default_model_slug.to_owned());
                    out.send(Event::Notice {
                        level: Level::Warning,
                        text: format!("Antigravity kept its current model (could not select {model}: {message})."),
                    });
                }
            }
        }
    }

    // 4. Build prompt content blocks (text + user attachments + optional read-only vision frame).
    let mut prompt_blocks: Vec<Value> = Vec::new();
    let base_text = if text.trim().is_empty() && !options.attachments.is_empty() {
        "See the attached file(s)."
    } else {
        text
    };
    let prompt_text = match session.handoff_transcript_between(
        handoff_after,
        out.turn,
        crate::session::HANDOFF_MAX_CHARS,
    ) {
        Some(handoff) => format!("{handoff}\n\n{base_text}"),
        None => base_text.to_owned(),
    };
    prompt_blocks.push(json!({"type": "text", "text": prompt_text}));
    for att in &options.attachments {
        if att.is_image() {
            match std::fs::read(&att.path) {
                Ok(bytes) => {
                    let mime = crate::vision::media_type_for(&bytes, &att.path);
                    prompt_blocks.push(json!({
                        "type": "text",
                        "text": format!("[Attached image: {} ({}, {} bytes) at {}]", att.name, mime, bytes.len(), att.path.display()),
                    }));
                    prompt_blocks.push(json!({
                        "type": "image",
                        "data": crate::llm::base64(&bytes),
                        "mimeType": mime,
                    }));
                }
                Err(_) => {
                    prompt_blocks.push(json!({
                        "type": "text",
                        "text": format!("[Attached image {} is no longer on disk at {}]", att.name, att.path.display()),
                    }));
                }
            }
        } else {
            let formatted = crate::chat::format_file_part_text(
                &att.path,
                &att.name,
                &att.mime,
                crate::chat::INLINE_TEXT_LIMIT,
            );
            prompt_blocks.push(json!({
                "type": "text",
                "text": formatted,
            }));
        }
    }
    if options.screen_vision
        && options.vision
        && options.vision_policy != crate::vision::VisionPolicy::Off
        && let Some(frame) = &options.preflight_frame
        && let Ok(encoded) = frame.encode_overview(options.vision_max_width, crate::vision::DEFAULT_JPEG_QUALITY)
    {
        prompt_blocks.push(json!({
            "type": "image",
            "data": crate::llm::base64(&encoded.bytes),
            "mimeType": "image/jpeg",
        }));
    }

    let prompt_id = proc.alloc_id();
    let prompt_req = json!({
        "jsonrpc": "2.0",
        "id": prompt_id,
        "method": "session/prompt",
        "params": {
            "sessionId": acp_sid,
            "prompt": prompt_blocks,
        }
    });
    if let Err(e) = proc.write_json(&prompt_req) {
        proc.shutdown();
        if allow_warm && used_warm {
            return AttemptOutcome::RetryCold;
        }
        out.send(Event::Error { text: e, retryable: true });
        return AttemptOutcome::aborted(FinishReason::Failed);
    }

    // 5. Stream notifications, handle permission requests, and wait for prompt completion.
    let mut assistant_text = String::new();
    let mut usage = Usage::default();
    let mut has_authoritative_prompt_tokens = false;
    let mut announced_tools: HashSet<String> = HashSet::new();
    let mut emitted_any = false;
    let prompt_started = Instant::now();
    let mut cancel_deadline: Option<Instant> = None;
    let mut idle_deadline = Instant::now().checked_add(options.request_timeout);
    let wall_deadline = options.time_limit.and_then(|limit| Instant::now().checked_add(limit));

    let reason = loop {
        if ctl.cancelled() && cancel_deadline.is_none() {
            cancel_deadline = Some(Instant::now() + CANCEL_GRACE);
            send_session_cancel(&mut proc, &acp_sid);
        }
        if let Some(until) = cancel_deadline
            && Instant::now() >= until
        {
            break FinishReason::Cancelled;
        }
        if cancel_deadline.is_none()
            && let Some(timeout) = check_turn_timeout(Instant::now(), idle_deadline, wall_deadline)
        {
            send_session_cancel(&mut proc, &acp_sid);
            match timeout {
                TurnTimeout::Idle => {
                    out.send(Event::Error {
                        text: "Antigravity ACP turn timed out (no activity)".into(),
                        retryable: true,
                    });
                }
                TurnTimeout::WallClock => {
                    out.send(Event::Notice {
                        level: Level::Warning,
                        text: "Stopped at this request's time limit.".into(),
                    });
                }
            }
            break FinishReason::TimeLimit;
        }
        let msg = match proc.rx.recv_timeout(POLL_INTERVAL) {
            Ok(v) => {
                idle_deadline = Instant::now().checked_add(options.request_timeout);
                v
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if cancel_deadline.is_some() {
                    break FinishReason::Cancelled;
                }
                if allow_warm && used_warm && !emitted_any {
                    proc.shutdown();
                    return AttemptOutcome::RetryCold;
                }
                out.send(Event::Error {
                    text: "Antigravity ACP server disconnected before finishing the turn".into(),
                    retryable: true,
                });
                break FinishReason::Failed;
            }
        };

        // Final response to session/prompt.
        if msg.get("id").and_then(Value::as_u64) == Some(prompt_id) {
            if let Some(err) = msg.get("error") {
                let m = err.get("message").and_then(Value::as_str).unwrap_or("ACP prompt failed");
                out.send(Event::Error { text: format!("Antigravity ACP error: {m}"), retryable: false });
                break FinishReason::Failed;
            }
            if let Some(u) = msg.pointer("/result/usage") {
                apply_acp_prompt_usage(&mut usage, u, &mut has_authoritative_prompt_tokens);
            }
            let stop = msg
                .pointer("/result/stopReason")
                .or_else(|| msg.pointer("/result/stop_reason"))
                .and_then(Value::as_str)
                .unwrap_or("end_turn");
            break if stop == "cancelled" || cancel_deadline.is_some() {
                FinishReason::Cancelled
            } else {
                FinishReason::Answered
            };
        }

        // Incoming JSON-RPC method (notification or server->client request).
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            continue;
        };
        match method {
            "session/update" => {
                emitted_any = true;
                handle_session_update(
                    &msg,
                    &mut assistant_text,
                    &mut announced_tools,
                    &mut usage,
                    &mut has_authoritative_prompt_tokens,
                    out,
                );
            }
            "session/request_permission" => {
                emitted_any = true;
                if let Some(req_id) = msg.get("id").cloned() {
                    handle_permission_request(
                        req_id,
                        msg.get("params").unwrap_or(&Value::Null),
                        options,
                        wall_deadline,
                        &mut proc,
                        &mut announced_tools,
                        out,
                    );
                    // Reset idle deadline after permission handling so time spent waiting
                    // for a user decision does not count as server inactivity.
                    idle_deadline = Instant::now().checked_add(options.request_timeout);
                }
            }
            _ => {
                // If the server sent a request (with an `id`), answer with JSON-RPC
                // Method Not Found so it doesn't stall waiting for a response.
                if let Some(req_id) = msg.get("id") {
                    let _ = proc.write_json(&json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": {
                            "code": -32601,
                            "message": format!("Method not found: {method}"),
                        }
                    }));
                }
            }
        }
    };

    usage.tool_calls = announced_tools.len() as u32;
    if usage.prompt_tokens.0 > 0 || usage.completion_tokens.0 > 0 || usage.max_prompt_tokens.0 > 0 {
        usage.requests = usage.requests.max(1);
    }
    usage.llm_seconds = prompt_started.elapsed().as_secs_f32();

    if reason == FinishReason::Answered {
        out.record(&Record::AcpSession {
            session_id: acp_sid.clone(),
            synced_turn: Some(out.turn),
            at: Timestamp::now(),
        });
    }

    if reason == FinishReason::Answered && !acp_pool_disabled() && proc.is_alive() {
        let loaded = LoadedSession {
            session_id: acp_sid,
            cwd: cwd_str,
            mcp_key,
            resolved_model: out.resolved_model.clone(),
            mode_id: active_mode_id,
            model_id: cached_model_id,
        };
        return AttemptOutcome::Finished { reason, assistant_text, usage, park: Some((proc, loaded)) };
    }

    proc.shutdown();
    AttemptOutcome::Finished { reason, assistant_text, usage, park: None }
}

/// Pick the fastest low-latency model available from an ACP session's model list.
pub(crate) fn pick_fast_acp_model(available: &[tasuke_models::CloudModelInfo]) -> Option<String> {
    let mut best: Option<(u8, &str)> = None;
    for m in available {
        let id = m.id.trim();
        if id.is_empty() || id == acp_model::DEFAULT_MODEL_ID {
            continue;
        }
        let low = id.to_ascii_lowercase();
        let has_token = |tok: &str| low.split(|c: char| !c.is_ascii_alphanumeric()).any(|part| part == tok);
        let heavy_effort = low.ends_with("-high") || low.ends_with("-xhigh");
        let is_flash = has_token("flash");
        let is_flash_lite = low.contains("flash-lite") || (is_flash && has_token("lite"));
        let rank = if is_flash_lite && !heavy_effort {
            0
        } else if is_flash_lite {
            1
        } else if is_flash && !heavy_effort {
            2
        } else if is_flash {
            3
        } else if has_token("mini") || has_token("nano") || has_token("haiku") {
            4
        } else {
            continue;
        };
        if best.is_none_or(|(b_rank, _)| rank < b_rank) {
            best = Some((rank, id));
        }
    }
    best.map(|(_, id)| id.to_owned())
}

/// Generate a short thread title through an isolated tool-free Antigravity ACP pass,
/// reusing a warm dedicated title worker when available and selecting a fast model.
pub(crate) fn generate_title_acp(spec: WrapperSpec, options: &Options, prompt_text: &str) -> Option<String> {
    let binary_path = spec.find_binary()?;
    let paths = Paths {
        config_dir: Paths::from_env().config_dir,
        data_dir: options.data_dir.path().to_path_buf(),
        runtime_dir: Paths::from_env().runtime_dir,
    };
    let warm_key = WarmKey {
        spec_id: spec.id,
        binary_path,
        bypass_permissions: false,
        config_dir: paths.config_dir.clone(),
        data_dir: paths.data_dir.clone(),
        runtime_dir: paths.runtime_dir.clone(),
    };
    let cwd = options.working_dir.clone().filter(|d| d.is_dir()).unwrap_or_else(home_dir);

    for attempt in 0..2 {
        let allow_warm = attempt == 0;
        let (mut proc, used_warm) = match allow_warm.then(|| take_warm_title(&warm_key)).flatten() {
            Some(p) => (p, true),
            None => {
                let mut p = AcpProcess::spawn(spec, &paths, false).ok()?;
                if p.initialize(None, TITLE_TIMEOUT).is_err() {
                    p.shutdown();
                    return None;
                }
                (p, false)
            }
        };

        let mut new_params = json!({
            "cwd": cwd.display().to_string(),
            "mcpServers": [],
        });
        if spec.capabilities.system_prompt_append {
            new_params["_meta"] = json!({
                "antigravity": {
                    "systemPrompt": {
                        "append": "Generate only a concise 3-6 word plain-text conversation title with no tools, markdown, or quotes.",
                    }
                }
            });
        }
        let new_res = match proc.call_opt("session/new", new_params, None, TITLE_TIMEOUT) {
            Ok(res) => res,
            Err(RpcError::Transport(_)) if allow_warm && used_warm => {
                proc.shutdown();
                continue;
            }
            Err(_) => {
                proc.shutdown();
                return None;
            }
        };
        let Some(sid) = new_res
            .get("sessionId")
            .or_else(|| new_res.get("session_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            proc.shutdown();
            return None;
        };

        if spec.capabilities.session_modes {
            match proc.call_opt("session/set_mode", json!({ "sessionId": sid, "modeId": "plan" }), None, TITLE_TIMEOUT) {
                Ok(_) | Err(RpcError::Server { .. }) => {}
                Err(RpcError::Transport(_)) if allow_warm && used_warm => {
                    proc.shutdown();
                    continue;
                }
                Err(_) => {
                    proc.shutdown();
                    return None;
                }
            }
        }

        let explicit = options.model.trim();
        let (avail_models, _) = acp_model::parse_session_models(&new_res);
        let target_model = if !explicit.is_empty() && explicit != spec.default_model_slug {
            Some(explicit.to_owned())
        } else {
            pick_fast_acp_model(&avail_models)
        };
        if let Some(model_id) = target_model {
            match proc.call_opt(
                "session/set_model",
                json!({ "sessionId": sid, "modelId": model_id }),
                None,
                TITLE_TIMEOUT,
            ) {
                Ok(_) | Err(RpcError::Server { .. }) => {}
                Err(RpcError::Transport(_)) if allow_warm && used_warm => {
                    proc.shutdown();
                    continue;
                }
                Err(_) => {
                    proc.shutdown();
                    return None;
                }
            }
        }

        let prompt_id = proc.alloc_id();
        let req = json!({
            "jsonrpc": "2.0",
            "id": prompt_id,
            "method": "session/prompt",
            "params": {
                "sessionId": sid,
                "prompt": [{"type": "text", "text": prompt_text}],
            }
        });
        if proc.write_json(&req).is_err() {
            proc.shutdown();
            if allow_warm && used_warm {
                continue;
            }
            return None;
        }

        let mut raw_title = String::new();
        let mut prompt_done = false;
        let deadline = Instant::now() + TITLE_TIMEOUT;
        loop {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            match proc.rx.recv_timeout(rem.min(POLL_INTERVAL)) {
                Ok(msg) => {
                    if msg.get("id").and_then(Value::as_u64) == Some(prompt_id) {
                        prompt_done = msg.get("error").is_none();
                        break;
                    }
                    match msg.get("method").and_then(Value::as_str) {
                        Some("session/update") => {
                            let update = msg
                                .pointer("/params/update")
                                .or_else(|| msg.get("params"))
                                .unwrap_or(&Value::Null);
                            let kind = update
                                .get("sessionUpdate")
                                .or_else(|| update.get("session_update"))
                                .or_else(|| update.get("type"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if kind == "agent_message_chunk"
                                && let Some(t) = extract_content_text(update.get("content"))
                            {
                                raw_title.push_str(&t);
                            }
                        }
                        Some("session/request_permission") => {
                            if let Some(req_id) = msg.get("id") {
                                let reject_id = msg
                                    .pointer("/params/options")
                                    .and_then(Value::as_array)
                                    .and_then(|opts| {
                                        opts.iter()
                                            .find(|o| {
                                                matches!(
                                                    o.get("kind").and_then(Value::as_str),
                                                    Some("reject_once" | "reject_always")
                                                )
                                            })
                                            .and_then(|o| o.get("optionId").and_then(Value::as_str))
                                    });
                                let outcome = match reject_id {
                                    Some(id) => json!({"outcome": "selected", "optionId": id}),
                                    None => json!({"outcome": "cancelled"}),
                                };
                                let _ = proc.write_json(&json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "result": { "outcome": outcome },
                                }));
                            }
                        }
                        Some(method) => {
                            if let Some(req_id) = msg.get("id") {
                                let _ = proc.write_json(&json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "error": { "code": -32601, "message": format!("Method not found: {method}") },
                                }));
                            }
                        }
                        None => {}
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        if prompt_done && !acp_pool_disabled() && proc.drain_and_check_alive() {
            park_warm_title(warm_key, proc);
        } else {
            proc.shutdown();
        }
        return crate::title::sanitize_title(&raw_title);
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnTimeout {
    Idle,
    WallClock,
}

fn check_turn_timeout(
    now: Instant,
    idle_deadline: Option<Instant>,
    wall_deadline: Option<Instant>,
) -> Option<TurnTimeout> {
    if let Some(wall) = wall_deadline
        && now >= wall
    {
        return Some(TurnTimeout::WallClock);
    }
    if let Some(idle) = idle_deadline
        && now >= idle
    {
        return Some(TurnTimeout::Idle);
    }
    None
}

fn send_session_cancel(proc: &mut AcpProcess, session_id: &str) {
    let _ = proc.write_json(&json!({
        "jsonrpc": "2.0",
        "method": "session/cancel",
        "params": { "sessionId": session_id },
    }));
}

pub(crate) fn build_appended_context(options: &Options, mcp_attached: bool) -> String {
    let mut sections = Vec::new();
    if let Some(custom) = options.prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(custom.to_owned());
    }
    if !options.act {
        sections.push(
            "Act is off (read-only mode): only inspect, explain, and answer questions. Do not modify files or run state-changing commands."
                .to_owned(),
        );
    }
    if mcp_attached {
        let mut note = "Tasuke's local MCP server (`tasuke`) is attached for Tasuke memory, Sekka skills, conversation search, and system usage.".to_owned();
        if options.fleet.is_some() && options.tools.generic.machines {
            note.push_str(
                " Fleet tools (`list_machines`, `machine_telemetry`, `machine_run`, `machine_read_file`, `machine_write_file`, `machine_edit_file`, `machine_dispatch`, `machine_session`) are also attached to inspect and act on the person's other Sekka machines.",
            );
        }
        if options.tools.generic.subagents && options.delegation_depth < options.max_delegation_depth {
            note.push_str(
                " Local cross-model delegation tools (`list_agents`, `delegate_task`) are also attached to invoke another connected local or cloud model on an isolated subtask; only delegate across providers when the person asks or a distinct specialist review genuinely helps.",
            );
        }
        sections.push(note);
    }
    if let Ok(mem) = Memory::load(&options.data_dir) {
        if let Some(pid) = options.project.as_deref()
            && let Some(proj) = mem.project(pid)
        {
            let block = crate::projects::project_context_block(proj);
            if !block.trim().is_empty() {
                sections.push(block);
            }
        }
        let mblock = mem.prompt_block_for(options.project.as_deref(), options.session.as_ref().map(|s| s.as_str()));
        if !mblock.trim().is_empty() {
            sections.push(mblock);
        }
    }
    sections.join("\n\n")
}

fn handle_session_update(
    msg: &Value,
    assistant_text: &mut String,
    announced_tools: &mut HashSet<String>,
    usage: &mut Usage,
    has_authoritative_prompt_tokens: &mut bool,
    out: &mut AcpOut<'_>,
) {
    let update = msg
        .pointer("/params/update")
        .or_else(|| msg.get("params"))
        .unwrap_or(&Value::Null);
    let kind = update
        .get("sessionUpdate")
        .or_else(|| update.get("session_update"))
        .or_else(|| update.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    match kind {
        "agent_thought_chunk" => {
            if let Some(t) = extract_content_text(update.get("content"))
                && !t.is_empty()
            {
                out.send(Event::ReasoningDelta { text: t });
            }
        }
        "agent_message_chunk" => {
            if let Some(t) = extract_content_text(update.get("content"))
                && !t.is_empty()
            {
                assistant_text.push_str(&t);
                out.send(Event::TextDelta { text: t });
            }
        }
        "tool_call" => {
            let tid = update
                .get("toolCallId")
                .or_else(|| update.get("tool_call_id"))
                .and_then(Value::as_str)
                .unwrap_or("acp-tool")
                .to_owned();
            if announced_tools.insert(tid.clone()) {
                let raw_title = update.get("title").and_then(Value::as_str).unwrap_or("Antigravity action");
                let tkind = update.get("kind").and_then(Value::as_str).unwrap_or("other").to_owned();
                let raw_input = update.get("rawInput").or_else(|| update.get("raw_input"));
                let (title, detail, read_only) = classify_acp_tool(raw_title, &tkind, raw_input, &home_dir());
                let id = CallId::new(tid);
                out.send(Event::ToolCall {
                    id: id.clone(),
                    call: ToolCall::AcpTool { title, kind: tkind, detail, read_only },
                    needs: Approval::None,
                });
                out.send(Event::ToolStarted { id });
            }
        }
        "tool_call_update" => {
            let tid = update
                .get("toolCallId")
                .or_else(|| update.get("tool_call_id"))
                .and_then(Value::as_str)
                .unwrap_or("acp-tool")
                .to_owned();
            let status_str = update.get("status").and_then(Value::as_str).unwrap_or("");
            let status = match status_str {
                "completed" => Some(ToolStatus::Done),
                "failed" => Some(ToolStatus::Failed),
                "cancelled" => Some(ToolStatus::Cancelled),
                _ => None,
            };
            if let Some(status) = status {
                let text = extract_tool_output(update);
                out.send(Event::ToolOutput {
                    id: CallId::new(tid),
                    output: ToolOutput { status, text, exit_code: None, truncated: false, image: None },
                });
            }
        }
        "usage_update" | "session_usage_update" => {
            if apply_acp_usage_update(usage, update, has_authoritative_prompt_tokens) {
                let mut live = *usage;
                live.tool_calls = announced_tools.len() as u32;
                out.send_live(Event::UsageUpdate { usage: live });
            }
        }
        _ => {}
    }
}

fn acp_u64(v: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_u64))
}

fn apply_acp_usage_update(usage: &mut Usage, update: &Value, has_authoritative_prompt_tokens: &mut bool) -> bool {
    let mut changed = false;
    if let Some(size) = acp_u64(update, &["size", "contextWindow", "context_window"])
        && size > 0
    {
        usage.context_window = Some(Tokens(size));
        changed = true;
    }
    if let Some(used) = acp_u64(update, &["used", "usedTokens", "used_tokens"]) {
        usage.max_prompt_tokens = usage.max_prompt_tokens.max(Tokens(used));
        if !*has_authoritative_prompt_tokens {
            usage.prompt_tokens = usage.prompt_tokens.max(Tokens(used));
        }
        changed = true;
    }
    if let Some(nested) = update.get("usage")
        && apply_acp_prompt_usage(usage, nested, has_authoritative_prompt_tokens)
    {
        changed = true;
    }
    changed
}

fn apply_acp_prompt_usage(usage: &mut Usage, u: &Value, has_authoritative_prompt_tokens: &mut bool) -> bool {
    let mut changed = false;
    if let Some(size) = acp_u64(u, &["size", "contextWindow", "context_window"])
        && size > 0
    {
        usage.context_window = Some(Tokens(size));
        changed = true;
    }
    let input = acp_u64(u, &["inputTokens", "input_tokens", "promptTokens", "prompt_tokens"]);
    let cached_read = acp_u64(u, &["cachedReadTokens", "cached_read_tokens", "cachedTokens", "cached_tokens"]);
    let cached_write = acp_u64(u, &["cachedWriteTokens", "cached_write_tokens"]);
    let output = acp_u64(u, &["outputTokens", "output_tokens", "completionTokens", "completion_tokens"]);
    let thought = acp_u64(u, &["thoughtTokens", "thought_tokens", "reasoningTokens", "reasoning_tokens"]);
    let total = acp_u64(u, &["totalTokens", "total_tokens"]);

    if let Some(inp) = input {
        usage.prompt_tokens = Tokens(inp);
        usage.max_prompt_tokens = usage.max_prompt_tokens.max(Tokens(inp));
        *has_authoritative_prompt_tokens = true;
        changed = true;
    }
    if let Some(read) = cached_read {
        usage.cached_tokens = Tokens(read);
        changed = true;
    }
    if let Some(write) = cached_write {
        usage.cache_write_tokens = Tokens(write);
        changed = true;
    }
    if output.is_some() || thought.is_some() {
        let out_n = output.unwrap_or(0);
        let th_n = thought.unwrap_or(0);
        let completion = match (input, total) {
            (Some(inp), Some(tot)) if th_n > 0 && tot == inp.saturating_add(out_n).saturating_add(th_n) => {
                out_n.saturating_add(th_n)
            }
            _ if out_n == 0 => th_n,
            _ => out_n,
        };
        usage.completion_tokens = Tokens(completion);
        changed = true;
    }
    changed
}

fn handle_permission_request(
    req_id: Value,
    params: &Value,
    options: &Options,
    wall_deadline: Option<Instant>,
    proc: &mut AcpProcess,
    announced_tools: &mut HashSet<String>,
    out: &mut AcpOut<'_>,
) {
    let tc = params.get("toolCall").or_else(|| params.get("tool_call")).unwrap_or(&Value::Null);
    let tid = tc
        .get("toolCallId")
        .or_else(|| tc.get("tool_call_id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("acp-perm-{req_id}"));
    let raw_title = tc.get("title").and_then(Value::as_str).unwrap_or("Antigravity action");
    let kind = tc.get("kind").and_then(Value::as_str).unwrap_or("other").to_owned();
    let raw_input = tc.get("rawInput").or_else(|| tc.get("raw_input"));
    let (title, detail, read_only) = classify_acp_tool(raw_title, &kind, raw_input, &home_dir());

    let opts = params.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
    // Iterate `kinds` in preference order so `allow_once` always wins over `allow_always`
    // (and `reject_once` over `reject_always`) regardless of server ordering.
    let find_opt = |kinds: &[&str]| -> Option<String> {
        kinds.iter().find_map(|wanted| {
            opts.iter().find_map(|o| {
                let k = o.get("kind").and_then(Value::as_str).unwrap_or("");
                if k == *wanted {
                    o.get("optionId").or_else(|| o.get("option_id")).and_then(Value::as_str).map(str::to_owned)
                } else {
                    None
                }
            })
        })
    };
    let allow_id = find_opt(&["allow_once", "allow_always"]);
    let reject_id = find_opt(&["reject_once", "reject_always"]);

    let call_id = CallId::new(tid.clone());
    announced_tools.insert(tid);

    let mut options = std::borrow::Cow::Borrowed(options);
    out.ctl.refresh_mode(&mut options);
    if !options.act {
        let reason = "Act is off, so Tasuke only looks and explains.";
        let outcome = match reject_id {
            Some(oid) => json!({ "outcome": "selected", "optionId": oid }),
            None => json!({ "outcome": "cancelled" }),
        };
        let _ = proc.write_json(&json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": { "outcome": outcome },
        }));
        out.send(Event::ToolCall {
            id: call_id.clone(),
            call: ToolCall::AcpTool { title, kind, detail, read_only },
            needs: Approval::Refused { reason: reason.into() },
        });
        out.send(Event::ToolOutput {
            id: call_id,
            output: ToolOutput {
                status: ToolStatus::Refused,
                text: reason.into(),
                exit_code: None,
                truncated: false,
                image: None,
            },
        });
        return;
    }

    let bypass = options.effective_permission_mode() == PermissionMode::Bypass && allow_id.is_some();
    out.send(Event::ToolCall {
        id: call_id.clone(),
        call: ToolCall::AcpTool { title, kind, detail, read_only },
        needs: if bypass {
            Approval::None
        } else {
            Approval::Ask { reason: "Antigravity requested permission to run this action.".into() }
        },
    });

    let decision = if bypass {
        Some(Decision::Allow)
    } else {
        out.ctl.wait_decision_until(&call_id, wall_deadline)
    };
    // Sending the card or waking up can cross the deadline, even in bypass mode.
    // Leave the loop to distinguish a time limit from explicit cancellation.
    match (decision, allow_id) {
        (Some(Decision::Allow), Some(oid))
            if !out.ctl.cancelled() && wall_deadline.is_none_or(|until| Instant::now() < until) =>
        {
            let _ = proc.write_json(&json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "outcome": { "outcome": "selected", "optionId": oid } },
            }));
            out.send(Event::ToolStarted { id: call_id });
        }
        (Some(Decision::Deny { note }), _) => {
            let outcome = match reject_id {
                Some(oid) => json!({ "outcome": "selected", "optionId": oid }),
                None => json!({ "outcome": "cancelled" }),
            };
            let _ = proc.write_json(&json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "outcome": outcome },
            }));
            out.send(Event::ToolOutput {
                id: call_id,
                output: ToolOutput {
                    status: ToolStatus::Denied,
                    text: note.unwrap_or_else(|| "The person declined this action.".into()),
                    exit_code: None,
                    truncated: false,
                    image: None,
                },
            });
        }
        _ => {
            let _ = proc.write_json(&json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "outcome": { "outcome": "cancelled" } },
            }));
        }
    }
}

pub(crate) fn str_field<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()))
}

fn is_readonly_mcp_tool(tool_name: &str, raw_input: Option<&Value>, home: &Path) -> bool {
    match tool_name {
        "search_conversations"
        | "recall_memory"
        | "memory_query"
        | "system_usage"
        | "load_skill"
        | "read_clipboard"
        | "list_machines"
        | "machine_telemetry"
        | "machine_read_file"
        | "machine_session"
        | "list_agents" => true,
        "machine_run" => raw_input
            .and_then(|v| str_field(v, &["command", "CommandLine", "cmd"]))
            .is_some_and(|cmd| crate::policy::classify_command(cmd, home) == Approval::None),
        _ => false,
    }
}

fn mcp_detail_summary(tool_name: &str, raw_input: Option<&Value>) -> String {
    let Some(v) = raw_input else { return String::new() };
    match tool_name {
        "search_conversations" | "recall_memory" => {
            str_field(v, &["query", "toolSummary"]).unwrap_or_default().to_owned()
        }
        "memory_query" | "memory_exec" => str_field(v, &["sql", "toolSummary"]).unwrap_or_default().to_owned(),
        "load_skill" => {
            let name = str_field(v, &["name"]).unwrap_or_default();
            match str_field(v, &["section"]) {
                Some(sec) if !name.is_empty() => format!("{name} ({sec})"),
                _ => name.to_owned(),
            }
        }
        "remember" => str_field(v, &["text", "toolSummary"]).unwrap_or_default().to_owned(),
        "tag_memory" | "forget" => str_field(v, &["id", "toolSummary"]).unwrap_or_default().to_owned(),
        "update_state" => match (str_field(v, &["scope"]), str_field(v, &["key"])) {
            (Some(s), Some(k)) => format!("{s}:{k}"),
            _ => String::new(),
        },
        "machine_telemetry" => str_field(v, &["machine", "toolSummary"])
            .map(|m| format!("[{m}]"))
            .unwrap_or_else(|| "all machines".into()),
        "machine_run" | "machine_read_file" | "machine_write_file" | "machine_edit_file" | "machine_dispatch"
        | "machine_session" => {
            let machine = str_field(v, &["machine"]).unwrap_or("peer");
            let arg = str_field(v, &["command", "CommandLine", "path", "Path", "request", "session_id", "toolSummary"])
                .unwrap_or("");
            if arg.is_empty() { format!("[{machine}]") } else { format!("[{machine}] {arg}") }
        }
        "delegate_task" => {
            let target = str_field(v, &["target"]).unwrap_or("agent");
            let task = str_field(v, &["task", "toolSummary"]).unwrap_or("");
            if task.is_empty() { target.to_owned() } else { format!("{target}: {task}") }
        }
        _ => str_field(v, &["toolSummary", "description", "query", "path", "command"])
            .map(str::to_owned)
            .unwrap_or_else(|| summarize_raw_value(Some(v))),
    }
}

/// Normalize an ACP `tool_call` into `(clean_title, clean_detail, read_only)` so
/// Tasuke folds read-only inspections, avoids duplicated titles, and never dumps
/// raw JSON blobs into the transcript.
pub(crate) fn classify_acp_tool(
    raw_title: &str,
    kind: &str,
    raw_input: Option<&Value>,
    home: &Path,
) -> (String, String, bool) {
    let raw_title = raw_title.trim();
    if let Some(pos) = raw_title.find("mcp_tasuke_") {
        let rest = &raw_title[pos + "mcp_tasuke_".len()..];
        let tool_name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        let detail = mcp_detail_summary(&tool_name, raw_input);
        let read_only = is_readonly_mcp_tool(&tool_name, raw_input, home);
        return (format!("mcp_tasuke_{tool_name}"), detail, read_only);
    }

    if kind == "execute" {
        let cmd = raw_input
            .and_then(|v| str_field(v, &["command", "CommandLine", "cmd"]))
            .unwrap_or(raw_title);
        let read_only = !cmd.is_empty() && crate::policy::classify_command(cmd, home) == Approval::None;
        return (cmd.to_owned(), String::new(), read_only);
    }

    if matches!(kind, "read" | "search" | "fetch" | "think") {
        let extracted = raw_input
            .and_then(|v| {
                str_field(
                    v,
                    &["path", "Path", "AbsolutePath", "TargetFile", "file_path", "url", "Url", "query", "Query", "Pattern", "pattern", "toolSummary"],
                )
            })
            .map(str::to_owned)
            .unwrap_or_else(|| summarize_raw_value(raw_input));
        let title_clean = if kind == "read" {
            raw_title.strip_prefix("File ").unwrap_or(raw_title)
        } else {
            raw_title
        };
        if kind == "read" && !extracted.is_empty() {
            return (extracted, String::new(), true);
        }
        if extracted.is_empty() || extracted == title_clean || extracted == raw_title {
            return (title_clean.to_owned(), String::new(), true);
        }
        return (title_clean.to_owned(), extracted, true);
    }

    if matches!(kind, "edit" | "write" | "delete") {
        let extracted = raw_input
            .and_then(|v| str_field(v, &["path", "Path", "AbsolutePath", "TargetFile", "file_path", "toolSummary"]))
            .map(str::to_owned)
            .unwrap_or_else(|| summarize_raw_value(raw_input));
        let title_clean = raw_title.strip_prefix("File ").unwrap_or(raw_title);
        if !extracted.is_empty() && (raw_title.starts_with("File ") || extracted == title_clean) {
            return (extracted, String::new(), false);
        }
        if extracted.is_empty() || extracted == title_clean {
            return (title_clean.to_owned(), String::new(), false);
        }
        return (title_clean.to_owned(), extracted, false);
    }

    let summary = raw_input
        .and_then(|v| str_field(v, &["toolSummary", "description", "query", "path", "Path", "command", "CommandLine"]))
        .map(str::to_owned)
        .unwrap_or_else(|| summarize_raw_value(raw_input));
    let detail = if summary == raw_title { String::new() } else { summary };
    (raw_title.to_owned(), detail, false)
}

pub(crate) fn extract_content_text(content: Option<&Value>) -> Option<String> {
    let c = content?;
    if let Some(s) = c.as_str() {
        return Some(s.to_owned());
    }
    if let Some(t) = c.get("text").and_then(Value::as_str) {
        return Some(t.to_owned());
    }
    if let Some(inner) = c.get("content")
        && let Some(t) = extract_content_text(Some(inner))
    {
        return Some(t);
    }
    if let Some(arr) = c.as_array() {
        let joined: Vec<String> = arr
            .iter()
            .filter_map(|item| extract_content_text(Some(item)))
            .filter(|s| !s.is_empty())
            .collect();
        if !joined.is_empty() {
            return Some(joined.join("\n"));
        }
    }
    None
}

fn extract_tool_output(update: &Value) -> String {
    if let Some(t) = extract_content_text(update.get("content"))
        && !t.trim().is_empty()
    {
        return t;
    }
    if let Some(raw) = update.get("rawOutput").or_else(|| update.get("raw_output")) {
        if let Some(t) = extract_content_text(Some(raw))
            && !t.trim().is_empty()
        {
            return t;
        }
        if let Some(t) = str_field(raw, &["output", "stdout", "result", "message"])
            && !t.trim().is_empty()
        {
            return t.to_owned();
        }
        return summarize_raw_value(Some(raw));
    }
    String::new()
}

pub(crate) fn summarize_raw_value(v: Option<&Value>) -> String {
    let Some(v) = v else { return String::new() };
    if v.is_null() {
        return String::new();
    }
    if let Some(s) = v.as_str() {
        return s.to_owned();
    }
    if let Some(s) = str_field(
        v,
        &["command", "CommandLine", "cmd", "path", "Path", "AbsolutePath", "TargetFile", "file_path", "toolSummary", "query"],
    ) {
        return s.to_owned();
    }
    let s = v.to_string();
    if s == "{}" || s == "[]" {
        String::new()
    } else {
        s.chars().take(400).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use crate::Agent;
    use crate::harness::TEST_ENV_LOCK as ENV_LOCK;
    use crate::options::DataDir;

    fn make_mock_acp(dir: &std::path::Path) -> PathBuf {
        let bin = dir.join("mock-antigravity");
        let log = dir.join("acp-seen.jsonl");
        let args_log = dir.join("acp-args.txt");
        let script = format!(
            r#"#!/bin/sh
printf '%s\n' "$*" > "{args_log}"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"Mock Antigravity","version":"1.0"}}}}}}\n' "$id"
      ;;
    *'"method":"session/new"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"acp-sess-42","models":{{"currentModelId":"existing"}}}}}}\n' "$id"
      ;;
    *'"modelId":"unavailable"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32602,"message":"Unavailable"}}}}\n' "$id"
      ;;
    *'"method":"session/set_mode"'*|*'"method":"session/set_model"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-42","update":{{"sessionUpdate":"agent_thought_chunk","content":{{"type":"text","text":"Thinking via ACP"}}}}}}}}'
      printf '%s\n' '{{"jsonrpc":"2.0","id":98,"method":"fs/unsupported_probe","params":{{}}}}'
      IFS= read -r unknown_reply
      printf '%s\n' "$unknown_reply" >> "{log}"
      # Drain the final permission reply and session/cancel even if shutdown sends TERM.
      trap '' TERM
      # Put allow_always BEFORE allow_once to verify Tasuke strictly prefers allow_once.
      printf '%s\n' '{{"jsonrpc":"2.0","id":99,"method":"session/request_permission","params":{{"sessionId":"acp-sess-42","toolCall":{{"toolCallId":"tc-1","title":"List files","kind":"execute","rawInput":{{"command":"ls -la"}}}},"options":[{{"optionId":"allow-always-1","kind":"allow_always","name":"Always"}},{{"optionId":"allow-1","kind":"allow_once","name":"Allow"}},{{"optionId":"deny-1","kind":"reject_once","name":"Deny"}}]}} }}'
      IFS= read -r perm_reply
      printf '%s\n' "$perm_reply" >> "{log}"
      case "$perm_reply" in
        *'"outcome":"cancelled"'*)
          IFS= read -r cancel
          printf '%s\n' "$cancel" >> "{log}"
          exit 0
          ;;
      esac
      printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-42","update":{{"sessionUpdate":"tool_call_update","toolCallId":"tc-1","status":"completed","rawOutput":"README.md"}}}}}}'
      printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-42","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"Hello from Antigravity ACP!"}}}}}}}}'
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$id"
      ;;
  esac
done
"#,
            log = log.display(),
            args_log = args_log.display(),
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[test]
    fn acp_turn_streams_thought_handles_permission_card_and_saves_session() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_mock_acp(&root);
        let fake_tasuke = root.join("tasuke");
        fs::write(&fake_tasuke, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&fake_tasuke, fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin);
            std::env::set_var("TASUKE_MCP_BIN", &fake_tasuke);
        }

        let data_dir = DataDir::new(root.join("data"));
        let session = Session::create(&data_dir).unwrap();
        let mut opts = Options::new("", "gemini-3-pro");
        opts.data_dir = data_dir.clone();
        opts.use_cloud(tasuke_models::CloudProvider::Google, "gemini-3-pro");
        opts.request_timeout = Duration::from_millis(300);

        let handle = Agent::start(&session, "check files", opts);
        let mut saw_thought = false;
        let mut saw_text = String::new();
        let mut saw_perm_ask = false;
        let mut saw_output = false;
        let mut finished = None;

        for ev in handle.events() {
            match ev {
                Event::ReasoningDelta { text } if text.contains("Thinking via ACP") => saw_thought = true,
                Event::TextDelta { text } => saw_text.push_str(&text),
                Event::ToolCall { id, call: ToolCall::AcpTool { title, .. }, needs } if needs.asks() => {
                    assert_eq!(title, "ls -la");
                    saw_perm_ask = true;
                    // With no wall limit the idle timer must restart after a slow approval.
                    std::thread::sleep(Duration::from_millis(350));
                    handle.decide(&id, Decision::Allow);
                }
                Event::ToolOutput { output, .. } if output.text.contains("README.md") => saw_output = true,
                Event::TurnFinished { reason, .. } => finished = Some(reason),
                Event::Error { text, .. } => panic!("unexpected ACP error: {text}"),
                _ => {}
            }
        }
        handle.join();

        assert!(saw_thought, "expected reasoning delta from ACP");
        assert!(saw_perm_ask, "expected permission approval card");
        assert!(saw_output, "expected tool output update");
        assert_eq!(saw_text, "Hello from Antigravity ACP!");
        assert_eq!(finished, Some(FinishReason::Answered));

        // Verify honest clientInfo, default mode, -32601 reply on unknown RPC, and allow_once preferred over allow_always.
        let seen = fs::read_to_string(root.join("acp-seen.jsonl")).unwrap();
        assert!(seen.contains(r#""name":"tasuke""#), "{seen}");
        assert!(seen.contains(r#""mcp-serve""#), "expected local tasuke MCP server attached in session/new: {seen}");
        assert!(seen.contains(r#""modeId":"default""#), "{seen}");
        assert!(seen.contains(r#""code":-32601"#), "expected -32601 for unknown RPC: {seen}");
        assert!(seen.contains(r#""optionId":"allow-1""#), "expected allow_once selected: {seen}");
        assert!(!seen.contains(r#""optionId":"allow-always-1""#), "must not select allow_always when allow_once exists: {seen}");

        let args = fs::read_to_string(root.join("acp-args.txt")).unwrap();
        assert!(!args.contains("--dangerously-skip-permissions"), "manual mode must not pass bypass flag: {args}");

        // Verify ACP sessionId was persisted for subsequent turns.
        let reloaded = Session::load(&data_dir, session.id()).unwrap();
        assert_eq!(reloaded.acp_session_id().as_deref(), Some("acp-sess-42"));
        let entries = reloaded.transcript().unwrap();
        assert!(entries.iter().any(|e| matches!(e, crate::Entry::Event {
            event: Event::TurnFinished { resolved_model: Some(id), .. }, ..
        } if id == "gemini-3-pro")));

        // SAFETY: guarded by ENV_LOCK.
        shutdown_warm_acp();
        unsafe {
            std::env::remove_var("TASUKE_ANTIGRAVITY_BIN");
            std::env::remove_var("TASUKE_MCP_BIN");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn acp_permission_wait_distinguishes_time_limit_from_user_cancel() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-limit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_mock_acp(&root);
        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin) };

        for expected in [FinishReason::TimeLimit, FinishReason::Cancelled] {
            let data_dir = DataDir::new(root.join("data"));
            let session = Session::create(&data_dir).unwrap();
            let mut opts = Options::new("", "default");
            opts.data_dir = data_dir;
            let model = if expected == FinishReason::Cancelled { "unavailable" } else { "default" };
            opts.use_cloud(tasuke_models::CloudProvider::Google, model);
            opts.time_limit = Some(Duration::from_millis(300));
            let handle = Agent::start(&session, "check files", opts);
            let mut asked = false;
            let mut warned = false;
            loop {
                let Ok(event) = handle.events().recv_timeout(Duration::from_secs(5)) else {
                    handle.cancel();
                    handle.join();
                    panic!("turn did not finish");
                };
                match event {
                    Event::ToolCall { needs, .. } if needs.asks() => {
                        asked = true;
                        if expected == FinishReason::Cancelled {
                            handle.cancel();
                        }
                    }
                    Event::ToolStarted { .. } => panic!("unapproved tool started"),
                    Event::Notice { level: Level::Warning, text } if text.contains("time limit") => warned = true,
                    Event::Error { text, .. } => panic!("unexpected ACP error: {text}"),
                    Event::TurnFinished { reason, resolved_model, .. } => {
                        assert_eq!(resolved_model.as_deref(), Some("existing"));
                        assert_eq!(reason, expected);
                        break;
                    }
                    _ => {}
                }
            }
            handle.join();
            assert!(asked);
            assert_eq!(warned, expected == FinishReason::TimeLimit);
            let seen = fs::read_to_string(root.join("acp-seen.jsonl")).unwrap();
            let mut lines = seen.lines().rev();
            let cancel: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
            let reply: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
            assert_eq!(reply["id"], 99);
            assert_eq!(reply["result"]["outcome"], json!({"outcome": "cancelled"}));
            assert_eq!(cancel["method"], "session/cancel");
        }
        // SAFETY: guarded by ENV_LOCK.
        shutdown_warm_acp();
        unsafe { std::env::remove_var("TASUKE_ANTIGRAVITY_BIN") };
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn acp_turn_refuses_permission_when_act_is_off() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-ro-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_mock_acp(&root);
        let fake_tasuke = root.join("tasuke");
        fs::write(&fake_tasuke, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&fake_tasuke, fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin);
            std::env::set_var("TASUKE_MCP_BIN", &fake_tasuke);
        }

        let data_dir = DataDir::new(root.join("data"));
        let session = Session::create(&data_dir).unwrap();
        let mut opts = Options::new("", "gemini-3-pro");
        opts.data_dir = data_dir;
        opts.act = false;
        opts.set_permission_mode(PermissionMode::Bypass);
        opts.use_cloud(tasuke_models::CloudProvider::Google, "gemini-3-pro");

        let handle = Agent::start(&session, "check files", opts);
        let mut saw_ask = false;
        let mut saw_refused_call = false;
        let mut saw_refused_output = false;
        let mut finished = None;

        for ev in handle.events() {
            match ev {
                Event::ToolCall { needs, .. } => {
                    if needs.asks() {
                        saw_ask = true;
                    }
                    if matches!(needs, Approval::Refused { .. }) {
                        saw_refused_call = true;
                    }
                }
                Event::ToolOutput { output, .. } if output.status == ToolStatus::Refused => {
                    saw_refused_output = true;
                }
                Event::TurnFinished { reason, .. } => finished = Some(reason),
                Event::Error { text, .. } => panic!("unexpected ACP error: {text}"),
                _ => {}
            }
        }
        handle.join();

        assert!(!saw_ask, "read-only mode (act=false) must never prompt to allow an action");
        assert!(saw_refused_call, "expected Approval::Refused tool call event");
        assert!(saw_refused_output, "expected ToolStatus::Refused tool output event");
        assert_eq!(finished, Some(FinishReason::Answered));

        let seen = fs::read_to_string(root.join("acp-seen.jsonl")).unwrap();
        assert!(seen.contains(r#""modeId":"plan""#), "act=false should request plan mode: {seen}");
        assert!(seen.contains(r#""optionId":"deny-1""#), "expected reject option sent to ACP: {seen}");
        assert!(!seen.contains(r#""optionId":"allow-1""#), "must not send allow option: {seen}");
        let args = fs::read_to_string(root.join("acp-args.txt")).unwrap();
        assert!(!args.contains("--dangerously-skip-permissions"), "act=false must never pass bypass flag: {args}");

        // SAFETY: guarded by ENV_LOCK.
        shutdown_warm_acp();
        unsafe {
            std::env::remove_var("TASUKE_ANTIGRAVITY_BIN");
            std::env::remove_var("TASUKE_MCP_BIN");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn acp_permission_modes_set_mode_and_bypass_flag() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-modes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_mock_acp(&root);
        let fake_tasuke = root.join("tasuke");
        fs::write(&fake_tasuke, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&fake_tasuke, fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin);
            std::env::set_var("TASUKE_MCP_BIN", &fake_tasuke);
        }

        // 1. Auto mode: sends session/set_mode "auto", does NOT pass --dangerously-skip-permissions,
        //    and still prompts if ACP escalates a permission request.
        let data_dir = DataDir::new(root.join("data-auto"));
        let session = Session::create(&data_dir).unwrap();
        let mut opts = Options::new("", "default");
        opts.data_dir = data_dir;
        opts.set_permission_mode(PermissionMode::Auto);
        opts.use_cloud(tasuke_models::CloudProvider::Google, "default");
        let handle = Agent::start(&session, "edit file", opts);
        let mut auto_asked = false;
        for ev in handle.events() {
            if let Event::ToolCall { id, needs, .. } = ev
                && needs.asks()
            {
                auto_asked = true;
                handle.decide(&id, Decision::Allow);
            }
        }
        handle.join();
        assert!(auto_asked, "Auto mode should prompt when ACP escalates an irreversible action");
        let seen_auto = fs::read_to_string(root.join("acp-seen.jsonl")).unwrap();
        let args_auto = fs::read_to_string(root.join("acp-args.txt")).unwrap();
        assert!(seen_auto.contains(r#""modeId":"auto""#), "{seen_auto}");
        assert!(!args_auto.contains("--dangerously-skip-permissions"), "{args_auto}");

        // 2. Bypass mode: passes --dangerously-skip-permissions and auto-approves without prompting.
        let _ = fs::remove_file(root.join("acp-seen.jsonl"));
        let data_dir2 = DataDir::new(root.join("data-bypass"));
        let session2 = Session::create(&data_dir2).unwrap();
        let mut opts2 = Options::new("", "default");
        opts2.data_dir = data_dir2;
        opts2.set_permission_mode(PermissionMode::Bypass);
        opts2.use_cloud(tasuke_models::CloudProvider::Google, "default");
        let handle2 = Agent::start(&session2, "run everything", opts2);
        let mut bypass_asked = false;
        let mut finished = None;
        for ev in handle2.events() {
            match ev {
                Event::ToolCall { needs, .. } if needs.asks() => bypass_asked = true,
                Event::TurnFinished { reason, .. } => finished = Some(reason),
                _ => {}
            }
        }
        handle2.join();
        assert!(!bypass_asked, "Bypass mode must not prompt for approval");
        assert_eq!(finished, Some(FinishReason::Answered));
        let args_bypass = fs::read_to_string(root.join("acp-args.txt")).unwrap();
        let seen_bypass = fs::read_to_string(root.join("acp-seen.jsonl")).unwrap();
        assert!(args_bypass.contains("--dangerously-skip-permissions"), "{args_bypass}");
        assert!(seen_bypass.contains(r#""optionId":"allow-1""#), "{seen_bypass}");

        // SAFETY: guarded by ENV_LOCK.
        shutdown_warm_acp();
        unsafe {
            std::env::remove_var("TASUKE_ANTIGRAVITY_BIN");
            std::env::remove_var("TASUKE_MCP_BIN");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn acp_shutdown_kills_entire_process_group_on_cancel() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-pgid-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let bin = root.join("mock-antigravity-hang");
        let log = root.join("acp-seen.jsonl");
        let child_pid_file = root.join("grandchild.pid");
        let script = format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"Mock Antigravity","version":"1.0"}}}}}}\n' "$id"
      ;;
    *'"method":"session/new"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"acp-sess-pgid"}}}}\n' "$id"
      ;;
    *'"method":"session/set_mode"'*|*'"method":"session/set_model"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      sleep 30 </dev/null >/dev/null 2>&1 &
      printf '%s\n' "$!" > "{pid_file}"
      printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-pgid","update":{{"sessionUpdate":"agent_thought_chunk","content":{{"type":"text","text":"Working"}}}}}}}}'
      # Deliberately hang even after session/cancel so shutdown() must tear down the process group.
      while IFS= read -r extra; do
        printf '%s\n' "$extra" >> "{log}"
      done
      sleep 30
      ;;
  esac
done
"#,
            log = log.display(),
            pid_file = child_pid_file.display(),
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin) };

        let data_dir = DataDir::new(root.join("data"));
        let session = Session::create(&data_dir).unwrap();
        let mut opts = Options::new("", "default");
        opts.data_dir = data_dir;
        opts.use_cloud(tasuke_models::CloudProvider::Google, "default");

        let handle = Agent::start(&session, "run slow task", opts);
        let mut finished = None;
        for ev in handle.events() {
            match ev {
                Event::ReasoningDelta { .. } => {
                    handle.cancel();
                }
                Event::TurnFinished { reason, .. } => finished = Some(reason),
                _ => {}
            }
        }
        handle.join();

        assert_eq!(finished, Some(FinishReason::Cancelled));
        let seen = fs::read_to_string(&log).unwrap();
        assert!(seen.contains(r#""method":"session/cancel""#), "expected session/cancel sent: {seen}");

        let grandchild_pid: libc::pid_t = fs::read_to_string(&child_pid_file).unwrap().trim().parse().unwrap();
        // Give the OS a moment to finish reaping if SIGKILL just landed.
        let mut dead = false;
        for _ in 0..20 {
            // SAFETY: signal 0 only tests whether the PID still exists.
            if unsafe { libc::kill(grandchild_pid, 0) } != 0 {
                dead = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !dead {
            // Clean up if the test fails so we don't leak `sleep 30`.
            unsafe { libc::kill(grandchild_pid, libc::SIGKILL) };
        }
        assert!(dead, "grandchild process {grandchild_pid} survived ACP shutdown");

        // SAFETY: guarded by ENV_LOCK.
        shutdown_warm_acp();
        unsafe {
            std::env::remove_var("TASUKE_ANTIGRAVITY_BIN");
            std::env::remove_var("TASUKE_MCP_BIN");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn classify_acp_tool_normalizes_mcp_exec_read_and_mcp_output() {
        let home = PathBuf::from("/home/scott");
        let (title, detail, ro) = classify_acp_tool(
            "Run mcp_tasuke_search_conversations",
            "other",
            Some(&json!({"query": "naming convention", "toolSummary": "Search"})),
            &home,
        );
        assert_eq!((title.as_str(), detail.as_str(), ro), ("mcp_tasuke_search_conversations", "naming convention", true));

        let (title, detail, ro) = classify_acp_tool(
            "ls -la /home/scott",
            "execute",
            Some(&json!({"CommandLine": "ls -la /home/scott"})),
            &home,
        );
        assert_eq!((title.as_str(), detail.as_str(), ro), ("ls -la /home/scott", "", true));

        let (title, detail, ro) = classify_acp_tool(
            "rm -rf /tmp/test",
            "execute",
            Some(&json!({"command": "rm -rf /tmp/test"})),
            &home,
        );
        assert_eq!((title.as_str(), detail.as_str(), ro), ("rm -rf /tmp/test", "", false));

        let (title, detail, ro) = classify_acp_tool(
            "File apps/tasuke/src/session.rs",
            "read",
            Some(&json!({"AbsolutePath": "/home/scott/apps/tasuke/src/session.rs"})),
            &home,
        );
        assert_eq!((title.as_str(), detail.as_str(), ro), ("/home/scott/apps/tasuke/src/session.rs", "", true));

        let extracted = extract_tool_output(&json!({
            "rawOutput": {"content": [{"type": "text", "text": "Match 1"}, {"type": "text", "text": "Match 2"}]}
        }));
        assert_eq!(extracted, "Match 1\nMatch 2");
    }

    fn make_warm_mock_acp(dir: &Path, reply_text: &str) -> PathBuf {
        let bin = dir.join("mock-warm-antigravity");
        let log = dir.join("acp-seen.jsonl");
        let spawns = dir.join("acp-spawns.txt");
        let script = format!(
            r#"#!/bin/sh
printf '%s\n' "$$" >> "{spawns}"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"Mock Warm Antigravity","version":"1.0"}}}}}}\n' "$id"
      ;;
    *'"method":"session/new"'*|*'"method":"session/load"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"acp-sess-warm","models":{{"currentModelId":"default"}}}}}}\n' "$id"
      ;;
    *'"method":"session/set_mode"'*|*'"method":"session/set_model"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-warm","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"{reply}"}}}}}}}}'
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$id"
      ;;
  esac
done
"#,
            spawns = spawns.display(),
            log = log.display(),
            reply = reply_text,
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    fn wait_pid_dead(pid: libc::pid_t) -> bool {
        for _ in 0..30 {
            // SAFETY: signal 0 tests whether the PID exists.
            if unsafe { libc::kill(pid, 0) } != 0 {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn warm_acp_reuses_process_and_refreshes_on_act_change() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        shutdown_warm_acp();
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-warm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_warm_mock_acp(&root, "Warm reply");
        let fake_tasuke = root.join("tasuke");
        fs::write(&fake_tasuke, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&fake_tasuke, fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin);
            std::env::set_var("TASUKE_MCP_BIN", &fake_tasuke);
            std::env::remove_var("TASUKE_ACP_DISABLE_POOL");
            std::env::remove_var("TASUKE_ACP_IDLE_SECS");
        }

        let data_dir = DataDir::new(root.join("data"));
        let session = Session::create(&data_dir).unwrap();

        let run_turn = |act: bool| {
            let reloaded = Session::load(&data_dir, session.id()).unwrap();
            let mut opts = Options::new("", "gemini-4-neon-high");
            opts.data_dir = data_dir.clone();
            opts.act = act;
            opts.use_cloud(tasuke_models::CloudProvider::Google, "gemini-4-neon-high");
            let handle = Agent::start(&reloaded, "ping", opts);
            let mut text = String::new();
            let mut finished = None;
            for ev in handle.events() {
                match ev {
                    Event::TextDelta { text: d } => text.push_str(&d),
                    Event::TurnFinished { reason, .. } => finished = Some(reason),
                    Event::Error { text: e, .. } => panic!("unexpected ACP error: {e}"),
                    _ => {}
                }
            }
            handle.join();
            assert_eq!(text, "Warm reply");
            assert_eq!(finished, Some(FinishReason::Answered));
        };

        // Turn 1: spawns once, initialize, session/new, set_mode, set_model.
        run_turn(true);
        // Turn 2: same session & act -> reuses warm process AND skips initialize, session/load, set_mode, set_model.
        run_turn(true);
        let spawns_after_two = fs::read_to_string(root.join("acp-spawns.txt")).unwrap();
        assert_eq!(spawns_after_two.lines().count(), 1, "expected 1 warm spawn across two turns: {spawns_after_two}");
        let seen_after_two = fs::read_to_string(root.join("acp-seen.jsonl")).unwrap();
        assert_eq!(seen_after_two.matches(r#""method":"initialize""#).count(), 1, "{seen_after_two}");
        assert_eq!(seen_after_two.matches(r#""method":"session/load""#).count(), 0, "{seen_after_two}");
        assert_eq!(seen_after_two.matches(r#""method":"session/set_model""#).count(), 1, "{seen_after_two}");

        // Turn 3: act flips false -> reuses SAME warm process, refreshes session/load with --read-only & plan mode.
        run_turn(false);
        let spawns_after_three = fs::read_to_string(root.join("acp-spawns.txt")).unwrap();
        assert_eq!(spawns_after_three.lines().count(), 1, "{spawns_after_three}");
        let seen_after_three = fs::read_to_string(root.join("acp-seen.jsonl")).unwrap();
        assert_eq!(seen_after_three.matches(r#""method":"initialize""#).count(), 1, "{seen_after_three}");
        assert_eq!(seen_after_three.matches(r#""method":"session/load""#).count(), 1, "{seen_after_three}");
        assert!(seen_after_three.contains(r#""modeId":"plan""#), "{seen_after_three}");

        shutdown_warm_acp();
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::remove_var("TASUKE_ANTIGRAVITY_BIN");
            std::env::remove_var("TASUKE_MCP_BIN");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn warm_acp_recovers_if_parked_process_died_and_shutdown_cleans_up() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        shutdown_warm_acp();
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-recover-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_warm_mock_acp(&root, "Recovered reply");
        let fake_tasuke = root.join("tasuke");
        fs::write(&fake_tasuke, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&fake_tasuke, fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin);
            std::env::set_var("TASUKE_MCP_BIN", &fake_tasuke);
            std::env::remove_var("TASUKE_ACP_DISABLE_POOL");
            std::env::remove_var("TASUKE_ACP_IDLE_SECS");
        }

        let data_dir = DataDir::new(root.join("data"));
        let session = Session::create(&data_dir).unwrap();
        let run_once = || {
            let reloaded = Session::load(&data_dir, session.id()).unwrap();
            let mut opts = Options::new("", "default");
            opts.data_dir = data_dir.clone();
            opts.use_cloud(tasuke_models::CloudProvider::Google, "default");
            let handle = Agent::start(&reloaded, "hello", opts);
            let mut finished = None;
            for ev in handle.events() {
                if let Event::TurnFinished { reason, .. } = ev {
                    finished = Some(reason);
                } else if let Event::Error { text, .. } = ev {
                    panic!("unexpected ACP error: {text}");
                }
            }
            handle.join();
            assert_eq!(finished, Some(FinishReason::Answered));
        };

        run_once();
        let pid1: libc::pid_t = fs::read_to_string(root.join("acp-spawns.txt")).unwrap().trim().parse().unwrap();
        // Simulate external death of the idle ACP daemon (turns into a zombie until `take_warm` reaps it).
        // SAFETY: killing test-owned mock child PID.
        unsafe { libc::kill(pid1, libc::SIGKILL) };
        let mut exited = false;
        for _ in 0..30 {
            let gone = unsafe { libc::kill(pid1, 0) } != 0;
            let zombie = fs::read_to_string(format!("/proc/{pid1}/stat"))
                .ok()
                .is_some_and(|s| s.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')));
            if gone || zombie {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(exited, "mock child {pid1} did not exit after SIGKILL");

        // Turn 2 should detect & reap the dead warm child and cold-respawn transparently.
        run_once();
        assert!(wait_pid_dead(pid1), "take_warm should have reaped exited warm ACP child {pid1}");
        let spawns = fs::read_to_string(root.join("acp-spawns.txt")).unwrap();
        let pids: Vec<libc::pid_t> = spawns.lines().map(|l| l.trim().parse().unwrap()).collect();
        assert_eq!(pids.len(), 2, "expected respawn after warm process died: {spawns}");

        shutdown_warm_acp();
        assert!(wait_pid_dead(pids[1]), "shutdown_warm_acp must kill warm ACP child {}", pids[1]);

        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::remove_var("TASUKE_ANTIGRAVITY_BIN");
            std::env::remove_var("TASUKE_MCP_BIN");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pick_fast_acp_model_prefers_lowest_latency_variant() {
        use tasuke_models::CloudModelInfo;
        let m = |id: &str| CloudModelInfo { id: id.into(), name: id.into(), context: None };
        assert_eq!(
            pick_fast_acp_model(&[
                m("default"),
                m("gemini-4-neon-high"),
                m("gemini-3-flash-high"),
                m("gemini-3-flash"),
                m("gemini-3-flash-lite"),
            ])
            .as_deref(),
            Some("gemini-3-flash-lite")
        );
        assert_eq!(
            pick_fast_acp_model(&[m("gemini-4-neon-high"), m("gemini-4-flash-high"), m("gemini-4-flash-medium")])
                .as_deref(),
            Some("gemini-4-flash-medium")
        );
        assert_eq!(pick_fast_acp_model(&[m("gemini-4-neon-high"), m("gemini-3-pro")]), None);
    }

    #[test]
    fn generate_title_acp_sets_model_reuses_warm_worker_and_shuts_down() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        shutdown_warm_acp();
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-title-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = root.join("mock-title-antigravity");
        let log = root.join("acp-seen.jsonl");
        let spawns = root.join("acp-spawns.txt");
        let script = format!(
            r#"#!/bin/sh
printf '%s\n' "$$" >> "{spawns}"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"Mock Title ACP","version":"1.0"}}}}}}\n' "$id"
      ;;
    *'"method":"session/new"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"acp-sess-title","models":{{"currentModelId":"gemini-4-neon-high","availableModels":[{{"modelId":"gemini-4-neon-high","name":"Gemini 4 Neon (High)"}},{{"modelId":"gemini-4-flash","name":"Gemini 4 Flash"}}]}} }}}}\n' "$id"
      ;;
    *'"method":"session/set_mode"'*|*'"method":"session/set_model"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-title","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"\"Fix Login Bug\"\n"}}}}}}}}'
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$id"
      ;;
  esac
done
"#,
            spawns = spawns.display(),
            log = log.display(),
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin);
            std::env::remove_var("TASUKE_ACP_DISABLE_POOL");
            std::env::remove_var("TASUKE_ACP_IDLE_SECS");
        }

        let mut opts = Options::new("", "gemini-4-flash");
        opts.data_dir = DataDir::new(root.join("data"));
        opts.use_cloud(tasuke_models::CloudProvider::Google, "gemini-4-flash");

        let spec = WrapperSpec::ANTIGRAVITY;
        let title1 = generate_title_acp(spec, &opts, "summarize");
        assert_eq!(title1.as_deref(), Some("Fix Login Bug"));

        // Second call with `default` reuses the SAME warm title worker and picks `gemini-4-flash`.
        let mut opts_auto = Options::new("", "default");
        opts_auto.data_dir = opts.data_dir.clone();
        opts_auto.use_cloud(tasuke_models::CloudProvider::Google, "default");
        let title2 = generate_title_acp(spec, &opts_auto, "summarize again");
        assert_eq!(title2.as_deref(), Some("Fix Login Bug"));

        let spawns_text = fs::read_to_string(&spawns).unwrap();
        assert_eq!(spawns_text.lines().count(), 1, "expected 1 warm title spawn across 2 calls: {spawns_text}");
        let seen = fs::read_to_string(&log).unwrap();
        assert!(seen.contains(r#""mcpServers":[]"#), "{seen}");
        assert!(seen.contains(r#""modeId":"plan""#), "{seen}");
        assert_eq!(seen.matches(r#""modelId":"gemini-4-flash""#).count(), 2, "{seen}");

        let pid: libc::pid_t = spawns_text.trim().parse().unwrap();
        shutdown_warm_acp();
        assert!(wait_pid_dead(pid), "shutdown_warm_acp must kill warm title ACP child {pid}");

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::remove_var("TASUKE_ANTIGRAVITY_BIN") };
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn acp_usage_update_and_prompt_result_populate_live_and_final_usage() {
        let mut u = Usage::default();
        let mut auth = false;

        assert!(apply_acp_usage_update(&mut u, &json!({"used": 14_200, "size": 1_000_000}), &mut auth));
        assert_eq!(u.max_prompt_tokens, Tokens(14_200));
        assert_eq!(u.prompt_tokens, Tokens(14_200));
        assert_eq!(u.context_window, Some(Tokens(1_000_000)));
        assert!(!auth);

        // PromptResponse.usage supplies authoritative prompt/cache/output counts.
        assert!(apply_acp_prompt_usage(
            &mut u,
            &json!({
                "inputTokens": 15_000,
                "cachedReadTokens": 11_000,
                "cachedWriteTokens": 500,
                "outputTokens": 420,
                "thoughtTokens": 180,
                "totalTokens": 15_600
            }),
            &mut auth,
        ));
        assert!(auth);
        assert_eq!(u.prompt_tokens, Tokens(15_000));
        assert_eq!(u.max_prompt_tokens, Tokens(15_000));
        assert_eq!(u.cached_tokens, Tokens(11_000));
        assert_eq!(u.cache_write_tokens, Tokens(500));
        assert_eq!(u.completion_tokens, Tokens(600));
        assert_eq!(u.context_window, Some(Tokens(1_000_000)));
    }

    #[test]
    fn acp_turn_streams_usage_update_without_persisting_it_and_saves_final_usage() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        shutdown_warm_acp();
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-usage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = root.join("mock-acp-usage");
        let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"Antigravity"}}}\n' "$id"
      ;;
    *'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"acp-u-1","models":{"currentModelId":"gemini-4-neon-high","availableModels":[]}}}\n' "$id"
      ;;
    *'"method":"session/set_mode"'*|*'"method":"session/set_model"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp-u-1","update":{"sessionUpdate":"usage_update","used":22400,"size":1000000}}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp-u-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"All set."}}}}'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn","usage":{"inputTokens":24000,"cachedReadTokens":18000,"outputTokens":350,"totalTokens":24350}}}\n' "$id"
      ;;
  esac
done
"#;
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let prev_bin = std::env::var_os("TASUKE_ANTIGRAVITY_BIN");
        let prev_disable = std::env::var_os("TASUKE_ACP_DISABLE_POOL");
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin);
            std::env::set_var("TASUKE_ACP_DISABLE_POOL", "1");
        }

        let data_dir = DataDir::new(root.join("data"));
        let session = Session::create(&data_dir).unwrap();
        let mut opts = Options::new("", "default");
        opts.data_dir = data_dir.clone();
        opts.use_cloud(tasuke_models::CloudProvider::Google, "default");

        let handle = Agent::start(&session, "check usage", opts);
        let events: Vec<Event> = handle.events().into_iter().collect();
        handle.join();

        let live_updates: Vec<Usage> = events
            .iter()
            .filter_map(|e| match e {
                Event::UsageUpdate { usage } => Some(*usage),
                _ => None,
            })
            .collect();
        assert_eq!(live_updates.len(), 1, "expected 1 live UsageUpdate: {events:?}");
        assert_eq!(live_updates[0].max_prompt_tokens, Tokens(22_400));
        assert_eq!(live_updates[0].context_window, Some(Tokens(1_000_000)));

        let final_usage = events
            .iter()
            .find_map(|e| match e {
                Event::TurnFinished { usage, .. } => Some(*usage),
                _ => None,
            })
            .expect("TurnFinished");
        assert_eq!(final_usage.prompt_tokens, Tokens(24_000));
        assert_eq!(final_usage.cached_tokens, Tokens(18_000));
        assert_eq!(final_usage.completion_tokens, Tokens(350));
        assert_eq!(final_usage.max_prompt_tokens, Tokens(24_000));
        assert_eq!(final_usage.context_window, Some(Tokens(1_000_000)));

        // Live UsageUpdate events are not written to the JSONL session file.
        let raw_session = fs::read_to_string(session.path()).unwrap();
        assert!(!raw_session.contains("usage_update"), "UsageUpdate must not bloat session log: {raw_session}");
        assert!(raw_session.contains("\"context_window\":1000000"), "{raw_session}");

        shutdown_warm_acp();
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            match prev_bin {
                Some(v) => std::env::set_var("TASUKE_ANTIGRAVITY_BIN", v),
                None => std::env::remove_var("TASUKE_ANTIGRAVITY_BIN"),
            }
            match prev_disable {
                Some(v) => std::env::set_var("TASUKE_ACP_DISABLE_POOL", v),
                None => std::env::remove_var("TASUKE_ACP_DISABLE_POOL"),
            }
        }
        let _ = fs::remove_dir_all(&root);
    }
}

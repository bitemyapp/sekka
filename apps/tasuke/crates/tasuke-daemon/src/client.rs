//! Synchronous client for `tasuke-daemon`: this machine's over its Unix
//! socket, or another machine's across the tailnet ([`DaemonClient::machine`]).

use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tasuke_agent::{CallId, CaptureTarget, Decision, PreflightInfo, SessionId};

use crate::protocol::{
    DaemonEvent, DaemonStatus, MAX_LINE_BYTES, RemoteToolResult, Request, Response, ResponseData, SessionSummary,
    TranscriptEntry, TurnOverrides, TurnSource, WireRequest,
};
use crate::server::default_socket_path;
use crate::stream::Stream;

/// Typed client for talking to a running `tasuke-daemon`.
#[derive(Clone, Debug)]
pub struct DaemonClient {
    socket: PathBuf,
    /// Another machine's daemon (`host:port`) instead of this one's socket.
    machine: Option<String>,
    timeout: Duration,
}

impl DaemonClient {
    pub fn new(socket: impl Into<PathBuf>) -> DaemonClient {
        DaemonClient { socket: socket.into(), machine: None, timeout: Duration::from_secs(30) }
    }

    pub fn default_user() -> DaemonClient {
        DaemonClient::new(default_socket_path())
    }

    /// The daemon on another machine across the tailnet: a MagicDNS name or
    /// address, with `:port` when it isn't [`crate::remote::DEFAULT_PORT`].
    pub fn machine(host: &str) -> DaemonClient {
        let host = host.trim();
        let has_port = host.rsplit_once(':').is_some_and(|(h, p)| {
            p.parse::<u16>().is_ok() && (!h.contains(':') || (h.starts_with('[') && h.ends_with(']')))
        });
        let addr = if has_port {
            host.to_owned()
        } else if host.contains(':') {
            format!("[{host}]:{}", crate::remote::DEFAULT_PORT)
        } else {
            format!("{host}:{}", crate::remote::DEFAULT_PORT)
        };
        DaemonClient { socket: PathBuf::new(), machine: Some(addr), timeout: Duration::from_secs(30) }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> DaemonClient {
        self.timeout = timeout;
        self
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The other machine this client talks to (`host:port`), if it isn't this one.
    pub fn machine_addr(&self) -> Option<&str> {
        self.machine.as_deref()
    }

    fn connect(&self) -> io::Result<Stream> {
        let Some(addr) = &self.machine else { return Ok(Stream::Unix(UnixStream::connect(&self.socket)?)) };
        let mut last = io::Error::new(io::ErrorKind::NotFound, format!("{addr} has no address"));
        for a in addr.to_socket_addrs()? {
            match TcpStream::connect_timeout(&a, self.timeout.min(Duration::from_secs(10))) {
                Ok(s) => {
                    let _ = s.set_nodelay(true);
                    return Ok(Stream::Tcp(s));
                }
                Err(e) => {
                    let via = if *addr == a.to_string() { String::new() } else { format!(" ({a})") };
                    last = io::Error::new(e.kind(), format!("connecting to {addr}{via}: {e}"));
                }
            }
        }
        Err(last)
    }

    pub fn exchange(&self, req: Request) -> io::Result<ResponseData> {
        let mut stream = self.connect()?;
        let _ = stream.set_read_timeout(Some(self.timeout));
        let _ = stream.set_write_timeout(Some(self.timeout));
        write_json_line(&mut stream, &WireRequest::new(req))?;
        let mut reader = BufReader::new(stream);
        let resp: Response = read_json_line(&mut reader)?;
        if !resp.ok {
            return Err(io::Error::other(resp.error.unwrap_or_else(|| "daemon rejected request".into())));
        }
        resp.data.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "daemon sent empty response"))
    }

    pub fn ping(&self) -> io::Result<(u32, u32)> {
        match self.exchange(Request::Ping)? {
            ResponseData::Pong { pid, version } => Ok((pid, version)),
            other => Err(unexpected("pong", other)),
        }
    }

    pub fn status(&self) -> io::Result<DaemonStatus> {
        match self.exchange(Request::Status)? {
            ResponseData::Status(s) => Ok(s),
            other => Err(unexpected("status", other)),
        }
    }

    pub fn list_sessions(&self) -> io::Result<Vec<SessionSummary>> {
        match self.exchange(Request::ListSessions)? {
            ResponseData::Sessions { sessions } => Ok(sessions),
            other => Err(unexpected("sessions", other)),
        }
    }

    pub fn create_session(&self) -> io::Result<SessionId> {
        match self.exchange(Request::CreateSession)? {
            ResponseData::SessionCreated { session_id } => Ok(session_id),
            other => Err(unexpected("session_created", other)),
        }
    }

    pub fn get_transcript(&self, session_id: SessionId) -> io::Result<Vec<TranscriptEntry>> {
        match self.exchange(Request::GetTranscript { session_id })? {
            ResponseData::Transcript { entries, .. } => Ok(entries),
            other => Err(unexpected("transcript", other)),
        }
    }

    pub fn preflight_vision(
        &self,
        target: CaptureTarget,
        session_id: Option<SessionId>,
    ) -> io::Result<PreflightInfo> {
        match self.exchange(Request::PreflightVision { target, session_id })? {
            ResponseData::VisionCaptured(info) => Ok(info),
            other => Err(unexpected("vision_captured", other)),
        }
    }

    pub fn start_turn(
        &self,
        session_id: Option<SessionId>,
        text: impl Into<String>,
        source: TurnSource,
        overrides: TurnOverrides,
        preflight_frame_id: Option<u64>,
    ) -> io::Result<(SessionId, u64)> {
        match self.exchange(Request::StartTurn {
            session_id,
            text: text.into(),
            source,
            overrides,
            preflight_frame_id,
        })? {
            ResponseData::TurnStarted { session_id, turn_id } => Ok((session_id, turn_id)),
            other => Err(unexpected("turn_started", other)),
        }
    }

    pub fn decide(&self, session_id: SessionId, call_id: CallId, decision: Decision) -> io::Result<()> {
        match self.exchange(Request::Decide { session_id, call_id, decision })? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn set_turn_mode(
        &self,
        session_id: SessionId,
        act: bool,
        permission_mode: tasuke_models::PermissionMode,
    ) -> io::Result<()> {
        match self.exchange(Request::SetTurnMode { session_id, act, permission_mode })? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn cancel(&self, session_id: SessionId) -> io::Result<()> {
        match self.exchange(Request::Cancel { session_id })? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn voice_start(&self) -> io::Result<()> {
        match self.exchange(Request::VoiceStart)? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn voice_stop(&self) -> io::Result<()> {
        match self.exchange(Request::VoiceStop)? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn voice_toggle(&self) -> io::Result<()> {
        match self.exchange(Request::VoiceToggle)? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn voice_interrupt(&self) -> io::Result<()> {
        match self.exchange(Request::VoiceInterrupt)? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn voice_speak(&self, text: impl Into<String>) -> io::Result<()> {
        match self.exchange(Request::VoiceSpeak { text: text.into() })? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn voice_chime(&self, kind: crate::chime::ChimeKind) -> io::Result<()> {
        match self.exchange(Request::VoiceChime { kind })? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn set_voice_session(&self, session_id: Option<SessionId>) -> io::Result<()> {
        match self.exchange(Request::SetVoiceSession { session_id })? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn set_session_project(&self, session_id: SessionId, project_id: Option<String>) -> io::Result<()> {
        match self.exchange(Request::SetSessionProject { session_id, project_id })? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn reload_config(&self) -> io::Result<()> {
        match self.exchange(Request::ReloadConfig)? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn notify(
        &self,
        source: impl Into<String>,
        level: tasuke_agent::Level,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> io::Result<()> {
        match self.exchange(Request::Notify {
            source: source.into(),
            level,
            title: title.into(),
            body: body.into(),
        })? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    pub fn shutdown(&self) -> io::Result<()> {
        match self.exchange(Request::Shutdown)? {
            ResponseData::Accepted => Ok(()),
            other => Err(unexpected("accepted", other)),
        }
    }

    /// Query historical token usage and API-equivalent cost rollups from this daemon.
    pub fn get_usage(&self, range: tasuke_models::UsageRange) -> io::Result<tasuke_models::UsageReport> {
        match self.exchange(Request::GetUsage { range })? {
            ResponseData::Usage(report) => Ok(report),
            other => Err(unexpected("usage", other)),
        }
    }

    /// Fetch stored provider rate limits from this daemon, optionally triggering
    /// official on-demand CLI quota probes (`agy usage --json`, `codex app-server`).
    pub fn get_limits(
        &self,
        refresh: bool,
    ) -> io::Result<(tasuke_models::RateLimitStore, Vec<tasuke_models::ProviderProbeOutcome>)> {
        let client = if refresh {
            self.clone().with_timeout(self.timeout.max(Duration::from_secs(25)))
        } else {
            self.clone()
        };
        match client.exchange(Request::GetLimits { refresh })? {
            ResponseData::Limits { store, outcomes } => Ok((store, outcomes)),
            other => Err(unexpected("limits", other)),
        }
    }

    /// Fetch live performance and hardware-life telemetry from this daemon.
    pub fn get_telemetry(&self, refresh: bool) -> io::Result<tasuke_models::MachineTelemetry> {
        let client = self.clone().with_timeout(self.timeout.max(Duration::from_secs(6)));
        match client.exchange(Request::GetTelemetry { refresh })? {
            ResponseData::Telemetry(telemetry) => Ok(telemetry),
            other => Err(unexpected("telemetry", other)),
        }
    }

    /// Execute one sandboxed remote tool call on this daemon without starting a turn.
    pub fn run_tool(
        &self,
        name: impl Into<String>,
        arguments: serde_json::Value,
        act: Option<bool>,
        permission_mode: Option<tasuke_models::PermissionMode>,
        project: Option<String>,
    ) -> io::Result<RemoteToolResult> {
        let timeout_secs = arguments
            .get("timeout")
            .and_then(|v| v.as_u64())
            .unwrap_or(60)
            .min(300)
            + 15;
        let client = self
            .clone()
            .with_timeout(self.timeout.max(Duration::from_secs(timeout_secs)));
        match client.exchange(Request::RunTool {
            name: name.into(),
            arguments,
            act,
            permission_mode,
            project,
        })? {
            ResponseData::ToolResult(result) => Ok(result),
            other => Err(unexpected("tool_result", other)),
        }
    }

    /// Answer a pending remote tool approval card on this daemon.
    pub fn approve_tool(&self, approval_id: impl Into<String>, decision: Decision) -> io::Result<RemoteToolResult> {
        let client = self.clone().with_timeout(self.timeout.max(Duration::from_secs(315)));
        match client.exchange(Request::ApproveTool {
            approval_id: approval_id.into(),
            decision,
        })? {
            ResponseData::ToolResult(result) => Ok(result),
            other => Err(unexpected("tool_result", other)),
        }
    }

    /// Open a persistent event stream from the daemon (optionally filtered to one session).
    pub fn subscribe(&self, session_id: Option<SessionId>) -> io::Result<EventSubscription> {
        let mut stream = self.connect()?;
        let _ = stream.set_write_timeout(Some(self.timeout));
        let _ = stream.set_read_timeout(Some(self.timeout));
        write_json_line(&mut stream, &WireRequest::new(Request::Subscribe { session_id }))?;
        let mut reader = BufReader::new(stream);
        let resp: Response = read_json_line(&mut reader)?;
        if !resp.ok {
            return Err(io::Error::other(resp.error.unwrap_or_else(|| "subscribe rejected".into())));
        }
        // Clear read timeout once subscribed so long idle waits don't fail.
        let _ = reader.get_ref().set_read_timeout(None);
        Ok(EventSubscription { reader, pending: String::new() })
    }
}

/// Live push stream of [`DaemonEvent`]s from `tasuke-daemon`.
pub struct EventSubscription {
    reader: BufReader<Stream>,
    pending: String,
}

impl EventSubscription {
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.reader.get_ref().set_read_timeout(timeout)
    }

    pub fn next_event(&mut self) -> io::Result<Option<DaemonEvent>> {
        loop {
            let n = match self.reader.read_line(&mut self.pending) {
                Ok(n) => n,
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    // Preserve any partial bytes already buffered in `self.pending`.
                    return Err(e);
                }
                Err(e) => {
                    self.pending.clear();
                    return Err(e);
                }
            };
            if n == 0 {
                if self.pending.trim().is_empty() {
                    self.pending.clear();
                    return Ok(None);
                }
                let raw = std::mem::take(&mut self.pending);
                let ev: DaemonEvent =
                    serde_json::from_str(raw.trim()).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                return Ok(Some(ev));
            }
            if self.pending.len() > MAX_LINE_BYTES {
                self.pending.clear();
                return Err(io::Error::new(io::ErrorKind::InvalidData, "event line exceeds limit"));
            }
            if self.pending.ends_with('\n') {
                let raw = std::mem::take(&mut self.pending);
                let ev: DaemonEvent =
                    serde_json::from_str(raw.trim()).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                return Ok(Some(ev));
            }
        }
    }
}

impl Iterator for EventSubscription {
    type Item = io::Result<DaemonEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.next_event() {
            Ok(Some(ev)) => Some(Ok(ev)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }
}

pub(crate) fn write_json_line<W: Write, T: serde::Serialize>(w: &mut W, value: &T) -> io::Result<()> {
    let mut s = serde_json::to_string(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    s.push('\n');
    w.write_all(s.as_bytes())?;
    w.flush()
}

pub(crate) fn read_json_line<R: BufRead, T: serde::de::DeserializeOwned>(r: &mut R) -> io::Result<T> {
    use std::io::Read as _;
    let mut buf = Vec::new();
    let n = r.take((MAX_LINE_BYTES + 1) as u64).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed"));
    }
    if buf.len() > MAX_LINE_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message exceeds limit"));
    }
    serde_json::from_slice(&buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn unexpected(expected: &str, got: ResponseData) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("expected {expected}, got {got:?}"))
}

/// Convert raw Unix-socket connection failures into a plain user-facing message.
pub fn format_daemon_error(err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            "Tasuke's background service isn't running — start it with `tasuke daemon start`.".into()
        }
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
            "Timed out waiting for tasuke-daemon — the service may be busy or loading a model.".into()
        }
        _ => err.to_string(),
    }
}

/// Find the installed systemd user unit for Tasuke's background daemon, if any.
fn systemd_unit() -> Option<&'static str> {
    for unit in ["tasuke-agent.service", "tasuke-daemon.service"] {
        let ok = std::process::Command::new("systemctl")
            .args(["--user", "cat", unit])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return Some(unit);
        }
    }
    None
}

/// Start Tasuke's background service, preferring systemd (`tasuke-agent.service`
/// or `tasuke-daemon.service`) so it inherits the managed session environment,
/// and falling back to spawning `tasuke-daemon` only when no unit is installed.
pub fn start_daemon_service() -> Result<String, String> {
    let client = DaemonClient::default_user().with_timeout(Duration::from_millis(500));
    if client.ping().is_ok() {
        return Ok("Background service is already running.".into());
    }
    if let Some(unit) = systemd_unit() {
        let out = std::process::Command::new("systemctl")
            .args(["--user", "start", unit])
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("Could not start {unit}: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(if err.is_empty() {
                format!("systemctl --user start {unit} failed")
            } else {
                format!("Could not start {unit}: {err}")
            });
        }
    } else {
        std::process::Command::new("tasuke-daemon")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not start tasuke-daemon (is `tasuke` installed on PATH?): {e}"))?;
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    while std::time::Instant::now() < deadline {
        if client.ping().is_ok() {
            return Ok("Started Tasuke background service.".into());
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    Err("Tasuke background service started, but its socket did not become ready in time.".into())
}

/// Stop Tasuke's background service (via systemd if managed, else via IPC shutdown).
pub fn stop_daemon_service() -> Result<String, String> {
    if let Some(unit) = systemd_unit() {
        let active = std::process::Command::new("systemctl")
            .args(["--user", "is-active", "--quiet", unit])
            .stdin(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if active {
            let out = std::process::Command::new("systemctl")
                .args(["--user", "stop", unit])
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|e| format!("Could not stop {unit}: {e}"))?;
            if out.status.success() {
                return Ok("Stopped Tasuke background service.".into());
            }
        }
    }
    DaemonClient::default_user()
        .with_timeout(Duration::from_secs(2))
        .shutdown()
        .map_err(|e| format_daemon_error(&e))?;
    Ok("Stopped Tasuke background service.".into())
}

/// Restart Tasuke's background service cleanly.
pub fn restart_daemon_service() -> Result<String, String> {
    if let Some(unit) = systemd_unit() {
        let out = std::process::Command::new("systemctl")
            .args(["--user", "restart", unit])
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("Could not restart {unit}: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(if err.is_empty() {
                format!("systemctl --user restart {unit} failed")
            } else {
                format!("Could not restart {unit}: {err}")
            });
        }
        let client = DaemonClient::default_user().with_timeout(Duration::from_millis(500));
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        while std::time::Instant::now() < deadline {
            if client.ping().is_ok() {
                return Ok("Restarted Tasuke background service.".into());
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        return Err("Tasuke background service restarted, but its socket did not become ready in time.".into());
    }
    let _ = stop_daemon_service();
    std::thread::sleep(Duration::from_millis(150));
    start_daemon_service().map(|_| "Restarted Tasuke background service.".into())
}

/// Shared runtime path for the single-instance Jarvis HUD PID/lock file, used
/// identically by `aizome-tasuke --hud`, the Tasuke GUI, and `tasuke hud`.
pub fn hud_pid_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("tasuke")
        .join("hud.pid")
}

/// Exclusive advisory lock ensuring only one `--hud` overlay runs per user.
///
/// Intentionally keeps the lockfile inode in place on drop so rapid close/open
/// cycles never unlink a newly launched HUD's lockfile; liveness is determined
/// strictly by the kernel `flock`.
pub struct HudInstanceLock {
    _file: std::fs::File,
}

/// Acquire the single-instance HUD lock and record our PID. Returns `None` if
/// another `aizome-tasuke --hud` instance already holds the lock.
pub fn acquire_hud_lock() -> Option<HudInstanceLock> {
    use std::io::Write as _;
    use std::os::unix::io::AsRawFd as _;

    let path = hud_pid_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut file = std::fs::OpenOptions::new().create(true).read(true).write(true).open(&path).ok()?;
    // SAFETY: `file.as_raw_fd()` is an open descriptor owned by `file`.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        return None;
    }
    let _ = file.set_len(0);
    let _ = write!(file, "{}", std::process::id());
    let _ = file.flush();
    Some(HudInstanceLock { _file: file })
}

/// Return the PID of a live single-instance HUD process, verified via `flock`
/// so a stale PID file after a crash can never match an unrelated reused PID.
pub fn running_hud_pid() -> Option<u32> {
    use std::os::unix::io::AsRawFd as _;

    let path = hud_pid_path();
    let file = std::fs::OpenOptions::new().read(true).write(true).open(&path).ok()?;
    // SAFETY: `file.as_raw_fd()` is valid for the duration of this call.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        // Stale lockfile — unlock immediately and report not running.
        unsafe {
            libc::flock(file.as_raw_fd(), libc::LOCK_UN);
        }
        return None;
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    raw.trim().parse::<u32>().ok().filter(|&pid| pid > 1)
}

/// Stop the live flock-verified Jarvis HUD process with `SIGTERM` and briefly
/// wait for it to release its advisory lock.
pub fn stop_running_hud() -> bool {
    let Some(pid) = running_hud_pid() else {
        return false;
    };
    // SAFETY: `pid` holds our own user's `hud.pid` flock right now.
    let ok = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) == 0 };
    if ok {
        let deadline = std::time::Instant::now() + Duration::from_millis(250);
        while std::time::Instant::now() < deadline {
            if running_hud_pid().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    ok
}

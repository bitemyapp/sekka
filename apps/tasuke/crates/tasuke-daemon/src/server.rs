//! Unix-socket server for `tasuke-daemon`: manages sessions, concurrent turns,
//! shared preflight vision capture, approvals, cancellations, and multi-client
//! event streaming. With `[remote]` on, the same protocol is also served to the
//! person's other machines across the tailnet ([`crate::remote`]).

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufReader};
use std::net::{SocketAddr, TcpListener};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tasuke_agent::{
    Agent, Approval, DataDir, Decision, Event, Level, Options, Session, SessionId, ToolCall, ToolOutput, ToolStatus,
    TurnControl, VisionBuffer, VisionPolicy, vision::DEFAULT_PREFLIGHT_MAX_AGE,
};
use tasuke_models::{Catalog, Config as ModelsConfig, Hardware, ModelId, Paths};

use crate::chime::{self, ChimeKind};
use crate::client::{DaemonClient, read_json_line, write_json_line};
use crate::protocol::{
    DaemonEvent, DaemonStatus, NodeCapabilities, PROTOCOL_VERSION, RemoteToolResult, Request, Response, ResponseData,
    SessionSummary, TranscriptEntry, TurnOverrides, TurnSource, WireRequest,
};
use crate::remote::{self, Gate, Origin, RemoteListen, RemoteSettings};
use crate::stream::Stream;
use crate::tts::{SentenceChunker, SpeechPlayer};
use crate::voice::{KoeClient, VoiceConfig, VoiceState, spawn_wake_monitor};

/// Default user socket path: `$XDG_RUNTIME_DIR/tasuke/agent.sock`.
pub fn default_socket_path() -> PathBuf {
    Paths::from_env().daemon_socket()
}

/// Configuration for running `tasuke-daemon`.
#[derive(Clone, Debug)]
pub struct DaemonConfig {
    pub socket: PathBuf,
    pub paths: Paths,
    pub data_dir: DataDir,
    /// Optional base options (used by tests to inject a mock server or `aizomectl`).
    pub default_options: Option<Options>,
    /// Optional voice/TTS config override (defaults to `[voice]` in `config.toml`).
    pub voice: Option<VoiceConfig>,
    /// Whether to spawn the background PipeWire wake-word listener when configured.
    pub enable_voice_monitor: bool,
    /// Also serve the person's other machines (`[remote]`); `None` keeps the
    /// daemon on its local socket only.
    pub remote: Option<RemoteListen>,
}

impl DaemonConfig {
    pub fn user() -> DaemonConfig {
        let paths = Paths::from_env();
        let voice = VoiceConfig::load(&paths);
        let remote = RemoteListen::from_settings(RemoteSettings::load(&paths));
        DaemonConfig {
            socket: paths.daemon_socket(),
            paths,
            data_dir: DataDir::user(),
            default_options: None,
            voice: Some(voice),
            enable_voice_monitor: true,
            remote,
        }
    }
}

struct ActiveTurn {
    turn_id: u64,
    control: TurnControl,
    source: TurnSource,
    /// Pending approval `Event::ToolCall`, replayed to late-subscribing GUIs
    /// (e.g., when a user opens Tasuke after seeing "Needs approval" on the HUD).
    pending_approval: Option<Event>,
}

const PENDING_TOOL_TTL: Duration = Duration::from_secs(300);
const MAX_PENDING_TOOLS: usize = 64;

struct PendingRemoteTool {
    call: ToolCall,
    options: Options,
    owner_key: Option<(String, String)>,
    created_at: Instant,
}

struct ActiveVoiceCapture {
    token: String,
    cancel: Arc<AtomicBool>,
    chime_stopped: Arc<AtomicBool>,
    preflight_frame: Arc<Mutex<Option<u64>>>,
    is_wake: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WakeMonitorKey {
    audio_target: Option<String>,
    koe_socket: PathBuf,
    speech_threshold_bits: u32,
    silence_ms: u32,
    max_seconds: u64,
}

impl WakeMonitorKey {
    fn from_cfg(cfg: &VoiceConfig) -> WakeMonitorKey {
        WakeMonitorKey {
            audio_target: cfg.audio_target.clone(),
            koe_socket: cfg.resolved_koe_socket(),
            speech_threshold_bits: cfg.speech_threshold.to_bits(),
            silence_ms: (cfg.silence_seconds * 1000.0).round() as u32,
            max_seconds: cfg.max_seconds,
        }
    }
}

struct WakeMonitorHandle {
    stop: Arc<AtomicBool>,
    healthy: Arc<AtomicBool>,
    key: WakeMonitorKey,
}

struct Subscriber {
    filter: Option<SessionId>,
    tx: Sender<DaemonEvent>,
}

struct Inner {
    config: DaemonConfig,
    voice_cfg: Mutex<VoiceConfig>,
    vision: Arc<VisionBuffer>,
    speech: OnceLock<Arc<SpeechPlayer>>,
    shutdown: Arc<AtomicBool>,
    next_turn_id: AtomicU64,
    next_voice_token: AtomicU64,
    voice_turn_seq: AtomicU64,
    state: Mutex<DaemonState>,
    /// Where the daemon listens across the tailnet, once it does.
    remote_addrs: Mutex<Vec<SocketAddr>>,
    /// Active remote listener thread + stop flag, for dynamic `[remote] enabled` reloads.
    remote_task: Mutex<Option<RemoteTask>>,
    /// Where the Gate-protected shared-model HTTP proxy listens across the tailnet.
    model_proxy_addrs: Mutex<Vec<SocketAddr>>,
    /// Cached remote Gate once `remote_loop` binds, for dynamic `share_models` reloads.
    remote_gate: Mutex<Option<Arc<Gate>>>,
    /// Stop flag for the currently running model proxy accept loop, if any.
    model_proxy_stop: Mutex<Option<Arc<AtomicBool>>>,
    /// Upstream `llama-server` address override (tests); `None` uses `127.0.0.1:<server.port>`.
    models_upstream: Mutex<Option<SocketAddr>>,
    /// Cached concise hardware summary for `DaemonStatus.capabilities`.
    hardware_summary: OnceLock<Option<String>>,
    /// Cached live performance and hardware-life telemetry collector.
    telemetry: crate::telemetry::TelemetryCollector,
}

struct RemoteTask {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

#[derive(Default)]
struct DaemonState {
    active_turns: HashMap<SessionId, ActiveTurn>,
    subscribers: Vec<Subscriber>,
    /// The continuous Jarvis/voice session reused when voice turns omit `session_id`.
    voice_session: Option<SessionId>,
    /// True when the user explicitly pinned `voice_session` via `SetVoiceSession`.
    voice_session_pinned: bool,
    voice_state: VoiceState,
    /// Last non-empty detail while `voice_state == AwaitingApproval`, replayed
    /// to late-connecting HUD/GUI subscribers.
    voice_state_detail: Option<String>,
    last_tts_error: Option<String>,
    active_voice_capture: Option<ActiveVoiceCapture>,
    wake_monitor: Option<WakeMonitorHandle>,
    pending_tools: HashMap<String, PendingRemoteTool>,
}

impl Inner {
    fn voice_cfg(&self) -> VoiceConfig {
        self.voice_cfg.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn reload_voice_config(self: &Arc<Self>) {
        let next = VoiceConfig::load(&self.config.paths);
        *self.voice_cfg.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
        self.state.lock().unwrap_or_else(|e| e.into_inner()).last_tts_error = None;
        if let Some(p) = self.speech() {
            p.reconfigure(next.tts);
        }
        sync_wake_monitor(self);
        self.reload_remote_listener();
        self.reload_model_proxy();
    }

    fn reload_remote_listener(self: &Arc<Self>) {
        // Tests with synthetic bind addresses own their remote listener lifecycle.
        if self.config.remote.as_ref().is_some_and(|r| r.bind.is_some()) {
            return;
        }
        let settings = RemoteSettings::load(&self.config.paths);
        let running = self.remote_task.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if settings.enabled && !running {
            if let Some(remote) = RemoteListen::from_settings(settings) {
                let stop = Arc::new(AtomicBool::new(false));
                let loop_inner = self.clone();
                let loop_stop = stop.clone();
                match thread::Builder::new()
                    .name("tasuke-remote".into())
                    .spawn(move || remote_loop(remote, loop_inner, loop_stop))
                {
                    Ok(handle) => {
                        *self.remote_task.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(RemoteTask { stop, thread: Some(handle) });
                    }
                    Err(e) => log::warn!("tasuke-daemon: failed to spawn remote listener on reload: {e}"),
                }
            }
        } else if !settings.enabled && running {
            let task = self.remote_task.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(mut t) = task {
                t.stop.store(true, Ordering::SeqCst);
                if let Some(handle) = t.thread.take() {
                    let _ = handle.join();
                }
            }
        }
    }

    fn reload_model_proxy(self: &Arc<Self>) {
        let gate = self.remote_gate.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(gate) = gate else {
            return;
        };
        let settings = RemoteSettings::load(&self.config.paths);
        let running = self.model_proxy_stop.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if settings.share_models && !running {
            let upstream = *self.models_upstream.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = start_model_proxy(self, &gate, &settings, None, upstream) {
                log::warn!("tasuke-daemon: failed to start shared model proxy on reload: {e}");
            }
        } else if !settings.share_models && running {
            stop_model_proxy(self);
        }
    }

    fn shared_models_snapshot(&self, cfg: &ModelsConfig) -> (Option<u16>, Vec<tasuke_models::SharedModelInfo>) {
        let addrs = self.model_proxy_addrs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(first) = addrs.first() else {
            return (None, Vec::new());
        };
        let port = first.port();
        let upstream = self
            .models_upstream
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], cfg.server.port.0)));
        let api_key = fs::read_to_string(self.config.paths.api_key_file()).ok();
        let served = crate::model_proxy::probe_upstream_models(upstream, api_key.as_deref());
        let loaded_ids: std::collections::HashSet<&str> = served
            .iter()
            .filter(|m| m.status == tasuke_models::ModelStatus::Loaded)
            .map(|m| m.id.as_str())
            .collect();

        let catalog = Catalog::load_default();
        let store = tasuke_models::Store::from_paths(&self.config.paths);
        let mut out: Vec<tasuke_models::SharedModelInfo> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

        for entry in &catalog.models {
            if store.complete(entry) {
                let id = entry.id.0.clone();
                let loaded = loaded_ids.contains(id.as_str());
                seen.insert(id.clone());
                out.push(tasuke_models::SharedModelInfo {
                    id,
                    name: entry.name.clone(),
                    context: Some(u64::from(entry.context.default.0)),
                    vision: entry.vision.is_some(),
                    loaded,
                });
            }
        }
        if let Ok(entries) = fs::read_dir(store.root()) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("gguf")
                    && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
                    && seen.insert(stem.to_owned())
                {
                    let loaded = loaded_ids.contains(stem);
                    out.push(tasuke_models::SharedModelInfo {
                        id: stem.to_owned(),
                        name: stem.to_owned(),
                        context: None,
                        vision: false,
                        loaded,
                    });
                }
            }
        }
        // Include models reported live by the upstream router even if they aren't
        // stored in the default catalog/models directory (e.g. custom presets or tests).
        for m in served {
            if seen.insert(m.id.clone()) {
                let entry = catalog.get(&ModelId::new(&m.id));
                out.push(tasuke_models::SharedModelInfo {
                    id: m.id.clone(),
                    name: entry.map(|e| e.name.clone()).unwrap_or_else(|| m.id.clone()),
                    context: entry.map(|e| u64::from(e.context.default.0)),
                    vision: entry.is_some_and(|e| e.vision.is_some()),
                    loaded: m.status == tasuke_models::ModelStatus::Loaded,
                });
            }
        }
        out.sort_by(|a, b| b.loaded.cmp(&a.loaded).then_with(|| a.id.cmp(&b.id)));
        (Some(port), out)
    }

    fn play_chime(&self, kind: ChimeKind) {
        let cfg = self.voice_cfg().chime;
        chime::play_async(&cfg, kind);
    }

    fn speech(&self) -> Option<&Arc<SpeechPlayer>> {
        self.speech.get()
    }

    fn hardware_summary(&self) -> Option<String> {
        self.hardware_summary
            .get_or_init(|| format_hardware_summary(&Hardware::detect()))
            .clone()
    }

    fn set_voice_state(&self, next: VoiceState, detail: Option<String>) {
        let changed = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if next == VoiceState::AwaitingApproval {
                if detail.is_some() {
                    st.voice_state_detail = detail.clone();
                }
            } else {
                st.voice_state_detail = None;
            }
            if st.voice_state != next || detail.is_some() {
                st.voice_state = next;
                true
            } else {
                false
            }
        };
        if changed {
            self.broadcast(DaemonEvent::VoiceStateChanged { state: next, detail });
        }
    }

    fn has_active_voice_turn(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.active_turns.values().any(|t| t.source == TurnSource::Voice)
    }

    fn cancel_voice_turn(&self) {
        self.voice_turn_seq.fetch_add(1, Ordering::SeqCst);
        let ctls: Vec<TurnControl> = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_turns
                .values()
                .filter(|t| t.source == TurnSource::Voice)
                .map(|t| t.control.clone())
                .collect()
        };
        for c in ctls {
            c.cancel();
        }
    }

    fn wait_for_voice_turn_clear(&self, max_wait: Duration) {
        let deadline = std::time::Instant::now() + max_wait;
        while std::time::Instant::now() < deadline {
            if !self.has_active_voice_turn() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn aizomectl(&self) -> Vec<String> {
        self.config
            .default_options
            .as_ref()
            .map(|o| o.aizomectl.clone())
            .unwrap_or_else(|| vec!["aizomectl".into()])
    }

    fn broadcast(&self, event: DaemonEvent) {
        let session_id = match &event {
            DaemonEvent::TurnPrompt { session_id, .. }
            | DaemonEvent::TurnEvent { session_id, .. }
            | DaemonEvent::SessionUpdated { session_id, .. }
            | DaemonEvent::SessionProjectChanged { session_id, .. } => Some(session_id),
            DaemonEvent::VisionCaptured { .. }
            | DaemonEvent::VoiceStateChanged { .. }
            | DaemonEvent::VoiceSessionChanged { .. }
            | DaemonEvent::WatcherAlert { .. } => None,
        };
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.subscribers.retain(|sub| {
            let matches = match (&sub.filter, session_id) {
                (Some(wanted), Some(actual)) => wanted == actual,
                (Some(_), None) => true,
                (None, _) => true,
            };
            if !matches {
                return true;
            }
            sub.tx.send(event.clone()).is_ok()
        });
    }

    fn cancel_all(&self) {
        let controls: Vec<TurnControl> = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active_turns.values().map(|t| t.control.clone()).collect()
        };
        for ctl in controls {
            ctl.cancel();
        }
    }

    fn resolve_options(&self, source: TurnSource, overrides: &TurnOverrides) -> Options {
        let mut o = match &self.config.default_options {
            Some(base) => base.clone(),
            None => {
                let mut o = Options::from_config();
                o.data_dir = self.config.data_dir.clone();
                if o.provider.is_none() && !o.model.is_empty() {
                    let catalog = Catalog::load_default();
                    if let Some(entry) = catalog.get(&ModelId::new(&o.model)) {
                        apply_catalog_entry(&mut o, entry);
                    }
                }
                o.fleet = Some(Arc::new(crate::fleet::DaemonFleetBridge::from_paths(&self.config.paths)));
                o
            }
        };

        // Voice turns default to concise TTS phrasing and read-only smart vision
        // (no mouse/keyboard input) unless the caller explicitly overrides them.
        if source == TurnSource::Voice {
            let vc = self.voice_cfg();
            o.tts_output = true;
            o.desktop_control = false;
            if let Some(cb) = vc.clipboard {
                o.clipboard = cb;
            }
            if o.vision {
                o.screen_vision = true;
            }
            if o.vision_policy == VisionPolicy::Off {
                o.vision_policy = VisionPolicy::Auto;
            }
        }

        if let Some(p) = overrides.provider {
            let model = overrides.model.as_deref().unwrap_or(&o.model).to_owned();
            o.use_cloud(p, &model);
            o.model_host = None;
        } else if overrides.base_url.is_none()
            && let Some(host) = overrides.model_host.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            o.model_host = Some(host.to_owned());
            o.provider = None;
            o.api_key = None;
            if let Some(m) = &overrides.model {
                o.model = m.clone();
            }
            if !o.model.is_empty() {
                let catalog = Catalog::load_default();
                if let Some(entry) = catalog.get(&ModelId::new(&o.model)) {
                    apply_catalog_entry(&mut o, entry);
                }
            }
        } else if let Some(m) = &overrides.model {
            o.model = m.clone();
            if o.provider.is_none() {
                let catalog = Catalog::load_default();
                if let Some(entry) = catalog.get(&ModelId::new(m)) {
                    apply_catalog_entry(&mut o, entry);
                }
            }
        }
        if let Some(url) = &overrides.base_url {
            o.base_url = url.clone();
            o.model_host = None;
        }
        if let Some(key) = &overrides.api_key {
            o.api_key = Some(key.clone());
        }
        if let Some(v) = overrides.vision {
            o.vision = v;
        }
        if let Some(effort) = overrides.thinking_effort {
            o.thinking_effort = Some(effort);
        }
        o.apply_thinking_effort(o.thinking_effort);
        if !overrides.attachments.is_empty() {
            o.attachments = overrides.attachments.clone();
        }
        if let Some(a) = overrides.act {
            o.act = a;
        }
        if let Some(mode) = overrides.permission_mode {
            o.set_permission_mode(mode);
        } else if let Some(auto) = overrides.auto_approve_commands {
            o.set_permission_mode(if auto {
                tasuke_models::PermissionMode::Auto
            } else {
                tasuke_models::PermissionMode::Manual
            });
        }
        if let Some(tools) = &overrides.tools {
            o.tools = tools.clone();
        }
        if let Some(dc) = overrides.desktop_control {
            o.desktop_control = dc;
        }
        if let Some(sv) = overrides.screen_vision {
            o.screen_vision = sv;
        }
        if let Some(cb) = overrides.clipboard {
            o.clipboard = cb;
        }
        if let Some(vp) = overrides.vision_policy {
            o.vision_policy = vp;
        }
        if let Some(mw) = overrides.vision_max_width {
            o.vision_max_width = mw.clamp(256, 2048);
        }
        if let Some(tts) = overrides.tts_output {
            o.tts_output = tts;
        }
        if let Some(proj) = &overrides.project {
            o.project = Some(proj.clone());
        }
        o.data_dir = self.config.data_dir.clone();
        o.vision_buffer = Some(self.vision.clone());
        o
    }
}

fn apply_catalog_entry(o: &mut Options, entry: &tasuke_models::Entry) {
    o.vision = entry.vision.is_some();
    if let Some(v) = entry.vision {
        o.coords = match v.coords {
            tasuke_models::Coords::Pixel => tasuke_agent::Coords::Pixel,
            tasuke_models::Coords::Norm1000 => tasuke_agent::Coords::Norm1000,
            tasuke_models::Coords::Norm1 => tasuke_agent::Coords::Norm1,
        };
    }
    o.keep_reasoning |= entry.keep_reasoning;
    for (k, v) in &entry.sampling {
        if let Ok(j) = serde_json::to_value(v) {
            o.request_params.entry(k.clone()).or_insert(j);
        }
    }
    if !entry.template_kwargs.is_empty()
        && !o.request_params.contains_key("chat_template_kwargs")
        && let Ok(v) = serde_json::to_value(&entry.template_kwargs)
    {
        o.request_params.insert("chat_template_kwargs".into(), v);
    }
    o.apply_thinking_effort(o.thinking_effort);
}

struct SocketGuard {
    path: PathBuf,
}

impl SocketGuard {
    fn bind(path: &Path) -> io::Result<(SocketGuard, UnixListener)> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
        if path.exists() {
            // Refuse to overwrite a socket belonging to a live daemon.
            if DaemonClient::new(path).with_timeout(Duration::from_millis(500)).ping().is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("tasuke-daemon is already running on {}", path.display()),
                ));
            }
            let _ = fs::remove_file(path);
        }
        let listener = UnixListener::bind(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok((SocketGuard { path: path.to_owned() }, listener))
    }
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// A running `tasuke-daemon` instance (in-process for tests or foreground binary).
pub struct DaemonHandle {
    inner: Arc<Inner>,
    thread: Option<JoinHandle<()>>,
}

impl DaemonHandle {
    /// Start serving on `config.socket` on a background thread.
    pub fn start(config: DaemonConfig) -> io::Result<DaemonHandle> {
        let (guard, listener) = SocketGuard::bind(&config.socket)?;
        let voice_cfg = config.voice.clone().unwrap_or_else(|| VoiceConfig::load(&config.paths));
        let inner = Arc::new(Inner {
            config,
            voice_cfg: Mutex::new(voice_cfg.clone()),
            vision: Arc::new(VisionBuffer::new()),
            speech: OnceLock::new(),
            shutdown: Arc::new(AtomicBool::new(false)),
            next_turn_id: AtomicU64::new(0),
            next_voice_token: AtomicU64::new(0),
            voice_turn_seq: AtomicU64::new(0),
            state: Mutex::new(DaemonState::default()),
            remote_addrs: Mutex::new(Vec::new()),
            remote_task: Mutex::new(None),
            model_proxy_addrs: Mutex::new(Vec::new()),
            remote_gate: Mutex::new(None),
            model_proxy_stop: Mutex::new(None),
            models_upstream: Mutex::new(None),
            hardware_summary: OnceLock::new(),
            telemetry: crate::telemetry::TelemetryCollector::new(),
        });

        let weak = Arc::downgrade(&inner);
        let err_weak = Arc::downgrade(&inner);
        let player = Arc::new(SpeechPlayer::start_with_callbacks(
            voice_cfg.tts.clone(),
            inner.config.paths.clone(),
            Some(Arc::new(move |speaking| {
                if let Some(strong) = weak.upgrade() {
                    let (cur_state, busy_capture, busy_voice_turn) = {
                        let st = strong.state.lock().unwrap_or_else(|e| e.into_inner());
                        (
                            st.voice_state,
                            st.active_voice_capture.is_some(),
                            st.active_turns.values().any(|t| t.source == TurnSource::Voice),
                        )
                    };
                    // Never clobber an active approval wait with Speaking/Idle when
                    // speaking the "I need your approval in Tasuke" prompt.
                    if cur_state == VoiceState::AwaitingApproval {
                        return;
                    }
                    if speaking {
                        strong.set_voice_state(VoiceState::Speaking, None);
                    } else if busy_capture {
                        strong.set_voice_state(VoiceState::Listening, None);
                    } else if busy_voice_turn {
                        strong.set_voice_state(VoiceState::Thinking, None);
                    } else {
                        strong.set_voice_state(VoiceState::Idle, None);
                    }
                }
            })),
            Some(Arc::new(move |err| {
                if let Some(strong) = err_weak.upgrade() {
                    let state = {
                        let mut st = strong.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.last_tts_error = err.clone();
                        st.voice_state
                    };
                    if let Some(msg) = err {
                        strong.broadcast(DaemonEvent::VoiceStateChanged { state, detail: Some(msg) });
                    }
                }
            })),
        ));
        let _ = inner.speech.set(player);

        sync_wake_monitor(&inner);

        if let Some(remote) = inner.config.remote.clone() {
            let stop = Arc::new(AtomicBool::new(false));
            let remote_inner = inner.clone();
            let loop_stop = stop.clone();
            let handle = thread::Builder::new()
                .name("tasuke-remote".into())
                .spawn(move || remote_loop(remote, remote_inner, loop_stop))?;
            *inner.remote_task.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(RemoteTask { stop, thread: Some(handle) });
        }

        let loop_inner = inner.clone();
        let thread = thread::Builder::new().name("tasuke-daemon".into()).spawn(move || {
            let _guard = guard;
            accept_loop(listener, loop_inner);
        })?;
        Ok(DaemonHandle { inner, thread: Some(thread) })
    }

    pub fn socket(&self) -> &Path {
        &self.inner.config.socket
    }

    /// The tailnet addresses the daemon listens on; empty until it does (or with `[remote]` off).
    pub fn remote_addrs(&self) -> Vec<SocketAddr> {
        self.inner.remote_addrs.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The tailnet addresses the Gate-protected shared-model HTTP proxy listens on.
    pub fn model_proxy_addrs(&self) -> Vec<SocketAddr> {
        self.inner.model_proxy_addrs.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn vision_buffer(&self) -> Arc<VisionBuffer> {
        self.inner.vision.clone()
    }

    pub fn client(&self) -> DaemonClient {
        DaemonClient::new(&self.inner.config.socket)
    }

    /// Broadcast a proactive watcher alert to all connected subscribers.
    pub fn emit_watcher_alert(
        &self,
        source: impl Into<String>,
        level: Level,
        title: impl Into<String>,
        body: impl Into<String>,
    ) {
        self.inner.broadcast(DaemonEvent::WatcherAlert {
            source: source.into(),
            level,
            title: title.into(),
            body: body.into(),
        });
    }

    pub fn is_running(&self) -> bool {
        !self.inner.shutdown.load(Ordering::SeqCst)
    }

    pub fn stop(&self) {
        self.inner.shutdown.store(true, Ordering::SeqCst);
        if let Some(t) = self.inner.remote_task.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            t.stop.store(true, Ordering::SeqCst);
        }
        if let Some(m) = self.inner.state.lock().unwrap_or_else(|e| e.into_inner()).wake_monitor.take() {
            m.stop.store(true, Ordering::SeqCst);
        }
        voice_interrupt(&self.inner);
        self.inner.cancel_all();
        if let Some(p) = self.inner.speech() {
            p.shutdown();
        }
    }

    pub fn join(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for DaemonHandle {
    fn drop(&mut self) {
        self.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn accept_loop(listener: UnixListener, inner: Arc<Inner>) {
    log::info!("tasuke-daemon listening on {}", inner.config.socket.display());
    while !inner.shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let conn_inner = inner.clone();
                let _ = thread::Builder::new().name("tasuke-daemon-conn".into()).spawn(move || {
                    handle_connection(Stream::Unix(stream), conn_inner, Origin::Local);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                log::warn!("tasuke-daemon accept error: {e}");
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
    inner.cancel_all();
    // Briefly wait for cancelled turns to emit TurnFinished/SessionUpdated so
    // connected GUIs observe clean completion before subscriber sockets close.
    let drain_deadline = std::time::Instant::now() + Duration::from_millis(250);
    while std::time::Instant::now() < drain_deadline {
        if inner.state.lock().unwrap_or_else(|e| e.into_inner()).active_turns.is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    // Drop all subscriber senders so streaming clients observe clean EOF.
    inner.state.lock().unwrap_or_else(|e| e.into_inner()).subscribers.clear();
    log::info!("tasuke-daemon stopped");
}

/// Listen across the tailnet until the daemon stops. tailscaled may come up
/// after the daemon (or not be signed in yet), so binding is retried.
fn remote_loop(remote: RemoteListen, inner: Arc<Inner>, stop: Arc<AtomicBool>) {
    const RETRY: Duration = Duration::from_secs(30);
    let stopped = || inner.shutdown.load(Ordering::SeqCst) || stop.load(Ordering::SeqCst);
    let (gate, listeners) = loop {
        if stopped() {
            return;
        }
        match bind_remote(&remote) {
            Ok(bound) => break bound,
            Err(e) => {
                log::warn!("tasuke-daemon: not listening on the tailnet yet: {e}");
                let until = std::time::Instant::now() + RETRY;
                while std::time::Instant::now() < until && !stopped() {
                    thread::sleep(Duration::from_millis(250));
                }
            }
        }
    };
    let gate = Arc::new(gate);
    let addrs: Vec<SocketAddr> = listeners.iter().filter_map(|l| l.local_addr().ok()).collect();
    for a in &addrs {
        log::info!("tasuke-daemon listening on the tailnet at {a}");
    }
    *inner.remote_addrs.lock().unwrap_or_else(|e| e.into_inner()) = addrs;
    *inner.remote_gate.lock().unwrap_or_else(|e| e.into_inner()) = Some(gate.clone());
    *inner.models_upstream.lock().unwrap_or_else(|e| e.into_inner()) = remote.models_upstream;
    if remote.settings.share_models || remote.bind_models.is_some() {
        if let Err(e) = start_model_proxy(
            &inner,
            &gate,
            &remote.settings,
            remote.bind_models.as_deref(),
            remote.models_upstream,
        ) {
            log::warn!("tasuke-daemon: failed to bind shared model proxy: {e}");
        }
    }
    while !stopped() {
        let mut accepted = false;
        for listener in &listeners {
            match listener.accept() {
                Ok((stream, addr)) => {
                    accepted = true;
                    let (gate, conn_inner) = (gate.clone(), inner.clone());
                    let _ = thread::Builder::new().name("tasuke-remote-conn".into()).spawn(move || {
                        let mut stream = Stream::Tcp(stream);
                        let _ = stream.set_nonblocking(false);
                        match gate.admit(addr) {
                            Ok(peer) => handle_connection(stream, conn_inner, Origin::Remote(peer)),
                            Err(why) => {
                                log::warn!("tasuke-daemon: refused {addr}: {why}");
                                let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                                let _ = write_json_line(&mut stream, &Response::err(format!("not allowed: {why}")));
                            }
                        }
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => log::warn!("tasuke-daemon remote accept error: {e}"),
            }
        }
        if !accepted {
            thread::sleep(Duration::from_millis(25));
        }
    }
    stop_model_proxy(&inner);
    *inner.remote_gate.lock().unwrap_or_else(|e| e.into_inner()) = None;
    inner.remote_addrs.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn start_model_proxy(
    inner: &Arc<Inner>,
    gate: &Arc<Gate>,
    settings: &RemoteSettings,
    bind_override: Option<&[SocketAddr]>,
    upstream_override: Option<SocketAddr>,
) -> io::Result<()> {
    let addrs = match bind_override {
        Some(list) => list.to_vec(),
        None => gate.own_addresses().iter().map(|ip| SocketAddr::new(*ip, settings.models_port())).collect(),
    };
    let mut listeners = Vec::new();
    for addr in addrs {
        let l = TcpListener::bind(addr)
            .map_err(|e| io::Error::new(e.kind(), format!("binding shared model proxy {addr}: {e}")))?;
        l.set_nonblocking(true)?;
        listeners.push(l);
    }
    if listeners.is_empty() {
        return Err(io::Error::other("no tailnet address to bind shared model proxy"));
    }
    let bound_addrs: Vec<SocketAddr> = listeners.iter().filter_map(|l| l.local_addr().ok()).collect();
    let cfg = ModelsConfig::load(&inner.config.paths).unwrap_or_default();
    let upstream = upstream_override.unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], cfg.server.port.0)));
    let auto_wake = upstream_override.is_none();
    let stop = Arc::new(AtomicBool::new(false));
    {
        let mut slot = inner.model_proxy_stop.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = slot.replace(stop.clone()) {
            prev.store(true, Ordering::SeqCst);
        }
    }
    for a in &bound_addrs {
        log::info!("tasuke-daemon sharing local models on the tailnet at {a} (upstream {upstream})");
    }
    *inner.model_proxy_addrs.lock().unwrap_or_else(|e| e.into_inner()) = bound_addrs;
    let proxy_cfg = crate::model_proxy::ProxyConfig::new(inner.config.paths.clone(), upstream, auto_wake);
    let gate = gate.clone();
    let shutdown = inner.shutdown.clone();
    thread::Builder::new()
        .name("tasuke-model-proxy".into())
        .spawn(move || crate::model_proxy::accept_loop(listeners, gate, proxy_cfg, shutdown, stop))?;
    Ok(())
}

fn stop_model_proxy(inner: &Inner) {
    if let Some(stop) = inner.model_proxy_stop.lock().unwrap_or_else(|e| e.into_inner()).take() {
        stop.store(true, Ordering::SeqCst);
    }
    inner.model_proxy_addrs.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn bind_remote(remote: &RemoteListen) -> io::Result<(Gate, Vec<TcpListener>)> {
    let gate = Gate::new(remote.tailnet.clone(), &remote.settings.allow)?;
    let addrs = match &remote.bind {
        Some(addrs) => addrs.clone(),
        None => gate.own_addresses().iter().map(|ip| SocketAddr::new(*ip, remote.settings.port())).collect(),
    };
    let mut listeners = Vec::new();
    for addr in addrs {
        let l = TcpListener::bind(addr).map_err(|e| io::Error::new(e.kind(), format!("binding {addr}: {e}")))?;
        l.set_nonblocking(true)?;
        listeners.push(l);
    }
    if listeners.is_empty() {
        return Err(io::Error::other("no tailnet address to listen on"));
    }
    Ok((gate, listeners))
}

fn handle_connection(mut stream: Stream, inner: Arc<Inner>, origin: Origin) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    let read_clone = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(read_clone);
    let wire: WireRequest = match read_json_line(&mut reader) {
        Ok(w) => w,
        Err(e) => {
            let _ = write_json_line(&mut stream, &Response::err(format!("invalid request: {e}")));
            return;
        }
    };
    if wire.version != PROTOCOL_VERSION {
        let _ = write_json_line(
            &mut stream,
            &Response::err(format!("unsupported protocol version {}; expected {PROTOCOL_VERSION}", wire.version)),
        );
        return;
    }
    if let Origin::Remote(peer) = &origin {
        if let Err(why) = remote::permitted(&wire.request) {
            log::warn!(
                "tasuke-daemon: refused {} from {} on {}: {why}",
                op_name(&wire.request),
                peer.login,
                peer.machine
            );
            let _ = write_json_line(&mut stream, &Response::err(why));
            return;
        }
        log::info!("tasuke-daemon: {} from {} on {}", op_name(&wire.request), peer.login, peer.machine);
    }

    if let Request::Subscribe { session_id } = wire.request {
        let (tx, rx) = mpsc::channel::<DaemonEvent>();
        let (cur_state, cur_detail, cur_voice_session, active_snapshots) = {
            let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            st.subscribers.push(Subscriber { filter: session_id.clone(), tx });
            let active: Vec<(SessionId, u64, Option<Event>)> = st
                .active_turns
                .iter()
                .map(|(sid, t)| (sid.clone(), t.turn_id, t.pending_approval.clone()))
                .collect();
            (st.voice_state, st.voice_state_detail.clone(), st.voice_session.clone(), active)
        };
        if write_json_line(&mut stream, &Response::ok(ResponseData::Subscribed)).is_err() {
            return;
        }
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        // Send initial state snapshot on global subscriptions so reconnecting
        // HUDs and late-opening GUIs observe running turns and pending approvals.
        if session_id.is_none() {
            let _ = write_json_line(
                &mut stream,
                &DaemonEvent::VoiceStateChanged { state: cur_state, detail: cur_detail },
            );
            let _ = write_json_line(&mut stream, &DaemonEvent::VoiceSessionChanged { session_id: cur_voice_session });
            for (sid, tid, pending_approval) in active_snapshots {
                let _ = write_json_line(
                    &mut stream,
                    &DaemonEvent::SessionUpdated { session_id: sid.clone(), running: true },
                );
                if let Some(ev) = pending_approval {
                    let _ = write_json_line(
                        &mut stream,
                        &DaemonEvent::TurnEvent { session_id: sid, turn_id: tid, event: ev },
                    );
                }
            }
        }
        for ev in rx {
            if write_json_line(&mut stream, &ev).is_err() {
                break;
            }
        }
        return;
    }

    if matches!(wire.request, Request::VoiceSpeak { .. }) {
        // Cold GPU TTS model loads (Qwen3-TTS / Chatterbox) can take 10–30 s on first call.
        let _ = stream.set_write_timeout(Some(Duration::from_secs(70)));
    } else if matches!(wire.request, Request::RunTool { .. } | Request::ApproveTool { .. }) {
        // Remote commands can run up to 300 s.
        let _ = stream.set_write_timeout(Some(Duration::from_secs(310)));
    } else if matches!(wire.request, Request::GetLimits { refresh: true }) {
        // On-demand official CLI quota probes can take up to 10–15 s.
        let _ = stream.set_write_timeout(Some(Duration::from_secs(25)));
    } else if matches!(wire.request, Request::GetTelemetry { .. }) {
        // Subprocess probes (`nvidia-smi`, UDisks2 `busctl`) are bounded to 3 s each.
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    }
    let response = dispatch(wire.request, &inner, &origin);
    let _ = write_json_line(&mut stream, &response);
}

/// The request's wire name, for the journal.
fn op_name(req: &Request) -> String {
    serde_json::to_value(req)
        .ok()
        .and_then(|v| v.get("op").and_then(|o| o.as_str()).map(str::to_owned))
        .unwrap_or_else(|| "request".into())
}

fn hostname() -> Option<String> {
    fs::read_to_string("/proc/sys/kernel/hostname").ok().map(|h| h.trim().to_owned()).filter(|h| !h.is_empty())
}

fn dispatch(req: Request, inner: &Arc<Inner>, origin: &Origin) -> Response {
    match req {
        Request::Ping => Response::ok(ResponseData::Pong { pid: std::process::id(), version: PROTOCOL_VERSION }),
        Request::Status => {
            let cfg = ModelsConfig::load(&inner.config.paths).unwrap_or_default();
            let (model, provider) = match &inner.config.default_options {
                Some(o) => (Some(o.model.clone()), o.provider),
                None => (cfg.model.id.as_ref().map(|id| id.0.clone()), cfg.model.provider),
            };
            let vcfg = inner.voice_cfg();
            // Probe PATH/model directories outside `inner.state` mutex so 5 s status
            // polls never block concurrent voice or turn IPC requests.
            let eff_tts = crate::tts::effective_backend(&vcfg.tts).as_str().to_owned();
            let cfg_tts = vcfg.tts.backend.as_str().to_owned();
            let tts_engines = crate::tts::engine_statuses(&vcfg.tts, &inner.config.paths, false);
            let (active_turns, subscribers, voice_session, voice_state, wake_active, tts_error) = {
                let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                let wake_active = st
                    .wake_monitor
                    .as_ref()
                    .is_some_and(|m| m.healthy.load(Ordering::SeqCst));
                (
                    st.active_turns.len(),
                    st.subscribers.len(),
                    st.voice_session.clone(),
                    st.voice_state,
                    wake_active,
                    st.last_tts_error.clone(),
                )
            };
            let projects = tasuke_agent::Memory::load(&inner.config.data_dir)
                .map(|m| m.projects().iter().map(|p| p.id.clone()).collect())
                .unwrap_or_default();
            let has_model = model.as_deref().is_some_and(|m| !m.is_empty());
            let (shared_models_port, shared_models) = inner.shared_models_snapshot(&cfg);
            Response::ok(ResponseData::Status(DaemonStatus {
                pid: std::process::id(),
                version: PROTOCOL_VERSION,
                socket: inner.config.socket.display().to_string(),
                hostname: hostname(),
                active_turns,
                subscribers,
                voice_session,
                voice_state,
                voice_trigger: vcfg.trigger,
                wake_active,
                tts_backend: Some(eff_tts),
                tts_configured: Some(cfg_tts),
                tts_engines,
                tts_error,
                last_tts_latency_ms: inner.speech().and_then(|p| p.last_latency_ms()),
                model,
                provider,
                latest_vision: inner.vision.latest_info(),
                capabilities: Some(NodeCapabilities {
                    has_model,
                    remote_tools: true,
                    hardware: inner.hardware_summary(),
                    projects,
                    shared_models_port,
                    shared_models,
                }),
                thin_client_turns: true,
            }))
        }
        Request::ListSessions => match Session::list(&inner.config.data_dir) {
            Ok(list) => {
                let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                let sessions = list
                    .into_iter()
                    .map(|s| SessionSummary {
                        running: st.active_turns.contains_key(s.id()),
                        pinned: s.is_pinned(),
                        id: s.id().clone(),
                        title: s.title().to_owned(),
                        project: s.project().map(str::to_owned),
                        created: s.created(),
                        updated: s.updated(),
                    })
                    .collect();
                Response::ok(ResponseData::Sessions { sessions })
            }
            Err(e) => Response::err(format!("listing sessions: {e}")),
        },
        Request::CreateSession => match Session::create(&inner.config.data_dir) {
            Ok(s) => Response::ok(ResponseData::SessionCreated { session_id: s.id().clone() }),
            Err(e) => Response::err(format!("creating session: {e}")),
        },
        Request::GetTranscript { session_id } => match Session::load(&inner.config.data_dir, &session_id)
            .and_then(|s| s.transcript())
        {
            Ok(entries) => Response::ok(ResponseData::Transcript {
                session_id,
                entries: entries.into_iter().map(TranscriptEntry::from).collect(),
            }),
            Err(e) => Response::err(format!("reading session {session_id}: {e}")),
        },
        Request::PreflightVision { target, session_id } => {
            let aizomectl = inner
                .config
                .default_options
                .as_ref()
                .map(|o| o.aizomectl.clone())
                .unwrap_or_else(|| vec!["aizomectl".into()]);
            let cancel = AtomicBool::new(false);
            let effective_session = session_id.or_else(|| {
                inner.state.lock().unwrap_or_else(|e| e.into_inner()).voice_session.clone()
            });
            match inner.vision.capture_preflight(&aizomectl, target, effective_session.as_ref(), &cancel) {
                Ok(info) => {
                    inner.broadcast(DaemonEvent::VisionCaptured { info: info.clone() });
                    Response::ok(ResponseData::VisionCaptured(info))
                }
                Err(e) => Response::err(format!("vision capture failed: {e}")),
            }
        }
        Request::StartTurn { session_id, text, source, overrides, preflight_frame_id } => {
            match start_turn_inner(inner, session_id, text, source, overrides, preflight_frame_id, origin) {
                Ok((sid, turn_id)) => Response::ok(ResponseData::TurnStarted { session_id: sid, turn_id }),
                Err(e) => Response::err(e),
            }
        }
        Request::Decide { session_id, call_id, decision } => {
            let (ctl, pending) = {
                let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                let turn = st.active_turns.get(&session_id);
                (turn.map(|t| t.control.clone()), turn.and_then(|t| t.pending_approval.clone()))
            };
            // From another machine, only a yes to the card that's showing, and
            // never to running something as administrator (that stays on the
            // machine itself, where polkit asks for the password).
            if origin.is_remote() && decision == tasuke_agent::Decision::Allow {
                match &pending {
                    Some(Event::ToolCall { id, needs: tasuke_agent::Approval::AskRoot { .. }, .. })
                        if *id == call_id =>
                    {
                        return Response::err("Running as administrator can only be approved on this machine");
                    }
                    Some(Event::ToolCall { id, .. }) if *id == call_id => {}
                    _ => return Response::err(format!("no approval {call_id} is waiting on session {session_id}")),
                }
            }
            match ctl {
                Some(c) => {
                    c.decide(&call_id, decision);
                    Response::ok(ResponseData::Accepted)
                }
                None => Response::err(format!("no active turn on session {session_id}")),
            }
        }
        Request::SetTurnMode { session_id, act, permission_mode } => {
            let ctl = {
                let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.active_turns.get(&session_id).map(|t| t.control.clone())
            };
            let mode = if origin.is_remote() && permission_mode == tasuke_models::PermissionMode::Bypass {
                tasuke_models::PermissionMode::Auto
            } else {
                permission_mode
            };
            match ctl {
                Some(c) => {
                    c.set_command_mode(act, mode);
                    Response::ok(ResponseData::Accepted)
                }
                None => Response::err(format!("no active turn on session {session_id}")),
            }
        }
        Request::Cancel { session_id } => {
            let ctl = {
                let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.active_turns.get(&session_id).map(|t| t.control.clone())
            };
            match ctl {
                Some(c) => {
                    c.cancel();
                    Response::ok(ResponseData::Accepted)
                }
                None => Response::err(format!("no active turn on session {session_id}")),
            }
        }
        Request::VoiceStart => match voice_start(inner) {
            Ok(()) => Response::ok(ResponseData::Accepted),
            Err(e) => Response::err(e),
        },
        Request::VoiceStop => match voice_stop(inner) {
            Ok(()) => Response::ok(ResponseData::Accepted),
            Err(e) => Response::err(e),
        },
        Request::VoiceToggle => match voice_toggle(inner) {
            Ok(()) => Response::ok(ResponseData::Accepted),
            Err(e) => Response::err(e),
        },
        Request::VoiceInterrupt => {
            voice_interrupt(inner);
            Response::ok(ResponseData::Accepted)
        }
        Request::VoiceSpeak { text } => match inner.speech() {
            Some(p) => match p.speak_checked(text, Duration::from_secs(60)) {
                Ok(()) => Response::ok(ResponseData::Accepted),
                Err(e) => Response::err(e),
            },
            None => Response::err("speech player is not initialized"),
        },
        Request::VoiceChime { kind } => {
            inner.play_chime(kind);
            Response::ok(ResponseData::Accepted)
        }
        Request::SetVoiceSession { session_id } => {
            if let Some(ref id) = session_id
                && let Err(e) = Session::load(&inner.config.data_dir, id)
            {
                return Response::err(format!("loading session {id}: {e}"));
            }
            {
                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                st.voice_session = session_id.clone();
                st.voice_session_pinned = session_id.is_some();
            }
            inner.broadcast(DaemonEvent::VoiceSessionChanged { session_id });
            Response::ok(ResponseData::Accepted)
        }
        Request::SetSessionProject { session_id, project_id } => {
            match Session::load(&inner.config.data_dir, &session_id) {
                Ok(mut s) => match s.set_project(project_id.as_deref()) {
                    Ok(()) => {
                        let resolved = s.project().map(str::to_owned);
                        if let Some(pid) = resolved.as_deref()
                            && let Ok(mut mem) = tasuke_agent::Memory::load(&inner.config.data_dir)
                        {
                            let _ = mem.touch_project(pid);
                        }
                        inner.broadcast(DaemonEvent::SessionProjectChanged {
                            session_id,
                            project_id: resolved,
                        });
                        Response::ok(ResponseData::Accepted)
                    }
                    Err(e) => Response::err(format!("updating session project: {e}")),
                },
                Err(e) => Response::err(format!("loading session {session_id}: {e}")),
            }
        }
        Request::ReloadConfig => {
            inner.reload_voice_config();
            Response::ok(ResponseData::Accepted)
        }
        Request::Notify { source, level, title, body } => {
            inner.broadcast(DaemonEvent::WatcherAlert { source, level, title, body });
            Response::ok(ResponseData::Accepted)
        }
        Request::RunTool { name, arguments, act, permission_mode, project } => {
            let overrides = TurnOverrides {
                act,
                permission_mode,
                project: project.clone(),
                ..TurnOverrides::default()
            };
            let mut options = inner.resolve_options(TurnSource::Chat, &overrides);
            if let Some(pid) = options.project.as_deref()
                && options.working_dir.is_none()
                && let Ok(mem) = tasuke_agent::Memory::load(&inner.config.data_dir)
                && let Some(proj) = mem.project(pid)
                && let Some(dir) = proj.primary_dir()
            {
                options.working_dir = Some(dir.to_path_buf());
            }
            remote::restrict_options(&mut options);

            let prepared = match tasuke_agent::remote_tool::prepare(&name, &arguments, &options) {
                Ok(p) => p,
                Err(e) => return Response::err(e),
            };
            match prepared.approval {
                Approval::Refused { reason } => {
                    Response::ok(ResponseData::ToolResult(RemoteToolResult::Completed {
                        call: prepared.call,
                        output: ToolOutput {
                            status: ToolStatus::Refused,
                            text: reason,
                            exit_code: None,
                            image: None,
                            truncated: false,
                        },
                    }))
                }
                Approval::AskRoot { .. } => {
                    Response::ok(ResponseData::ToolResult(RemoteToolResult::Completed {
                        call: prepared.call,
                        output: ToolOutput {
                            status: ToolStatus::Refused,
                            text: "Running as administrator isn't allowed remotely.".into(),
                            exit_code: None,
                            image: None,
                            truncated: false,
                        },
                    }))
                }
                Approval::Ask { reason } => {
                    let now = Instant::now();
                    let approval_id = generate_approval_id();
                    let owner_key = origin_key(origin);
                    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    prune_pending_tools(&mut st.pending_tools, now);
                    while st.pending_tools.len() >= MAX_PENDING_TOOLS {
                        let Some(oldest) = st
                            .pending_tools
                            .iter()
                            .min_by_key(|(_, entry)| entry.created_at)
                            .map(|(k, _)| k.clone())
                        else {
                            break;
                        };
                        st.pending_tools.remove(&oldest);
                    }
                    st.pending_tools.insert(
                        approval_id.clone(),
                        PendingRemoteTool {
                            call: prepared.call.clone(),
                            options: prepared.options,
                            owner_key,
                            created_at: now,
                        },
                    );
                    drop(st);
                    Response::ok(ResponseData::ToolResult(RemoteToolResult::NeedsApproval {
                        approval_id,
                        call: prepared.call,
                        reason,
                    }))
                }
                Approval::None => {
                    let output = tasuke_agent::remote_tool::execute_no_new_privs(
                        prepared.call.clone(),
                        prepared.options,
                        inner.shutdown.clone(),
                    );
                    Response::ok(ResponseData::ToolResult(RemoteToolResult::Completed {
                        call: prepared.call,
                        output,
                    }))
                }
            }
        }
        Request::ApproveTool { approval_id, decision } => {
            let entry = {
                let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                prune_pending_tools(&mut st.pending_tools, Instant::now());
                let Some(existing) = st.pending_tools.get(&approval_id) else {
                    return Response::err(format!("no pending tool approval {approval_id:?}"));
                };
                if existing.owner_key != origin_key(origin) {
                    return Response::err("this tool approval belongs to a different caller");
                }
                st.pending_tools.remove(&approval_id).expect("checked above")
            };
            match decision {
                Decision::Deny { note } => {
                    let mut text = "The person chose not to run this.".to_owned();
                    if let Some(n) = note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                        text.push_str(&format!(" They said: {n}"));
                    }
                    Response::ok(ResponseData::ToolResult(RemoteToolResult::Completed {
                        call: entry.call,
                        output: ToolOutput {
                            status: ToolStatus::Denied,
                            text,
                            exit_code: None,
                            image: None,
                            truncated: false,
                        },
                    }))
                }
                Decision::Allow => {
                    let output = tasuke_agent::remote_tool::execute_no_new_privs(
                        entry.call.clone(),
                        entry.options,
                        inner.shutdown.clone(),
                    );
                    Response::ok(ResponseData::ToolResult(RemoteToolResult::Completed {
                        call: entry.call,
                        output,
                    }))
                }
            }
        }
        Request::GetUsage { range } => {
            let now = tasuke_models::limits::now_unix();
            match tasuke_agent::UsageIndex::query(&inner.config.data_dir, range, now) {
                Ok(report) => Response::ok(ResponseData::Usage(report)),
                Err(e) => Response::err(format!("reading usage history: {e}")),
            }
        }
        Request::GetLimits { refresh } => {
            let limits_path = inner.config.data_dir.path().join("limits.json");
            if refresh {
                let res = tasuke_models::refresh_limits(
                    &limits_path,
                    tasuke_models::ProbeOptions {
                        // Local callers bypass the 60 s cache on explicit refresh;
                        // remote tailnet callers always respect the cache TTL.
                        force: !origin.is_remote(),
                        ..tasuke_models::ProbeOptions::default()
                    },
                );
                Response::ok(ResponseData::Limits { store: res.store, outcomes: res.outcomes })
            } else {
                let store = tasuke_models::RateLimitStore::load(&limits_path);
                Response::ok(ResponseData::Limits { store, outcomes: Vec::new() })
            }
        }
        Request::GetTelemetry { refresh } => {
            Response::ok(ResponseData::Telemetry(inner.telemetry.collect(refresh)))
        }
        Request::Shutdown => {
            inner.shutdown.store(true, Ordering::SeqCst);
            if let Some(m) = inner.state.lock().unwrap_or_else(|e| e.into_inner()).wake_monitor.take() {
                m.stop.store(true, Ordering::SeqCst);
            }
            voice_interrupt(inner);
            inner.cancel_all();
            if let Some(p) = inner.speech() {
                p.shutdown();
            }
            Response::ok(ResponseData::Accepted)
        }
        Request::Subscribe { .. } => unreachable!("handled before dispatch"),
    }
}

fn origin_key(origin: &Origin) -> Option<(String, String)> {
    match origin {
        Origin::Local => None,
        Origin::Remote(peer) => Some((peer.login.to_ascii_lowercase(), peer.machine.to_ascii_lowercase())),
    }
}

fn prune_pending_tools(map: &mut HashMap<String, PendingRemoteTool>, now: Instant) {
    map.retain(|_, v| now.saturating_duration_since(v.created_at) < PENDING_TOOL_TTL);
}

static FALLBACK_TOOL_ID: AtomicU64 = AtomicU64::new(1);

fn generate_approval_id() -> String {
    let mut bytes = [0_u8; 16];
    if fs::File::open("/dev/urandom").and_then(|mut f| io::Read::read_exact(&mut f, &mut bytes)).is_ok() {
        let mut out = String::with_capacity(35);
        out.push_str("rt_");
        for b in bytes {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    } else {
        let seq = FALLBACK_TOOL_ID.fetch_add(1, Ordering::Relaxed);
        format!("rt_{}_{seq:016x}", std::process::id())
    }
}

fn format_hardware_summary(hw: &Hardware) -> Option<String> {
    if hw.ram.total.0 == 0 && hw.gpus.is_empty() {
        return None;
    }
    let fmt_gib = |b: tasuke_models::Bytes| -> String {
        let gib = b.as_gib();
        if gib >= 1.0 {
            format!("{:.0} GB", gib.round())
        } else {
            format!("{gib:.1} GB")
        }
    };
    let ram = (hw.ram.total.0 > 0).then(|| format!("{} RAM", fmt_gib(hw.ram.total)));
    let discrete: Vec<String> = hw
        .gpus
        .iter()
        .filter(|g| !g.integrated)
        .map(|g| match g.dedicated_total() {
            Some(vram) if vram.0 > 0 => format!("{} {}", g.name, fmt_gib(vram)),
            _ => g.name.clone(),
        })
        .collect();
    if !discrete.is_empty() {
        let mut parts = vec![discrete.join(", ")];
        if let Some(r) = ram {
            parts.push(r);
        }
        return Some(parts.join(" · "));
    }
    if let Some(unified) = hw.gpus.first() {
        let mut parts = vec![unified.name.clone()];
        if let Some(r) = ram {
            parts.push(r);
        }
        return Some(parts.join(" · "));
    }
    let mut parts = Vec::new();
    if let Some(r) = ram {
        parts.push(r);
    }
    if hw.cpu.physical_cores > 0 {
        parts.push(format!("{} cores", hw.cpu.physical_cores));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn start_turn_inner(
    inner: &Arc<Inner>,
    session_id: Option<SessionId>,
    text: String,
    source: TurnSource,
    mut overrides: TurnOverrides,
    preflight_frame_id: Option<u64>,
    origin: &Origin,
) -> Result<(SessionId, u64), String> {
    let remote = origin.is_remote();
    if remote {
        remote::restrict_overrides(&mut overrides);
    }
    if text.trim().is_empty() && overrides.attachments.is_empty() {
        return Err("empty turn text".into());
    }
    if source == TurnSource::Voice && inner.has_active_voice_turn() {
        return Err("Already answering a voice turn — press Silence to cancel first.".into());
    }
    let mut session = resolve_session(inner, session_id.clone(), source)?;
    let sid = session.id().clone();
    // Guard against concurrent turns from the GUI or another CLI process on the same session.
    match session.try_lock_turn() {
        Ok(Some(_probe_lock)) => {}
        Ok(None) => {
            return Err(format!("conversation {sid} is currently busy in another Tasuke window"));
        }
        Err(_) => {}
    }
    // When a new or unassigned session is started with an explicit `--project`
    // override, persist that project onto the session before broadcasting so
    // `tasuke sessions list` and open GUI windows place it under that project.
    let assigned_project = if session.project().is_none()
        && let Some(raw_proj) = overrides.project.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        session
            .set_project(Some(raw_proj))
            .map_err(|e| format!("setting project {raw_proj} on session {sid}: {e}"))?;
        session.project().map(str::to_owned)
    } else {
        None
    };
    let mut options = inner.resolve_options(source, &overrides);
    if let Some(pid) = assigned_project.as_deref() {
        options.project = Some(pid.to_owned());
    }
    let speak_reply = source == TurnSource::Voice && options.tts_output;
    options.preflight_frame = preflight_frame_id
        .and_then(|id| inner.vision.get(id))
        .or_else(|| inner.vision.latest_if_fresh(DEFAULT_PREFLIGHT_MAX_AGE));
    if remote {
        // Last, so nothing above (config, catalog, voice defaults) can undo it.
        remote::restrict_options(&mut options);
    }

    let turn_id = inner.next_turn_id.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.active_turns.contains_key(&sid) {
            return Err(format!("a turn is already running on session {sid}"));
        }
        if source == TurnSource::Voice
            && st.active_turns.values().any(|t| t.source == TurnSource::Voice)
        {
            return Err("Already answering a voice turn — press Silence to cancel first.".into());
        }
        // Only update the default unpinned voice session when no explicit session_id
        // was requested and the user has not pinned a specific conversation.
        let voice_session_changed = if source == TurnSource::Voice
            && session_id.is_none()
            && !st.voice_session_pinned
        {
            let changed = st.voice_session.as_ref() != Some(&sid);
            st.voice_session = Some(sid.clone());
            changed
        } else {
            false
        };
        let my_voice_seq = if source == TurnSource::Voice {
            inner.voice_turn_seq.fetch_add(1, Ordering::SeqCst) + 1
        } else {
            0
        };
        let prompt_attachments = options.attachments.clone();
        let handle = Agent::start(&session, &text, options);
        let (control, events, join) = handle.split();
        let approval_ctl = control.clone();
        st.active_turns.insert(
            sid.clone(),
            ActiveTurn { turn_id, control, source, pending_approval: None },
        );
        drop(st);

        if voice_session_changed {
            inner.broadcast(DaemonEvent::VoiceSessionChanged { session_id: Some(sid.clone()) });
        }

        if source == TurnSource::Voice {
            inner.set_voice_state(VoiceState::Thinking, Some(text.clone()));
        }
        inner.broadcast(DaemonEvent::SessionUpdated { session_id: sid.clone(), running: true });
        if let Some(pid) = assigned_project {
            inner.broadcast(DaemonEvent::SessionProjectChanged {
                session_id: sid.clone(),
                project_id: Some(pid),
            });
        }
        inner.broadcast(DaemonEvent::TurnPrompt {
            session_id: sid.clone(),
            turn_id,
            text: text.clone(),
            attachments: prompt_attachments,
            at: tasuke_agent::Timestamp::now(),
            source,
        });

        let relay_inner = inner.clone();
        let relay_sid = sid.clone();
        let _ = thread::Builder::new().name("tasuke-turn-relay".into()).spawn(move || {
            let mut chunker = SentenceChunker::new();
            let mut approval_cancel: Option<Arc<AtomicBool>> = None;
            let voice_still_current = |r: &Inner| {
                source != TurnSource::Voice || r.voice_turn_seq.load(Ordering::SeqCst) == my_voice_seq
            };
            for event in events {
                if let Event::Error { text, .. } = &event {
                    eprintln!("tasuke-daemon: turn error on {relay_sid}: {text}");
                    if source == TurnSource::Voice && voice_still_current(&relay_inner) {
                        relay_inner.play_chime(ChimeKind::Cancel);
                    }
                }
                match &event {
                    Event::ToolCall { needs, .. }
                        if matches!(
                            needs,
                            tasuke_agent::Approval::Ask { .. } | tasuke_agent::Approval::AskRoot { .. }
                        ) =>
                    {
                        let mut st = relay_inner.state.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(t) = st.active_turns.get_mut(&relay_sid)
                            && t.turn_id == turn_id
                        {
                            t.pending_approval = Some(event.clone());
                        }
                    }
                    Event::ToolStarted { .. } | Event::ToolOutput { .. } | Event::TurnFinished { .. } => {
                        let mut st = relay_inner.state.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(t) = st.active_turns.get_mut(&relay_sid)
                            && t.turn_id == turn_id
                        {
                            t.pending_approval = None;
                        }
                    }
                    _ => {}
                }
                if source == TurnSource::Voice {
                    match &event {
                        Event::ToolCall { id, call, needs }
                            if matches!(
                                needs,
                                tasuke_agent::Approval::Ask { .. } | tasuke_agent::Approval::AskRoot { .. }
                            ) =>
                        {
                            if let Some(prev) = approval_cancel.take() {
                                prev.store(true, Ordering::SeqCst);
                            }
                            let summary = call.summary();
                            if voice_still_current(&relay_inner) {
                                relay_inner.set_voice_state(
                                    VoiceState::AwaitingApproval,
                                    Some(format!(
                                        "{summary} — open Tasuke to approve or decline (skips in 45 s)"
                                    )),
                                );
                                relay_inner.play_chime(ChimeKind::Attention);
                                if speak_reply
                                    && let Some(p) = relay_inner.speech()
                                {
                                    p.enqueue(
                                        "I need your approval in Tasuke to run that, or I'll skip it in 45 seconds.",
                                    );
                                }
                            }
                            let done = Arc::new(AtomicBool::new(false));
                            approval_cancel = Some(done.clone());
                            let call_id = id.clone();
                            let ctl = approval_ctl.clone();
                            let timer_inner = relay_inner.clone();
                            let _ = thread::Builder::new().name("tasuke-voice-approval-timeout".into()).spawn(
                                move || {
                                    for _ in 0..450 {
                                        if done.load(Ordering::SeqCst)
                                            || ctl.is_finished()
                                            || timer_inner.shutdown.load(Ordering::SeqCst)
                                        {
                                            return;
                                        }
                                        thread::sleep(Duration::from_millis(100));
                                    }
                                    if !done.swap(true, Ordering::SeqCst) && !ctl.is_finished() {
                                        ctl.decide(
                                            &call_id,
                                            tasuke_agent::Decision::Deny {
                                                note: Some(
                                                    "Timed out waiting for approval during a hands-free voice turn. Open Tasuke to approve commands."
                                                        .into(),
                                                ),
                                            },
                                        );
                                        if speak_reply
                                            && timer_inner.voice_turn_seq.load(Ordering::SeqCst) == my_voice_seq
                                            && let Some(p) = timer_inner.speech()
                                        {
                                            p.enqueue("Skipped that step because it wasn't approved in time.");
                                        }
                                    }
                                },
                            );
                        }
                        Event::ToolStarted { .. } | Event::ToolOutput { .. } => {
                            if let Some(prev) = approval_cancel.take() {
                                prev.store(true, Ordering::SeqCst);
                                if voice_still_current(&relay_inner) {
                                    relay_inner.set_voice_state(VoiceState::Thinking, None);
                                }
                            }
                        }
                        Event::TurnFinished { .. } => {
                            if let Some(prev) = approval_cancel.take() {
                                prev.store(true, Ordering::SeqCst);
                            }
                        }
                        _ => {}
                    }
                }
                if speak_reply && voice_still_current(&relay_inner) {
                    match &event {
                        Event::TextDelta { text } => {
                            if let Some(p) = relay_inner.speech() {
                                for sentence in chunker.push(text) {
                                    p.enqueue(sentence);
                                }
                            }
                        }
                        Event::TurnFinished { .. } => {
                            if let Some(p) = relay_inner.speech()
                                && let Some(tail) = chunker.flush()
                            {
                                p.enqueue(tail);
                            }
                        }
                        _ => {}
                    }
                }
                relay_inner.broadcast(DaemonEvent::TurnEvent { session_id: relay_sid.clone(), turn_id, event });
            }
            if let Some(prev) = approval_cancel.take() {
                prev.store(true, Ordering::SeqCst);
            }
            if let Some(j) = join {
                let _ = j.join();
            }
            {
                let mut st = relay_inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.active_turns.get(&relay_sid).is_some_and(|t| t.turn_id == turn_id) {
                    st.active_turns.remove(&relay_sid);
                }
            }
            relay_inner.broadcast(DaemonEvent::SessionUpdated { session_id: relay_sid, running: false });
            if source == TurnSource::Voice
                && !relay_inner.speech().is_some_and(|p| p.is_speaking())
                && !relay_inner.has_active_voice_turn()
                && relay_inner.state.lock().unwrap_or_else(|e| e.into_inner()).active_voice_capture.is_none()
            {
                relay_inner.set_voice_state(VoiceState::Idle, None);
            }
        });
    }
    Ok((sid, turn_id))
}

fn sync_wake_monitor(inner: &Arc<Inner>) {
    let vcfg = inner.voice_cfg();
    let want = inner.config.enable_voice_monitor && vcfg.trigger.uses_wake_word() && !inner.shutdown.load(Ordering::SeqCst);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if !want {
        if let Some(old) = st.wake_monitor.take() {
            old.stop.store(true, Ordering::SeqCst);
        }
        return;
    }
    let key = WakeMonitorKey::from_cfg(&vcfg);
    if st.wake_monitor.as_ref().is_some_and(|m| m.key == key && !m.stop.load(Ordering::SeqCst)) {
        return;
    }
    if let Some(old) = st.wake_monitor.take() {
        old.stop.store(true, Ordering::SeqCst);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let healthy = Arc::new(AtomicBool::new(false));
    st.wake_monitor = Some(WakeMonitorHandle { stop: stop.clone(), healthy: healthy.clone(), key });
    drop(st);

    let runtime_dir = inner.config.paths.runtime_dir.clone();
    let wake_inner = Arc::downgrade(inner);
    let pause_inner = Arc::downgrade(inner);
    let phrases_inner = Arc::downgrade(inner);
    let start_inner = Arc::downgrade(inner);
    spawn_wake_monitor(
        vcfg,
        runtime_dir,
        stop,
        healthy,
        inner.shutdown.clone(),
        move || {
            pause_inner.upgrade().is_some_and(|s| {
                let st = s.state.lock().unwrap_or_else(|e| e.into_inner());
                st.active_voice_capture.is_some()
                    || st.voice_state != VoiceState::Idle
                    || s.speech().is_some_and(|p| p.is_speaking())
            })
        },
        move || phrases_inner.upgrade().map(|s| s.voice_cfg().wake_phrases).unwrap_or_default(),
        move || {
            let s = start_inner.upgrade()?;
            let cancel = AtomicBool::new(false);
            let session_id = s.state.lock().unwrap_or_else(|e| e.into_inner()).voice_session.clone();
            let target = s.voice_cfg().capture_target;
            let info = s
                .vision
                .capture_preflight(&s.aizomectl(), target, session_id.as_ref(), &cancel)
                .ok()?;
            s.broadcast(DaemonEvent::VisionCaptured { info: info.clone() });
            Some(info.frame_id)
        },
        move |text, frame_id| {
            let Some(s) = wake_inner.upgrade() else { return };
            dispatch_wake_utterance(&s, text, frame_id);
        },
    );
}

fn dispatch_wake_utterance(s: &Arc<Inner>, text: String, frame_id: Option<u64>) {
    // Two-step wake phrase ("Hey Tasuke" + pause): chime and open active listening.
    if text.trim().is_empty() {
        if let Err(e) = voice_start_with_mode(s, true) {
            log::warn!("tasuke wake follow-up listen failed: {e}");
        }
        return;
    }
    // One-shot wake phrase + question ("Hey Tasuke, what quest next?"):
    // Never silently cancel a pending tool approval; alert the user instead.
    if s.state.lock().unwrap_or_else(|e| e.into_inner()).voice_state == VoiceState::AwaitingApproval {
        s.play_chime(ChimeKind::Attention);
        if let Some(p) = s.speech() {
            p.enqueue(
                "An action is waiting for your approval in Tasuke. Approve or decline it there, or press silence to cancel.",
            );
        }
        return;
    }
    // Acknowledge with the stop/submitted chime and send immediately.
    s.play_chime(ChimeKind::Stop);
    if s.voice_cfg().barge_in {
        if let Some(p) = s.speech() {
            p.interrupt();
        }
        s.cancel_voice_turn();
        s.wait_for_voice_turn_clear(Duration::from_millis(800));
    }
    // Passive wake-word triggers must NEVER auto-run commands without explicit
    // user approval, so ambient audio (games, videos, calls) cannot trigger mutations.
    let wake_overrides = TurnOverrides {
        auto_approve_commands: Some(false),
        permission_mode: Some(tasuke_models::PermissionMode::Manual),
        ..TurnOverrides::default()
    };
    if let Err(e) = start_turn_inner(s, None, text, TurnSource::Voice, wake_overrides, frame_id, &Origin::Local) {
        log::warn!("tasuke wake turn failed: {e}");
        s.set_voice_state(VoiceState::Idle, Some(e));
    }
}

/// Compute Koe capture `(silence_seconds, max_seconds)` for a voice start.
/// Push-to-talk disables silence auto-stop (`0.0`) so pausing to think never
/// cuts off the speaker; only voice-initiated (wake-word) prompts auto-finish
/// on trailing silence.
fn voice_capture_params(vcfg: &VoiceConfig, auto_stop_on_silence: bool) -> (f32, u64) {
    if auto_stop_on_silence {
        (vcfg.silence_seconds, vcfg.max_seconds)
    } else {
        (0.0, vcfg.max_seconds.max(300))
    }
}

fn voice_start(inner: &Arc<Inner>) -> Result<(), String> {
    voice_start_with_mode(inner, false)
}

fn voice_start_with_mode(inner: &Arc<Inner>, auto_stop_on_silence: bool) -> Result<(), String> {
    let (already_listening, awaiting_approval) = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.active_voice_capture.is_some(), st.voice_state == VoiceState::AwaitingApproval)
    };
    if already_listening {
        return Err("already listening".into());
    }
    if awaiting_approval {
        inner.play_chime(ChimeKind::Attention);
        if let Some(p) = inner.speech() {
            p.enqueue(
                "An action is waiting for your approval in Tasuke. Approve or decline it there, or press silence to cancel.",
            );
        }
        return Err(
            "An action is waiting for your approval in Tasuke — approve or decline it there, or press Silence to cancel."
                .into(),
        );
    }
    let vcfg = inner.voice_cfg();
    if vcfg.barge_in {
        if let Some(p) = inner.speech() {
            p.interrupt();
        }
        inner.cancel_voice_turn();
        inner.wait_for_voice_turn_clear(Duration::from_millis(800));
    } else if inner.has_active_voice_turn() {
        return Err("Already answering a voice turn — enable barge-in or press Silence first.".into());
    }

    // Fire preflight vision immediately in parallel with microphone start so
    // the frame reflects what the user was looking at the instant they spoke.
    let preflight_slot: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
    {
        let vis_inner = inner.clone();
        let slot = preflight_slot.clone();
        let target = vcfg.capture_target;
        let _ = thread::Builder::new().name("tasuke-voice-preflight".into()).spawn(move || {
            let cancel = AtomicBool::new(false);
            let sid = vis_inner.state.lock().unwrap_or_else(|e| e.into_inner()).voice_session.clone();
            if let Ok(info) = vis_inner.vision.capture_preflight(
                &vis_inner.aizomectl(),
                target,
                sid.as_ref(),
                &cancel,
            ) {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(info.frame_id);
                vis_inner.broadcast(DaemonEvent::VisionCaptured { info });
            }
        });
    }

    let n = inner.next_voice_token.fetch_add(1, Ordering::Relaxed) + 1;
    let kind = if auto_stop_on_silence { "wake" } else { "ptt" };
    let token = format!("tasuke-{kind}-{}-{n}", std::process::id());
    let (silence_seconds, max_seconds) = voice_capture_params(&vcfg, auto_stop_on_silence);
    let koe = KoeClient::new(vcfg.resolved_koe_socket());
    koe.start(&token, silence_seconds, max_seconds)
        .map_err(|e| format!("starting Koe capture: {e}"))?;

    let cancel = Arc::new(AtomicBool::new(false));
    let chime_stopped = Arc::new(AtomicBool::new(false));
    {
        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.active_voice_capture = Some(ActiveVoiceCapture {
            token: token.clone(),
            cancel: cancel.clone(),
            chime_stopped: chime_stopped.clone(),
            preflight_frame: preflight_slot,
            is_wake: auto_stop_on_silence,
        });
    }
    inner.play_chime(ChimeKind::Start);
    inner.set_voice_state(VoiceState::Listening, None);

    // Poll Koe until recording/transcription completes (via manual stop or, for wake-word prompts, silence auto-stop).
    let poll_inner = inner.clone();
    let max_wait = Duration::from_secs(max_seconds.saturating_add(30));
    let _ = thread::Builder::new().name("tasuke-voice-poll".into()).spawn(move || {
        let reply = koe.wait_for_transcript(&token, &cancel, max_wait);
        let (preflight_id, is_wake) = {
            let mut st = poll_inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.active_voice_capture.as_ref().is_some_and(|c| c.token == token) {
                st.active_voice_capture
                    .take()
                    .map(|c| (*c.preflight_frame.lock().unwrap_or_else(|e| e.into_inner()), c.is_wake))
                    .unwrap_or((None, false))
            } else {
                (None, false)
            }
        };
        if cancel.load(Ordering::SeqCst) || poll_inner.shutdown.load(Ordering::SeqCst) {
            return;
        }
        // Play the stop-listening chime once if Koe auto-stopped on trailing silence.
        if !chime_stopped.swap(true, Ordering::SeqCst) {
            poll_inner.play_chime(ChimeKind::Stop);
        }
        match reply {
            Ok(cap) => {
                if let Some(text) = cap.text.filter(|t| !t.trim().is_empty()) {
                    // Always-listening wake-word turns never auto-approve or bypass permissions.
                    let overrides = TurnOverrides {
                        auto_approve_commands: is_wake.then_some(false),
                        permission_mode: is_wake.then_some(tasuke_models::PermissionMode::Manual),
                        ..TurnOverrides::default()
                    };
                    if let Err(e) = start_turn_inner(
                        &poll_inner,
                        None,
                        text,
                        TurnSource::Voice,
                        overrides,
                        preflight_id,
                        &Origin::Local,
                    ) {
                        poll_inner.set_voice_state(VoiceState::Idle, Some(e));
                    }
                } else {
                    if let Some(err) = &cap.error {
                        eprintln!("tasuke-daemon: voice capture error: {err}");
                        poll_inner.play_chime(ChimeKind::Cancel);
                    }
                    poll_inner.set_voice_state(VoiceState::Idle, cap.error);
                }
            }
            Err(e) => {
                eprintln!("tasuke-daemon: voice capture failed: {e}");
                poll_inner.play_chime(ChimeKind::Cancel);
                poll_inner.set_voice_state(VoiceState::Idle, Some(e.to_string()));
            }
        }
    });
    Ok(())
}

fn voice_stop(inner: &Arc<Inner>) -> Result<(), String> {
    let found = {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.active_voice_capture.as_ref().map(|c| (c.token.clone(), c.chime_stopped.clone()))
    };
    let Some((token, chime_stopped)) = found else {
        return Err("not currently listening".into());
    };
    if !chime_stopped.swap(true, Ordering::SeqCst) {
        inner.play_chime(ChimeKind::Stop);
    }
    inner.set_voice_state(VoiceState::Transcribing, None);
    let koe = KoeClient::new(inner.voice_cfg().resolved_koe_socket());
    koe.stop(&token).map_err(|e| format!("stopping Koe capture: {e}"))?;
    Ok(())
}

fn voice_toggle(inner: &Arc<Inner>) -> Result<(), String> {
    let listening = inner.state.lock().unwrap_or_else(|e| e.into_inner()).active_voice_capture.is_some();
    if listening { voice_stop(inner) } else { voice_start(inner) }
}

fn voice_interrupt(inner: &Arc<Inner>) {
    if let Some(p) = inner.speech() {
        p.interrupt();
    }
    let active = inner.state.lock().unwrap_or_else(|e| e.into_inner()).active_voice_capture.take();
    if let Some(cap) = active {
        cap.chime_stopped.store(true, Ordering::SeqCst);
        cap.cancel.store(true, Ordering::SeqCst);
        inner.play_chime(ChimeKind::Cancel);
        let koe = KoeClient::new(inner.voice_cfg().resolved_koe_socket());
        let _ = koe.cancel(&cap.token);
    }
    inner.cancel_voice_turn();
    inner.set_voice_state(VoiceState::Idle, None);
}

fn resolve_session(inner: &Inner, requested: Option<SessionId>, source: TurnSource) -> Result<Session, String> {
    if let Some(id) = requested {
        return Session::load(&inner.config.data_dir, &id).map_err(|e| format!("loading session {id}: {e}"));
    }
    if source == TurnSource::Voice {
        let (existing, busy_in_daemon) = {
            let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let id = st.voice_session.clone();
            let busy = id.as_ref().is_some_and(|sid| st.active_turns.contains_key(sid));
            (id, busy)
        };
        if !busy_in_daemon
            && let Some(id) = existing
            && let Ok(s) = Session::load(&inner.config.data_dir, &id)
            && matches!(s.try_lock_turn(), Ok(Some(_)))
        {
            return Ok(s);
        }
    }
    Session::create(&inner.config.data_dir).map_err(|e| format!("creating session: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Read, Write};
    use std::net::TcpListener;
    use tasuke_agent::{CaptureTarget, CapturedFrame, Event, FinishReason, WindowContext};

    fn temp_root(tag: &str) -> PathBuf {
        // Unix domain socket paths are capped at SUN_LEN (~108 bytes on Linux),
        // so fall back to /tmp when TMPDIR is deeply nested.
        let base = std::env::temp_dir();
        let base = if base.as_os_str().len() > 40 && Path::new("/tmp").is_dir() {
            PathBuf::from("/tmp")
        } else {
            base
        };
        let dir = base.join(format!("td-{tag}-{}-{}", std::process::id(), rand_suffix()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn rand_suffix() -> u64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().subsec_nanos() as u64;
        t.wrapping_mul(31).wrapping_add(n)
    }

    /// Minimal fake OpenAI SSE server capturing each incoming request body.
    fn spawn_fake_llm(replies: Vec<String>) -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_bg = seen.clone();
        thread::spawn(move || {
            let mut pending = std::collections::VecDeque::from(replies);
            while !pending.is_empty() {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let Ok(n) = stream.read(&mut tmp) else { break };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(he) = header_end
                        && buf.len() >= he + content_len
                    {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf[..header_end.unwrap_or(buf.len())]);
                if head.starts_with("GET /health") {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
                    continue;
                }
                if head.starts_with("GET /props") {
                    let body = r#"{"default_generation_settings":{"n_ctx":32768}}"#;
                    let _ = stream.write_all(
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes(),
                    );
                    continue;
                }
                let reply = pending.pop_front().unwrap();
                if let Some(he) = header_end
                    && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&buf[he..he + content_len])
                {
                    seen_bg.lock().unwrap().push(val);
                }
                let sse = format!(
                    "data: {{\"choices\":[{{\"delta\":{{\"content\":{}}},\"finish_reason\":null}}]}}\n\n\
                     data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":5}}}}\n\n\
                     data: [DONE]\n\n",
                    serde_json::to_string(&reply).unwrap()
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (format!("http://127.0.0.1:{}/v1", addr.port()), seen)
    }

    #[test]
    fn daemon_streams_voice_turn_with_preflight_vision_and_tts_prompt() {
        let root = temp_root("voice-vision");
        let (base_url, seen) = spawn_fake_llm(vec![
            "Head south to Stranglethorn Vale next.".into(),
            "Still in Stranglethorn Vale.".into(),
        ]);
        let mut opts = Options::new(base_url, "test-model");
        opts.vision = true;
        opts.data_dir = DataDir::new(root.join("data"));

        let mut voice = VoiceConfig::default();
        voice.tts.backend = crate::tts::TtsBackend::Disabled;
        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: Paths::under(&root),
            data_dir: DataDir::new(root.join("data")),
            default_options: Some(opts),
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: None,
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let client = daemon.client();

        let (pid, ver) = client.ping().unwrap();
        assert_eq!(pid, std::process::id());
        assert_eq!(ver, PROTOCOL_VERSION);

        // Pre-populate a synthetic World of Warcraft frame in the daemon's RAM buffer.
        let win = WindowContext {
            id: Some(99),
            title: "World of Warcraft".into(),
            app_id: "wow.exe".into(),
            output: Some("DP-1".into()),
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let frame = Arc::new(CapturedFrame::from_rgba(
            1,
            CaptureTarget::FocusedWindow,
            640,
            360,
            vec![80u8; 640 * 360 * 4],
            Some(win.clone()),
            10,
        ));
        let info = daemon.vision_buffer().insert_frame(frame, None);
        assert!(info.changed);

        // Subscribe from a second client before starting the voice turn.
        let mut sub = client.subscribe(None).unwrap();
        sub.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        let (sid, tid) = client
            .start_turn(
                None,
                "Look at my quest log and tell me where to level next.",
                TurnSource::Voice,
                TurnOverrides::default(),
                Some(info.frame_id),
            )
            .unwrap();
        assert_eq!(tid, 1);

        let mut got_text = String::new();
        let mut finished = false;
        for ev in &mut sub {
            match ev.unwrap() {
                DaemonEvent::TurnEvent { session_id, event: Event::TextDelta { text }, .. } if session_id == sid => {
                    got_text.push_str(&text);
                }
                DaemonEvent::TurnEvent {
                    session_id,
                    event: Event::TurnFinished { reason: FinishReason::Answered, .. },
                    ..
                } if session_id == sid => {
                    finished = true;
                }
                DaemonEvent::SessionUpdated { session_id, running: false } if session_id == sid && finished => {
                    break;
                }
                _ => {}
            }
        }
        assert!(finished);
        assert!(got_text.contains("Stranglethorn"));

        // Verify the LLM received BOTH the TTS system prompt AND the preflight JPEG image!
        let bodies = seen.lock().unwrap();
        let req1 = bodies.last().expect("captured request");
        let sys = req1["messages"][0]["content"].as_str().unwrap_or("");
        assert!(sys.contains("Voice mode is on"), "expected TTS prompt, got: {sys}");
        assert!(sys.contains("Read-only screen vision is on"), "expected read-only vision prompt, got: {sys}");
        let req1_json = req1.to_string();
        assert!(req1_json.contains("data:image/jpeg;base64,"), "expected JPEG preflight image attached");
        drop(bodies);

        // Follow-up voice turn with an identical frame should reuse the same
        // voice_session AND skip re-uploading identical pixels!
        let frame2 = Arc::new(CapturedFrame::from_rgba(
            2,
            CaptureTarget::FocusedWindow,
            640,
            360,
            vec![80u8; 640 * 360 * 4],
            Some(win),
            8,
        ));
        let info2 = daemon.vision_buffer().insert_frame(frame2, Some(&sid));
        assert!(!info2.changed);

        let (sid2, _) = client
            .start_turn(
                None,
                "Check my screen again.",
                TurnSource::Voice,
                TurnOverrides::default(),
                Some(info2.frame_id),
            )
            .unwrap();
        assert_eq!(sid2, sid, "voice turns without session_id should continue the voice session");

        let mut finished2 = false;
        for ev in &mut sub {
            match ev.unwrap() {
                DaemonEvent::TurnEvent { session_id, event: Event::TurnFinished { .. }, .. } if session_id == sid => {
                    finished2 = true;
                }
                DaemonEvent::SessionUpdated { session_id, running: false } if session_id == sid && finished2 => {
                    break;
                }
                _ => {}
            }
        }
        assert!(finished2);

        let bodies = seen.lock().unwrap();
        let req2 = bodies.last().unwrap();
        let last_msg = req2["messages"].as_array().unwrap().last().unwrap();
        assert!(
            last_msg.to_string().contains("Screen unchanged since last frame"),
            "identical second frame should skip re-upload: {last_msg}"
        );

        let status = client.status().unwrap();
        assert_eq!(status.voice_session.as_ref(), Some(&sid));
        assert_eq!(status.active_turns, 0);

        let transcript = client.get_transcript(sid).unwrap();
        assert!(!transcript.is_empty());

        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn daemon_broadcasts_watcher_alerts_and_recovers_stale_socket() {
        let root = temp_root("stale-socket");
        let sock = root.join("agent.sock");
        // Leave behind a stale socket file.
        fs::write(&sock, b"").unwrap();

        let mut voice = VoiceConfig::default();
        voice.tts.backend = crate::tts::TtsBackend::Disabled;
        let cfg = DaemonConfig {
            socket: sock.clone(),
            paths: Paths::under(&root),
            data_dir: DataDir::new(root.join("data")),
            default_options: None,
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: None,
        };
        let daemon = DaemonHandle::start(cfg.clone()).unwrap();
        // A second daemon on the same live socket must fail cleanly.
        assert!(DaemonHandle::start(cfg).is_err());

        let client = daemon.client();
        let mut sub = client.subscribe(None).unwrap();
        sub.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        // Global subscriptions emit an initial voice-state + voice-session snapshot.
        assert_eq!(
            sub.next_event().unwrap().unwrap(),
            DaemonEvent::VoiceStateChanged { state: VoiceState::Idle, detail: None }
        );
        assert_eq!(
            sub.next_event().unwrap().unwrap(),
            DaemonEvent::VoiceSessionChanged { session_id: None }
        );
        daemon.emit_watcher_alert("thermals", Level::Warning, "GPU hot", "RTX 5090 at 86 C");
        match sub.next_event().unwrap().unwrap() {
            DaemonEvent::WatcherAlert { source, title, .. } => {
                assert_eq!(source, "thermals");
                assert_eq!(title, "GPU hot");
            }
            other => panic!("unexpected event: {other:?}"),
        }

        client.shutdown().unwrap();
        daemon.join();
        assert!(!sock.exists(), "socket should be cleaned up on shutdown");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn remote_machines_run_turns_without_root_or_the_desktop() {
        let root = temp_root("remote");
        let (base_url, seen) = spawn_fake_llm(vec![
            "<tool_call>{\"name\": \"run_command\", \"arguments\": {\"command\": \"grep NoNewPrivs /proc/self/status\", \"purpose\": \"check\"}}</tool_call>".into(),
            "Checked.".into(),
        ]);
        let mut opts = Options::new(base_url, "test-model");
        opts.data_dir = DataDir::new(root.join("data"));
        opts.tools.generic.run_as_root = true;
        let mut voice = VoiceConfig::default();
        voice.tts.backend = crate::tts::TtsBackend::Disabled;
        let tailnet = remote::tests::FakeTailnet {
            own: vec!["100.64.0.1".parse().unwrap()],
            owner: "me@example.com".into(),
            peers: vec![(
                "127.0.0.1".parse().unwrap(),
                remote::Identity { login: "me@example.com".into(), machine: "tower".into(), tagged: false },
            )],
        };
        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: Paths::under(&root),
            data_dir: DataDir::new(root.join("data")),
            default_options: Some(opts),
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: Some(RemoteListen {
                settings: RemoteSettings { enabled: true, ..RemoteSettings::default() },
                tailnet: Arc::new(tailnet),
                bind: Some(vec!["127.0.0.1:0".parse().unwrap()]),
                bind_models: None,
                models_upstream: None,
            }),
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while daemon.remote_addrs().is_empty() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let addr = daemon.remote_addrs()[0];
        let machine = DaemonClient::machine(&addr.to_string()).with_timeout(Duration::from_secs(10));

        assert!(machine.status().unwrap().hostname.is_some());
        let refused = machine.shutdown().unwrap_err().to_string();
        assert!(refused.contains("only be done on this machine"), "{refused}");
        assert!(machine.voice_start().is_err());

        let mut sub = machine.subscribe(None).unwrap();
        sub.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let overrides = TurnOverrides {
            act: Some(true),
            permission_mode: Some(tasuke_models::PermissionMode::Bypass),
            desktop_control: Some(true),
            screen_vision: Some(true),
            ..TurnOverrides::default()
        };
        let (sid, _) = machine.start_turn(None, "check privileges", TurnSource::Chat, overrides, None).unwrap();
        loop {
            match sub.next_event().unwrap().expect("stream ended before the turn finished") {
                DaemonEvent::TurnEvent { session_id, event: Event::TurnFinished { .. }, .. } if session_id == sid => {
                    break;
                }
                _ => {}
            }
        }

        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2, "one call to run the command, one to answer");
        let offered: Vec<String> = requests[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t.pointer("/function/name").and_then(|n| n.as_str()).map(str::to_owned))
            .collect();
        assert!(offered.iter().any(|n| n == "run_command"), "{offered:?}");
        for never in ["run_as_root", "screenshot", "click", "look_at_screen", "read_clipboard"] {
            assert!(!offered.iter().any(|n| n == never), "{never} offered remotely: {offered:?}");
        }
        // Bypass became Auto, so the command ran without a card, and it ran
        // unable to gain privileges.
        let followup = requests[1].to_string();
        assert!(followup.contains("NoNewPrivs:\\t1"), "{followup}");

        drop(sub);
        daemon.client().shutdown().unwrap();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn remote_tools_work_without_a_model_and_enforce_approvals_and_peer_isolation() {
        let root = temp_root("remote-tools");
        let data_dir = DataDir::new(root.join("data"));
        let opts = Options::new("", "");
        let mut voice = VoiceConfig::default();
        voice.tts.backend = crate::tts::TtsBackend::Disabled;
        let tailnet = remote::tests::FakeTailnet {
            own: vec!["100.64.0.1".parse().unwrap()],
            owner: "me@example.com".into(),
            peers: vec![(
                "127.0.0.1".parse().unwrap(),
                remote::Identity { login: "me@example.com".into(), machine: "tower".into(), tagged: false },
            )],
        };
        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: Paths::under(&root),
            data_dir,
            default_options: Some(opts),
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: Some(RemoteListen {
                settings: RemoteSettings { enabled: true, ..RemoteSettings::default() },
                tailnet: Arc::new(tailnet),
                bind: Some(vec!["127.0.0.1:0".parse().unwrap()]),
                bind_models: None,
                models_upstream: None,
            }),
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while daemon.remote_addrs().is_empty() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let addr = daemon.remote_addrs()[0];
        let machine = DaemonClient::machine(&addr.to_string()).with_timeout(Duration::from_secs(10));

        let status = machine.status().unwrap();
        let caps = status.capabilities.expect("status includes capabilities");
        assert!(!caps.has_model, "no model configured");
        assert!(caps.remote_tools, "remote tools supported");

        // 1. Read-only command succeeds in one round trip with PR_SET_NO_NEW_PRIVS.
        let ro = machine
            .run_tool(
                "run_command",
                serde_json::json!({"command": "grep NoNewPrivs /proc/self/status", "purpose": "check"}),
                Some(true),
                None,
                None,
            )
            .unwrap();
        match ro {
            RemoteToolResult::Completed { output, .. } => {
                assert_eq!(output.status, ToolStatus::Done, "{output:?}");
                assert!(output.text.contains("NoNewPrivs:\t1"), "{}", output.text);
            }
            other => panic!("expected Completed, got {other:?}"),
        }

        // 2. Disallowed tools are rejected.
        let err = machine
            .run_tool(
                "run_as_root",
                serde_json::json!({"command": "id", "purpose": "escalate"}),
                Some(true),
                None,
                None,
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains("not permitted"), "{err}");

        // 3. File write asks for approval with a diff, blocks different callers, and runs once on Allow.
        let target = root.join("created.txt");
        let pending = machine
            .run_tool(
                "write_file",
                serde_json::json!({"path": target.to_string_lossy(), "content": "mesh ready\n"}),
                Some(true),
                Some(tasuke_models::PermissionMode::Manual),
                None,
            )
            .unwrap();
        let approval_id = match pending {
            RemoteToolResult::NeedsApproval { approval_id, call, .. } => {
                match call {
                    ToolCall::WriteFile { diff, .. } => assert!(diff.contains("+mesh ready"), "{diff}"),
                    other => panic!("expected WriteFile, got {other:?}"),
                }
                approval_id
            }
            other => panic!("expected NeedsApproval, got {other:?}"),
        };
        assert!(!target.exists(), "file must not exist before approval");

        // A different origin (local socket vs remote peer) must not steal the pending token.
        let wrong_caller = daemon.client().approve_tool(&approval_id, Decision::Allow).unwrap_err().to_string();
        assert!(wrong_caller.contains("different caller"), "{wrong_caller}");
        assert!(!target.exists(), "file must still not exist after rejected approval");

        let done = machine.approve_tool(&approval_id, Decision::Allow).unwrap();
        match done {
            RemoteToolResult::Completed { output, .. } => assert_eq!(output.status, ToolStatus::Done, "{output:?}"),
            other => panic!("expected Completed, got {other:?}"),
        }
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "mesh ready\n");

        // Single-use token cannot be replayed.
        let replay = machine.approve_tool(&approval_id, Decision::Allow).unwrap_err().to_string();
        assert!(replay.contains("no pending tool approval"), "{replay}");

        // 4. Denying an approval returns Denied without touching disk.
        let blocked = root.join("denied.txt");
        let pending_deny = machine
            .run_tool(
                "write_file",
                serde_json::json!({"path": blocked.to_string_lossy(), "content": "nope\n"}),
                Some(true),
                Some(tasuke_models::PermissionMode::Manual),
                None,
            )
            .unwrap();
        let deny_id = match pending_deny {
            RemoteToolResult::NeedsApproval { approval_id, .. } => approval_id,
            other => panic!("expected NeedsApproval, got {other:?}"),
        };
        let denied = machine
            .approve_tool(&deny_id, Decision::Deny { note: Some("wrong path".into()) })
            .unwrap();
        match denied {
            RemoteToolResult::Completed { output, .. } => {
                assert_eq!(output.status, ToolStatus::Denied, "{output:?}");
                assert!(output.text.contains("wrong path"), "{}", output.text);
            }
            other => panic!("expected Completed(Denied), got {other:?}"),
        }
        assert!(!blocked.exists());

        daemon.client().shutdown().unwrap();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn daemon_voice_ptt_flows_through_koe_and_starts_voice_turn() {
        use std::io::BufRead;

        let root = temp_root("voice-ptt");
        let koe_sock = root.join("koe.sock");
        let koe_listener = UnixListener::bind(&koe_sock).unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_bg = stopped.clone();
        let koe_done = Arc::new(AtomicBool::new(false));
        let koe_done_bg = koe_done.clone();

        // Mock Koe daemon implementing Capture::{Start, Stop, Poll}.
        let koe_thread = thread::spawn(move || {
            let _ = koe_listener.set_nonblocking(true);
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !koe_done_bg.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                let Ok((mut stream, _)) = koe_listener.accept() else {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                };
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                if reader.read_line(&mut line).is_err() || line.is_empty() {
                    continue;
                }
                let val: serde_json::Value = serde_json::from_str(&line).unwrap();
                let cmd = val["capture"]["command"].as_str().unwrap_or("");
                let resp = match cmd {
                    "start" => serde_json::json!({"ok": true, "capture": {"done": false}}),
                    "stop" => {
                        stopped_bg.store(true, Ordering::SeqCst);
                        serde_json::json!({"ok": true, "capture": {"done": false}})
                    }
                    "poll" => {
                        if stopped_bg.load(Ordering::SeqCst) {
                            serde_json::json!({
                                "ok": true,
                                "capture": {
                                    "done": true,
                                    "text": "Where should I farm gold next?",
                                    "duration_ms": 1200
                                }
                            })
                        } else {
                            serde_json::json!({"ok": true, "capture": {"done": false}})
                        }
                    }
                    _ => serde_json::json!({"ok": true, "capture": {"done": true}}),
                };
                let _ = write_json_line(&mut stream, &resp);
            }
        });

        let (base_url, _) = spawn_fake_llm(vec!["Farm Scarlet Monastery for silk cloth.".into()]);
        let mut opts = Options::new(base_url, "test-model");
        opts.vision = false;
        opts.data_dir = DataDir::new(root.join("data"));

        let mut voice = VoiceConfig::default();
        voice.koe_socket = Some(koe_sock.clone());
        voice.chime.style = crate::chime::ChimeStyle::Off;
        voice.tts.backend = crate::tts::TtsBackend::Disabled;

        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: Paths::under(&root),
            data_dir: DataDir::new(root.join("data")),
            default_options: Some(opts),
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: None,
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let client = daemon.client();
        let mut sub = client.subscribe(None).unwrap();
        sub.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        client.voice_start().unwrap();
        assert_eq!(client.status().unwrap().voice_state, VoiceState::Listening);
        client.voice_toggle().unwrap(); // stops listening

        let mut states = Vec::new();
        let mut reply = String::new();
        for ev in &mut sub {
            match ev.unwrap() {
                DaemonEvent::VoiceStateChanged { state, .. } => {
                    states.push(state);
                    if state == VoiceState::Idle && !reply.is_empty() {
                        break;
                    }
                }
                DaemonEvent::TurnEvent { event: Event::TextDelta { text }, .. } => {
                    reply.push_str(&text);
                }
                _ => {}
            }
        }
        assert!(states.contains(&VoiceState::Listening), "states: {states:?}");
        assert!(states.contains(&VoiceState::Transcribing), "states: {states:?}");
        assert!(states.contains(&VoiceState::Thinking), "states: {states:?}");
        assert!(reply.contains("Scarlet Monastery"), "reply: {reply}");

        koe_done.store(true, Ordering::SeqCst);
        let _ = koe_thread.join();
        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn reload_config_updates_trigger_chime_and_accepts_chime_preview() {
        let root = temp_root("reload-chime");
        let paths = Paths::under(&root);
        let mut initial = VoiceConfig::default();
        initial.chime.style = crate::chime::ChimeStyle::Off;
        initial.tts.backend = crate::tts::TtsBackend::Disabled;
        initial.save(&paths).unwrap();

        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: paths.clone(),
            data_dir: DataDir::new(root.join("data")),
            default_options: None,
            voice: Some(initial.clone()),
            enable_voice_monitor: false,
            remote: None,
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let client = daemon.client();
        assert_eq!(client.status().unwrap().voice_trigger, crate::voice::VoiceTrigger::PushToTalk);
        client.voice_chime(ChimeKind::Start).unwrap();

        // Update config on disk to Both + Crisp chime, then reload live.
        let mut updated = initial;
        updated.trigger = crate::voice::VoiceTrigger::Both;
        updated.chime.style = crate::chime::ChimeStyle::Crisp;
        updated.chime.volume = 0.85;
        updated.save(&paths).unwrap();
        client.reload_config().unwrap();

        let st = client.status().unwrap();
        assert_eq!(st.voice_trigger, crate::voice::VoiceTrigger::Both);
        let loaded = VoiceConfig::load(&paths);
        assert_eq!(loaded.chime.style, crate::chime::ChimeStyle::Crisp);
        assert!((loaded.chime.volume - 0.85).abs() < 1e-4);

        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn set_voice_session_pins_and_clears_target_and_broadcasts_change() {
        let root = temp_root("voice-session-pin");
        let data_dir = DataDir::new(root.join("data"));
        let s1 = Session::create(&data_dir).unwrap();
        let s2 = Session::create(&data_dir).unwrap();
        let mut voice = VoiceConfig::default();
        voice.chime.style = crate::chime::ChimeStyle::Off;
        voice.tts.backend = crate::tts::TtsBackend::Disabled;

        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: Paths::under(&root),
            data_dir: data_dir.clone(),
            default_options: None,
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: None,
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let client = daemon.client();
        let mut sub = client.subscribe(None).unwrap();
        // Consume initial snapshot.
        assert_eq!(
            sub.next().unwrap().unwrap(),
            DaemonEvent::VoiceStateChanged { state: VoiceState::Idle, detail: None }
        );
        assert_eq!(sub.next().unwrap().unwrap(), DaemonEvent::VoiceSessionChanged { session_id: None });

        assert_eq!(client.status().unwrap().voice_session, None);
        client.set_voice_session(Some(s1.id().clone())).unwrap();
        assert_eq!(client.status().unwrap().voice_session, Some(s1.id().clone()));
        assert_eq!(
            sub.next().unwrap().unwrap(),
            DaemonEvent::VoiceSessionChanged { session_id: Some(s1.id().clone()) }
        );

        client.set_voice_session(Some(s2.id().clone())).unwrap();
        assert_eq!(client.status().unwrap().voice_session, Some(s2.id().clone()));
        assert_eq!(
            sub.next().unwrap().unwrap(),
            DaemonEvent::VoiceSessionChanged { session_id: Some(s2.id().clone()) }
        );

        client.set_voice_session(None).unwrap();
        assert_eq!(client.status().unwrap().voice_session, None);
        assert_eq!(sub.next().unwrap().unwrap(), DaemonEvent::VoiceSessionChanged { session_id: None });

        // Reject unknown session IDs cleanly.
        let bogus = SessionId::parse("9999999999-deadbe").unwrap();
        assert!(client.set_voice_session(Some(bogus)).is_err());

        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn push_to_talk_disables_silence_cutoff_while_wake_word_keeps_it() {
        let mut vcfg = VoiceConfig::default();
        vcfg.silence_seconds = 2.2;
        vcfg.max_seconds = 45;
        assert_eq!(voice_capture_params(&vcfg, false), (0.0, 300));
        assert_eq!(voice_capture_params(&vcfg, true), (2.2, 45));

        // End-to-end check over a fake Koe Unix control socket: `voice_toggle`
        // (push-to-talk) must send `silence_seconds: 0.0` to Koe.
        let root = temp_root("ptt-no-silence");
        let koe_sock = root.join("koe.sock");
        let listener = UnixListener::bind(&koe_sock).unwrap();
        let seen_starts: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_bg = seen_starts.clone();
        let stop_koe = Arc::new(AtomicBool::new(false));
        let stop_bg = stop_koe.clone();
        let _ = listener.set_nonblocking(true);
        let koe_thread = thread::spawn(move || {
            let mut stopped = false;
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut line = String::new();
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            continue;
                        }
                        let req: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
                        let cmd = req.pointer("/capture/command").and_then(|v| v.as_str()).unwrap_or("");
                        let resp = match cmd {
                            "start" => {
                                seen_bg.lock().unwrap().push(req["capture"].clone());
                                serde_json::json!({"ok": true, "capture": {"done": false}})
                            }
                            "stop" | "cancel" => {
                                stopped = true;
                                serde_json::json!({"ok": true, "capture": {"done": true, "text": ""}})
                            }
                            "poll" => serde_json::json!({"ok": true, "capture": {"done": stopped, "text": ""}}),
                            _ => serde_json::json!({"ok": true, "capture": {"done": true}}),
                        };
                        let mut out = serde_json::to_vec(&resp).unwrap();
                        out.push(b'\n');
                        let _ = stream.write_all(&out);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let mut voice = VoiceConfig::default();
        voice.silence_seconds = 2.2;
        voice.max_seconds = 45;
        voice.koe_socket = Some(koe_sock);
        voice.chime.style = crate::chime::ChimeStyle::Off;
        voice.tts.backend = crate::tts::TtsBackend::Disabled;

        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: Paths::under(&root),
            data_dir: DataDir::new(root.join("data")),
            default_options: None,
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: None,
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let client = daemon.client();

        client.voice_toggle().unwrap();
        client.voice_stop().unwrap();
        thread::sleep(Duration::from_millis(120));

        let starts = seen_starts.lock().unwrap();
        assert_eq!(starts.len(), 1, "expected one Koe start call: {starts:?}");
        assert_eq!(starts[0]["silence_seconds"].as_f64(), Some(0.0), "{starts:?}");
        assert_eq!(starts[0]["max_seconds"].as_u64(), Some(300), "{starts:?}");
        assert!(starts[0]["token"].as_str().unwrap_or("").starts_with("tasuke-ptt-"), "{starts:?}");

        stop_koe.store(true, Ordering::Relaxed);
        daemon.stop();
        daemon.join();
        let _ = koe_thread.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn voice_speak_returns_explicit_error_when_tts_is_muted_or_unauthenticated() {
        let root = temp_root("voice-speak-err");
        let mut voice = VoiceConfig::default();
        voice.chime.style = crate::chime::ChimeStyle::Off;
        voice.tts.backend = crate::tts::TtsBackend::Disabled;

        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: Paths::under(&root),
            data_dir: DataDir::new(root.join("data")),
            default_options: None,
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: None,
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let client = daemon.client();

        let err = client.voice_speak("Hello test").unwrap_err().to_string();
        assert!(err.contains("muted"), "expected muted error, got: {err}");

        // Switching to OpenAI Speech pointing at a local HTTP server that returns 401
        // must surface the API error instead of succeeding silently.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut tmp = [0u8; 4096];
                let _ = stream.read(&mut tmp);
                let body = r#"{"error":{"message":"Incorrect API key provided"}}"#;
                let resp = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let mut updated = VoiceConfig::default();
        updated.tts.backend = crate::tts::TtsBackend::OpenAiSpeech;
        updated.tts.openai_base_url = format!("http://{addr}/v1");
        updated.save(&Paths::under(&root)).unwrap();
        client.reload_config().unwrap();

        let err = client.voice_speak("Hello OpenAI").unwrap_err().to_string();
        // Without `pw-play` nothing ever called the server: let it go.
        let _ = std::net::TcpStream::connect(addr);
        let _ = srv.join();
        // Either `pw-play` is absent in minimal test sandboxes or the 401 body is surfaced —
        // in neither case may VoiceSpeak silently report Ok(()).
        assert!(
            err.contains("Incorrect API key") || err.contains("pw-play"),
            "expected concrete OpenAI/pw-play error, got: {err}"
        );

        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn voice_turn_approval_state_survives_tts_prompt_and_ptt_press() {
        let root = temp_root("voice-approval");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let marker = root.join("approved.txt");
        let tool_args = serde_json::to_string(&serde_json::json!({
            "command": format!("touch {}", marker.display())
        }))
        .unwrap();
        let tool_args_escaped = serde_json::to_string(&tool_args).unwrap();
        // Fake LLM: turn 1 requests `run_command` (which requires approval),
        // turn 2 returns the final spoken answer once approved.
        let srv = thread::spawn(move || {
            let mut step = 0usize;
            while step < 2 {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let Ok(n) = stream.read(&mut tmp) else { break };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        for line in String::from_utf8_lossy(&buf[..pos]).lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(he) = header_end
                        && buf.len() >= he + content_len
                    {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf[..header_end.unwrap_or(buf.len())]);
                if head.starts_with("GET /health") {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
                    continue;
                }
                if head.starts_with("GET /props") {
                    let body = r#"{"default_generation_settings":{"n_ctx":32768}}"#;
                    let _ = stream.write_all(
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes(),
                    );
                    continue;
                }
                let sse = if step == 0 {
                    format!(
                        "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"call_approve_1\",\"type\":\"function\",\"function\":{{\"name\":\"run_command\",\"arguments\":{tool_args_escaped}}}}}]}},\"finish_reason\":null}}]}}\n\n\
                         data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
                         data: [DONE]\n\n"
                    )
                } else {
                    concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Command succeeded.\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    )
                    .to_owned()
                };
                step += 1;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let mut opts = Options::new(format!("http://127.0.0.1:{}/v1", addr.port()), "test-model");
        opts.vision = false;
        opts.act = true;
        // Enable auto_approve_commands in config so we also verify wake-word turns
        // passing `auto_approve_commands: Some(false)` still demand approval!
        opts.auto_approve_commands = true;
        opts.data_dir = DataDir::new(root.join("data"));

        // Use a real fast System command so SpeechPlayer exercises `on_speaking(true/false)`
        // right as `AwaitingApproval` is active.
        let mut voice = VoiceConfig::default();
        voice.chime.style = crate::chime::ChimeStyle::Off;
        voice.tts.backend = crate::tts::TtsBackend::Command;
        voice.tts.command = vec!["sh".into(), "-c".into(), "sleep 0.05".into()];

        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: Paths::under(&root),
            data_dir: DataDir::new(root.join("data")),
            default_options: Some(opts),
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: None,
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let client = daemon.client();
        let mut sub = client.subscribe(None).unwrap();
        sub.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        let (sid, _) = client
            .start_turn(
                None,
                "Run touch marker",
                TurnSource::Voice,
                TurnOverrides { auto_approve_commands: Some(false), ..TurnOverrides::default() },
                None,
            )
            .unwrap();

        let mut saw_approval_state = false;
        let mut call_id = None;
        for ev in &mut sub {
            match ev.unwrap() {
                DaemonEvent::VoiceStateChanged { state: VoiceState::AwaitingApproval, .. } => {
                    saw_approval_state = true;
                }
                DaemonEvent::TurnEvent {
                    session_id,
                    event: Event::ToolCall { id, needs, .. },
                    ..
                } if session_id == sid
                    && matches!(needs, tasuke_agent::Approval::Ask { .. }) =>
                {
                    call_id = Some(id);
                    if saw_approval_state {
                        break;
                    }
                }
                _ => {}
            }
        }
        let call_id = call_id.expect("expected Ask tool call");
        // Wait longer than the 50 ms TTS prompt command so `on_speaking(true)` and
        // `on_speaking(false)` both fire while approval is pending.
        thread::sleep(Duration::from_millis(200));
        assert_eq!(
            client.status().unwrap().voice_state,
            VoiceState::AwaitingApproval,
            "TTS speaking the approval prompt must not overwrite AwaitingApproval"
        );

        // A late-opening GUI subscribing while approval is pending must immediately receive
        // AwaitingApproval + detail, SessionUpdated { running: true }, and the pending ToolCall.
        let mut late_sub = client.subscribe(None).unwrap();
        late_sub.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        match late_sub.next_event().unwrap().unwrap() {
            DaemonEvent::VoiceStateChanged { state: VoiceState::AwaitingApproval, detail } => {
                assert!(
                    detail.as_deref().is_some_and(|d| d.contains("open Tasuke to approve")),
                    "unexpected detail: {detail:?}"
                );
            }
            other => panic!("expected VoiceStateChanged(AwaitingApproval), got {other:?}"),
        }
        assert_eq!(
            late_sub.next_event().unwrap().unwrap(),
            DaemonEvent::VoiceSessionChanged { session_id: Some(sid.clone()) }
        );
        assert_eq!(
            late_sub.next_event().unwrap().unwrap(),
            DaemonEvent::SessionUpdated { session_id: sid.clone(), running: true }
        );
        match late_sub.next_event().unwrap().unwrap() {
            DaemonEvent::TurnEvent { session_id, event: Event::ToolCall { id, needs, .. }, .. } => {
                assert_eq!(session_id, sid);
                assert_eq!(id, call_id);
                assert!(matches!(needs, tasuke_agent::Approval::Ask { .. }));
            }
            other => panic!("expected pending ToolCall replay, got {other:?}"),
        }
        drop(late_sub);

        // Pressing push-to-talk during pending approval must NOT cancel the turn.
        let ptt_err = client.voice_start().unwrap_err().to_string();
        assert!(ptt_err.contains("approval"), "expected approval hint, got: {ptt_err}");
        assert_eq!(client.status().unwrap().voice_state, VoiceState::AwaitingApproval);
        assert_eq!(client.status().unwrap().active_turns, 1);

        // Approving transitions out of AwaitingApproval and finishes cleanly.
        client.decide(sid.clone(), call_id, tasuke_agent::Decision::Allow).unwrap();
        let mut saw_thinking_after = false;
        let mut finished = false;
        for ev in &mut sub {
            match ev.unwrap() {
                DaemonEvent::VoiceStateChanged { state: VoiceState::Thinking, .. } => {
                    saw_thinking_after = true;
                }
                DaemonEvent::TurnEvent {
                    session_id,
                    event: Event::TurnFinished { reason: FinishReason::Answered, .. },
                    ..
                } if session_id == sid => {
                    finished = true;
                }
                DaemonEvent::SessionUpdated { session_id, running: false } if session_id == sid && finished => {
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_thinking_after, "approving must return voice state to Thinking");
        assert!(finished);

        let _ = srv.join();
        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn pinned_voice_session_is_preserved_when_busy_and_voice_turns_do_not_overlap() {
        let root = temp_root("voice-pin-overlap");
        let data_dir = DataDir::new(root.join("data"));
        let pinned = Session::create(&data_dir).unwrap();
        let explicit = Session::create(&data_dir).unwrap();

        // Fake LLM whose first reply pauses until released so we can test overlap rejection.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let release = Arc::new(AtomicBool::new(false));
        let release_bg = release.clone();
        let srv = thread::spawn(move || {
            let mut served = 0usize;
            while served < 2 {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut tmp = [0u8; 4096];
                let n = stream.read(&mut tmp).unwrap_or(0);
                let head = String::from_utf8_lossy(&tmp[..n]);
                if head.starts_with("GET /health") {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
                    continue;
                }
                if head.starts_with("GET /props") {
                    let body = r#"{"default_generation_settings":{"n_ctx":32768}}"#;
                    let _ = stream.write_all(
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes(),
                    );
                    continue;
                }
                if served == 0 {
                    let deadline = std::time::Instant::now() + Duration::from_secs(5);
                    while !release_bg.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                        thread::sleep(Duration::from_millis(15));
                    }
                }
                served += 1;
                let sse = concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Done.\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let mut opts = Options::new(format!("http://127.0.0.1:{}/v1", addr.port()), "test-model");
        opts.vision = false;
        opts.data_dir = data_dir.clone();
        let mut voice = VoiceConfig::default();
        voice.chime.style = crate::chime::ChimeStyle::Off;
        voice.tts.backend = crate::tts::TtsBackend::Disabled;

        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: Paths::under(&root),
            data_dir: data_dir.clone(),
            default_options: Some(opts),
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: None,
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let client = daemon.client();

        // Pin `pinned` and hold its session lock (simulating an in-process GUI turn).
        client.set_voice_session(Some(pinned.id().clone())).unwrap();
        let _gui_lock = pinned.try_lock_turn().unwrap().expect("acquired GUI turn lock");

        // Starting a voice turn falls back to a temporary session WITHOUT overwriting the pin.
        let (temp_sid, _) = client
            .start_turn(None, "First voice prompt", TurnSource::Voice, TurnOverrides::default(), None)
            .unwrap();
        assert_ne!(&temp_sid, pinned.id());
        assert_eq!(
            client.status().unwrap().voice_session.as_ref(),
            Some(pinned.id()),
            "fallback voice turn must not silently overwrite explicit voice_session pin"
        );

        // A second concurrent voice turn must be rejected instead of interleaving audio.
        let overlap_err = client
            .start_turn(None, "Second overlapping voice prompt", TurnSource::Voice, TurnOverrides::default(), None)
            .unwrap_err()
            .to_string();
        assert!(overlap_err.contains("Already answering"), "got: {overlap_err}");

        // Release first turn and wait for it to finish.
        release.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while client.status().unwrap().active_turns > 0 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }

        // Explicit `--voice --session <other>` also must not overwrite the pin.
        let (exp_sid, _) = client
            .start_turn(Some(explicit.id().clone()), "Explicit voice prompt", TurnSource::Voice, TurnOverrides::default(), None)
            .unwrap();
        assert_eq!(&exp_sid, explicit.id());
        assert_eq!(client.status().unwrap().voice_session.as_ref(), Some(pinned.id()));

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while client.status().unwrap().active_turns > 0 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        let _ = srv.join();
        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn end_to_end_wake_word_pipeline_runs_one_shot_and_two_step_voice_turns() {
        let root = temp_root("e2e-wake");
        let data_dir = DataDir::new(root.join("data"));
        let voice_dir = root.join("run/voice");
        fs::create_dir_all(&voice_dir).unwrap();
        let koe_sock = root.join("koe.sock");
        let koe_listener = UnixListener::bind(&koe_sock).unwrap();

        let (base_url, seen_llm) = spawn_fake_llm(vec![
            "Disk looks healthy.".into(),
            "It is sunny and 72.".into(),
        ]);

        let koe_prompts = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let koe_prompts_bg = koe_prompts.clone();
        let koe_started_followup = Arc::new(Mutex::new(Vec::<f64>::new()));
        let koe_followup_bg = koe_started_followup.clone();
        let koe_done = Arc::new(AtomicBool::new(false));
        let koe_done_bg = koe_done.clone();

        let koe_thread = thread::spawn(move || {
            let _ = koe_listener.set_nonblocking(true);
            let mut transcribe_queue = std::collections::VecDeque::from([
                (None, Some("no speech recognized".to_owned())),
                (Some("Hey Tassuke, check disk usage.".to_owned()), None),
                (Some("Hey Taseke.".to_owned()), None),
            ]);
            let mut pending: std::collections::HashMap<String, (Option<String>, Option<String>)> =
                std::collections::HashMap::new();
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            while !koe_done_bg.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                let Ok((mut stream, _)) = koe_listener.accept() else {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                };
                let mut line = String::new();
                if BufReader::new(&stream).read_line(&mut line).is_err() {
                    continue;
                }
                let Ok(req) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                let cap = &req["capture"];
                let cmd = cap["command"].as_str().unwrap_or("");
                let tok = cap["token"].as_str().unwrap_or("").to_owned();
                let resp = match cmd {
                    "transcribe-pcm" => {
                        koe_prompts_bg
                            .lock()
                            .unwrap()
                            .push(cap.get("prompt").and_then(|v| v.as_str()).map(str::to_owned));
                        if let Some(res) = transcribe_queue.pop_front() {
                            pending.insert(tok, res);
                        }
                        serde_json::json!({ "version": 1, "ok": true, "capture": { "done": false } })
                    }
                    "start" => {
                        let sil = cap["silence_seconds"].as_f64().unwrap_or(-1.0);
                        koe_followup_bg.lock().unwrap().push(sil);
                        pending.insert(tok, (Some("What is the weather?".to_owned()), None));
                        serde_json::json!({ "version": 1, "ok": true, "capture": { "done": false } })
                    }
                    "poll" => {
                        let (text, err) = pending.remove(&tok).unwrap_or((None, None));
                        serde_json::json!({
                            "version": 1,
                            "ok": true,
                            "capture": { "done": true, "text": text, "error": err }
                        })
                    }
                    _ => serde_json::json!({ "version": 1, "ok": true, "capture": { "done": true } }),
                };
                let _ = writeln!(stream, "{resp}");
            }
        });

        let mut opts = Options::new(base_url, "test-model");
        opts.vision = false;
        opts.data_dir = data_dir.clone();
        opts.act = true;
        opts.auto_approve_commands = true;

        let mut voice = VoiceConfig::default();
        voice.trigger = crate::voice::VoiceTrigger::Both;
        voice.wake_phrases = vec!["hey tasuke".into()];
        voice.speech_threshold = 0.02;
        voice.silence_seconds = 0.5;
        voice.koe_socket = Some(koe_sock.clone());
        voice.chime.style = crate::chime::ChimeStyle::Off;
        voice.tts.backend = crate::tts::TtsBackend::Disabled;

        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: Paths::under(&root),
            data_dir: data_dir.clone(),
            default_options: Some(opts),
            voice: Some(voice.clone()),
            enable_voice_monitor: false,
            remote: None,
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let client = daemon.client();

        // Build 3 raw 16 kHz mono s16 PCM utterances (ambient noise, one-shot wake, bare wake).
        let chunk_samples = crate::voice::AUDIO_RATE / 50;
        let quiet: Vec<u8> = (0..chunk_samples).flat_map(|_| 40_i16.to_ne_bytes()).collect();
        let loud: Vec<u8> =
            (0..chunk_samples).flat_map(|i| if i % 2 == 0 { 6000_i16 } else { -6000_i16 }.to_ne_bytes()).collect();
        let mut pcm_stream = Vec::new();
        for _ in 0..3 {
            for _ in 0..20 {
                pcm_stream.extend_from_slice(&quiet);
            }
            for _ in 0..25 {
                pcm_stream.extend_from_slice(&loud);
            }
            for _ in 0..35 {
                pcm_stream.extend_from_slice(&quiet);
            }
        }

        let koe = KoeClient::new(&koe_sock);
        let seq = AtomicU64::new(1);
        let stop = Arc::new(AtomicBool::new(false));
        let healthy = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(AtomicBool::new(false));
        let inner = daemon.inner.clone();
        let phrases = voice.wake_phrases.clone();

        crate::voice::run_wake_monitor_stream(
            std::io::Cursor::new(pcm_stream),
            &voice,
            &koe,
            &voice_dir,
            &seq,
            &stop,
            &healthy,
            &shutdown,
            &|| false,
            &move || phrases.clone(),
            &|| None,
            &move |cmd, frame_id| {
                dispatch_wake_utterance(&inner, cmd, frame_id);
                // Wait for the spawned turn or follow-up capture to settle before feeding the next utterance.
                let settle = std::time::Instant::now() + Duration::from_secs(5);
                while std::time::Instant::now() < settle {
                    let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.active_turns.is_empty() && st.active_voice_capture.is_none() && st.voice_state == VoiceState::Idle {
                        break;
                    }
                    drop(st);
                    thread::sleep(Duration::from_millis(20));
                }
            },
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if seen_llm.lock().unwrap().len() >= 2 && client.status().unwrap().active_turns == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }

        assert!(healthy.load(Ordering::SeqCst), "wake monitor must remain healthy after 'no speech recognized'");
        assert_eq!(
            *koe_prompts.lock().unwrap(),
            vec![Some("Tasuke".into()), Some("Tasuke".into()), Some("Tasuke".into())]
        );
        let followups = koe_started_followup.lock().unwrap().clone();
        assert_eq!(followups.len(), 1, "bare wake must trigger one follow-up Koe capture");
        assert!((followups[0] - 0.5).abs() < 0.01, "follow-up wake capture must keep silence auto-stop");

        let llm_reqs = seen_llm.lock().unwrap();
        assert_eq!(llm_reqs.len(), 2, "expected one-shot + two-step wake turns, got {llm_reqs:?}");
        let req0 = llm_reqs[0].to_string();
        let req1 = llm_reqs[1].to_string();
        assert!(req0.contains("check disk usage."), "first wake turn missing stripped prompt: {req0}");
        assert!(req1.contains("What is the weather?"), "second two-step wake turn missing follow-up prompt: {req1}");

        koe_done.store(true, Ordering::SeqCst);
        let _ = koe_thread.join();
        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn get_usage_and_get_limits_round_trip_over_socket() {
        let root = std::env::temp_dir().join(format!("tasuke-daemon-usage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let socket = root.join("agent.sock");
        let data_dir = DataDir::new(root.join("data"));
        fs::create_dir_all(data_dir.path()).unwrap();

        let snap = tasuke_models::RateLimitSnapshot {
            provider: tasuke_models::CloudProvider::Google,
            auth_kind: tasuke_models::LimitAuthKind::Acp,
            account_key: "antigravity".into(),
            account_label: Some("Antigravity".into()),
            source: Some("Antigravity CLI".into()),
            plan: None,
            note: None,
            windows: vec![tasuke_models::RateLimitWindow {
                id: "gemini-5h".into(),
                label: "Gemini · 5-hour".into(),
                utilization: 0.25,
                remaining: None,
                limit: None,
                resets_at: Some(tasuke_models::limits::now_unix() + 3600),
                status: tasuke_models::LimitStatus::Allowed,
                is_using_overage: false,
                detail: None,
            }],
            observed_at: tasuke_models::limits::now_unix(),
        };
        tasuke_models::RateLimitStore::record(&data_dir.path().join("limits.json"), snap.clone()).unwrap();

        let mut cfg = DaemonConfig::user();
        cfg.socket = socket.clone();
        cfg.data_dir = data_dir;
        cfg.voice = None;
        cfg.enable_voice_monitor = false;
        cfg.remote = None;

        let daemon = DaemonHandle::start(cfg).unwrap();
        let client = daemon.client();

        let report = client.get_usage(tasuke_models::UsageRange::Days7).unwrap();
        assert_eq!(report.range, tasuke_models::UsageRange::Days7);
        assert_eq!(report.totals.turns, 0);

        let (store, outcomes) = client.get_limits(false).unwrap();
        assert!(outcomes.is_empty());
        assert_eq!(store.snapshots, vec![snap]);

        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn shared_models_proxy_routes_agent_turn_across_fleet_bridge_and_blocks_transitive_hop() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let root = temp_root("shared-models");
        let paths = Paths::under(&root);
        fs::create_dir_all(paths.api_key_file().parent().unwrap()).unwrap();
        fs::write(paths.api_key_file(), "peer-local-secret-99\n").unwrap();

        // Mock loopback llama-server router verifying bearer token injection.
        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream_addr = upstream.local_addr().unwrap();
        let seen_auth = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let seen_auth_bg = seen_auth.clone();
        thread::spawn(move || {
            for mut sock in upstream.incoming().flatten() {
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    continue;
                }
                let mut auth = None;
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        match k.trim().to_ascii_lowercase().as_str() {
                            "authorization" => auth = Some(v.trim().to_owned()),
                            "content-length" => len = v.trim().parse().unwrap_or(0),
                            _ => {}
                        }
                    }
                }
                let mut body = vec![0u8; len];
                if len > 0 {
                    let _ = reader.read_exact(&mut body);
                }
                seen_auth_bg.lock().unwrap().push(auth);
                let target = req_line.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
                let resp = if target == "GET /models" {
                    let json = r#"{"data":[{"id":"gemma-4-31b","status":{"value":"loaded","failed":false}}]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                        json.len()
                    )
                } else if target.starts_with("GET /props") {
                    let json = r#"{"default_generation_settings":{"n_ctx":32768}}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                        json.len()
                    )
                } else {
                    let sse = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello from 5090!\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n",
                    );
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                        sse.len()
                    )
                };
                let _ = sock.write_all(resp.as_bytes());
                let _ = sock.flush();
            }
        });

        let tailnet = remote::tests::FakeTailnet {
            own: vec!["100.64.0.1".parse().unwrap()],
            owner: "me@example.com".into(),
            peers: vec![(
                "127.0.0.1".parse().unwrap(),
                remote::Identity { login: "me@example.com".into(), machine: "laptop".into(), tagged: false },
            )],
        };
        let mut voice = VoiceConfig::default();
        voice.tts.backend = crate::tts::TtsBackend::Disabled;
        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: paths.clone(),
            data_dir: DataDir::new(root.join("data")),
            default_options: None,
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: Some(RemoteListen {
                settings: RemoteSettings { enabled: true, share_models: true, ..RemoteSettings::default() },
                tailnet: Arc::new(tailnet),
                bind: Some(vec!["127.0.0.1:0".parse().unwrap()]),
                bind_models: Some(vec!["127.0.0.1:0".parse().unwrap()]),
                models_upstream: Some(upstream_addr),
            }),
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while (daemon.remote_addrs().is_empty() || daemon.model_proxy_addrs().is_empty()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let remote_addr = daemon.remote_addrs()[0];
        let proxy_port = daemon.model_proxy_addrs()[0].port();

        let status = DaemonClient::machine(&remote_addr.to_string()).status().unwrap();
        let caps = status.capabilities.unwrap();
        assert_eq!(caps.shared_models_port, Some(proxy_port));
        assert_eq!(caps.shared_models.len(), 1);
        assert_eq!(caps.shared_models[0].id, "gemma-4-31b");
        assert!(caps.shared_models[0].loaded);

        let mut client_cfg = ModelsConfig::default();
        client_cfg.other.insert(
            "remote".into(),
            toml::Value::Table(
                [(
                    "machines".into(),
                    toml::Value::Table(
                        [("sekka-5090".into(), toml::Value::String(remote_addr.to_string()))].into_iter().collect(),
                    ),
                )]
                .into_iter()
                .collect(),
            ),
        );
        let client_paths = Paths::under(&root.join("client"));
        fs::create_dir_all(&client_paths.config_dir).unwrap();
        client_cfg.save(&client_paths).unwrap();

        let fleet = Arc::new(crate::fleet::DaemonFleetBridge::from_paths(&client_paths));
        let mut opts = Options::new("http://127.0.0.1:1/v1", "gemma-4-31b");
        opts.data_dir = DataDir::new(root.join("client-data"));
        opts.use_peer_model("sekka-5090", "gemma-4-31b");
        opts.fleet = Some(fleet);
        opts.act = false;

        let session = Session::create(&opts.data_dir).unwrap();
        let handle = Agent::start(&session, "say hi", opts);
        let mut text = String::new();
        let mut finished = false;
        let mut started_host = None;
        for ev in handle.events() {
            match ev {
                Event::TurnStarted { host, .. } => started_host = host,
                Event::TextDelta { text: d } => text.push_str(&d),
                Event::TurnFinished { .. } => {
                    finished = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(finished);
        assert_eq!(started_host.as_deref(), Some("sekka-5090"));
        assert!(text.contains("Hello from 5090!"), "{text}");

        // Every upstream request received the host's injected local token.
        let auths = seen_auth.lock().unwrap();
        assert!(!auths.is_empty());
        assert!(auths.iter().all(|a| a.as_deref() == Some("Bearer peer-local-secret-99")), "{auths:?}");

        // Non-transitivity guard clears model_host and fleet on remote turns.
        let mut ov = TurnOverrides { model_host: Some("peer-c".into()), ..TurnOverrides::default() };
        remote::restrict_overrides(&mut ov);
        assert!(ov.model_host.is_none());
        let mut ro = Options::new("http://127.0.0.1:8737/v1", "gemma-4-31b");
        ro.model_host = Some("peer-c".into());
        remote::restrict_options(&mut ro);
        assert!(ro.model_host.is_none());
        assert!(ro.fleet.is_none());

        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn thin_client_overrides_and_status_flag_work_over_cloud_config() {
        let root = std::env::temp_dir().join(format!("tasuke-daemon-thin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = Paths::under(&root);
        fs::create_dir_all(&paths.config_dir).unwrap();
        let data_dir = DataDir::new(root.join("data"));
        let socket = root.join("d.sock");

        let mut base = Options::new("http://127.0.0.1:8737/v1", "gemini-4-neon-high");
        base.use_cloud(tasuke_models::CloudProvider::Google, "gemini-4-neon-high");
        let daemon = DaemonHandle::start(DaemonConfig {
            socket: socket.clone(),
            paths: paths.clone(),
            data_dir: data_dir.clone(),
            default_options: Some(base),
            voice: Some(VoiceConfig::default()),
            enable_voice_monitor: false,
            remote: None,
        })
        .unwrap();

        let status = DaemonClient::new(&socket).status().unwrap();
        assert!(status.thin_client_turns);

        let att = tasuke_agent::Attachment {
            path: root.join("pic.png"),
            name: "pic.png".into(),
            mime: "image/png".into(),
            bytes: 10,
        };
        let ov = TurnOverrides {
            model: Some("gemma-4-12b".into()),
            model_host: Some("sekka-5090".into()),
            thinking_effort: Some(tasuke_models::ThinkingEffort::Low),
            attachments: vec![att.clone()],
            ..TurnOverrides::default()
        };
        let resolved = daemon.inner.resolve_options(TurnSource::Chat, &ov);
        assert_eq!(resolved.model, "gemma-4-12b");
        assert_eq!(resolved.model_host.as_deref(), Some("sekka-5090"));
        assert!(resolved.provider.is_none());
        assert_eq!(resolved.thinking_effort, Some(tasuke_models::ThinkingEffort::Low));
        assert_eq!(resolved.attachments, vec![att]);

        let mut remote_ov = ov.clone();
        remote::restrict_overrides(&mut remote_ov);
        assert!(remote_ov.model_host.is_none());
        assert!(remote_ov.attachments.is_empty());

        let cloud_ov = TurnOverrides {
            provider: Some(tasuke_models::CloudProvider::Anthropic),
            model: Some("claude-sonnet-5".into()),
            model_host: Some("sekka-5090".into()),
            ..TurnOverrides::default()
        };
        let resolved_cloud = daemon.inner.resolve_options(TurnSource::Chat, &cloud_ov);
        assert_eq!(resolved_cloud.provider, Some(tasuke_models::CloudProvider::Anthropic));
        assert_eq!(resolved_cloud.model, "claude-sonnet-5");
        assert!(resolved_cloud.model_host.is_none());

        assert!(remote::permitted(&Request::SetTurnMode {
            session_id: SessionId::parse("s1").unwrap(),
            act: true,
            permission_mode: tasuke_models::PermissionMode::Auto,
        })
        .is_ok());

        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn daemon_serves_get_telemetry_over_socket() {
        let root = std::env::temp_dir().join(format!("tasuke-daemon-telemetry-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = Paths::under(&root);
        fs::create_dir_all(&paths.config_dir).unwrap();
        let data_dir = DataDir::new(root.join("data"));
        let socket = root.join("d.sock");

        let daemon = DaemonHandle::start(DaemonConfig {
            socket: socket.clone(),
            paths: paths.clone(),
            data_dir: data_dir.clone(),
            default_options: None,
            voice: Some(VoiceConfig::default()),
            enable_voice_monitor: false,
            remote: None,
        })
        .unwrap();

        let snap = DaemonClient::new(&socket).get_telemetry(false).unwrap();
        assert!(snap.collected_at_ms > 0);
        assert!(snap.cpu.threads > 0);
        assert!(snap.memory.is_some());
        assert!(snap.uptime_secs.is_some());

        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn starting_a_new_turn_with_project_override_persists_project_and_broadcasts_it() {
        let root = temp_root("start-turn-project");
        let (base_url, _seen) = spawn_fake_llm(vec!["Done.".into()]);
        let data_dir = DataDir::new(root.join("data"));
        let mut opts = Options::new(base_url, "test-model");
        opts.data_dir = data_dir.clone();
        let mut voice = VoiceConfig::default();
        voice.tts.backend = crate::tts::TtsBackend::Disabled;
        let daemon = DaemonHandle::start(DaemonConfig {
            socket: root.join("agent.sock"),
            paths: Paths::under(&root),
            data_dir: data_dir.clone(),
            default_options: Some(opts),
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: None,
        })
        .unwrap();

        let client = daemon.client();
        let mut sub = client.subscribe(None).unwrap();
        sub.set_read_timeout(Some(Duration::from_secs(10))).unwrap();

        let overrides = TurnOverrides { project: Some("Tasuke".into()), ..TurnOverrides::default() };
        let (sid, _) = client.start_turn(None, "check project", TurnSource::Chat, overrides, None).unwrap();

        let mut saw_project_event = false;
        let mut loaded_project_at_update = None;
        loop {
            match sub.next_event().unwrap().unwrap() {
                DaemonEvent::SessionUpdated { session_id, running: true } if session_id == sid => {
                    loaded_project_at_update = Session::load(&data_dir, &sid).ok().and_then(|s| s.project().map(str::to_owned));
                }
                DaemonEvent::SessionProjectChanged { session_id, project_id } if session_id == sid => {
                    assert_eq!(project_id.as_deref(), Some("tasuke"));
                    saw_project_event = true;
                }
                DaemonEvent::TurnEvent { session_id, event: Event::TurnFinished { .. }, .. } if session_id == sid => {
                    break;
                }
                _ => {}
            }
        }

        let loaded = Session::load(&data_dir, &sid).unwrap();
        assert_eq!(loaded.project(), Some("tasuke"), "session on disk must persist normalized project");
        assert_eq!(loaded_project_at_update.as_deref(), Some("tasuke"), "project must be on disk before SessionUpdated");
        assert!(saw_project_event, "daemon must broadcast SessionProjectChanged when assigning project");

        client.shutdown().unwrap();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }
}

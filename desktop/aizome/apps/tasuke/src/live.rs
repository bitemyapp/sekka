//! The window on this computer: Tasuke's agent (`tasuke-agent`) runs each
//! turn on its own thread and wakes the window through the handle's waker;
//! its events are mapped into the window's ([`map`]). Conversations and
//! memory are read from the agent's files, models from `tasuke-models`.
//!
//! What the window assumes of the agent: every turn ends with
//! `TurnFinished` (or `Error`), a call that asks waits for `decide` with
//! its id, and `cancel` ends a turn that is waiting or running.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::TryRecvError;

use aizome_kit::MsgSender;
use aizome_kit::prelude::*;
use tasuke_agent as agent;
use tasuke_models::{
    ApiKey, Catalog, CloudProvider, Config, DownloadEvent, Entry, Hardware, ModelId, Paths, Preferences, Store, secrets,
};

use crate::agent::{Approval, Decision, Event, FinishReason, Level, Outcome, ToolCall, ToolOutput, Usage};
use crate::app::{
    Account, Backend, Chip, ConvId, DownloadNews, MachineEntry, MachinesSnapshot, MachinesTelemetryUpdate, ModelState,
    Msg, Note, ProjectItem, ProjectPathItem, RemoteConv, RemoteSessionItem, SnapshotItem, StateItem, TableItem, Tasuke,
    Turn, VoicePanel, VoiceStatus,
};
use crate::memory::{BackupsRead, Cell, Contents, Row, Rows};
use crate::models::{Install, install_of};
use crate::transcript::{Millis, Transcript};

/// Handle owning the cancellation flag for one persistent peer daemon subscription thread.
pub struct PeerSub {
    pub address: String,
    pub stop: Arc<AtomicBool>,
}

impl Drop for PeerSub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Where Tasuke's files are.
pub struct Env {
    pub data: agent::DataDir,
    pub paths: Paths,
    /// The model server, as the settings place it.
    server: tasuke_models::Server,
}

impl Env {
    pub fn new() -> Env {
        let paths = Paths::from_env();
        let config = Config::load(&paths).unwrap_or_default();
        Env { data: agent::DataDir::user(), server: tasuke_models::Server::new(&paths, &config), paths }
    }

    pub fn server(&self) -> tasuke_models::Server {
        self.server.clone()
    }

    pub fn store(&self) -> Store {
        Store::from_paths(&self.paths)
    }

    fn config(&self) -> Config {
        Config::load(&self.paths).unwrap_or_default()
    }

    fn load_config_checked(&self) -> Result<Config, String> {
        Config::load(&self.paths)
            .map_err(|e| format!("Refusing to overwrite malformed {}: {e}", self.paths.config_file().display()))
    }
}

impl Default for Env {
    fn default() -> Env {
        Env::new()
    }
}

/// A turn of the real agent.
pub struct Live {
    handle: agent::TurnHandle,
}

impl Live {
    pub fn set_command_mode(&self, act: bool, mode: tasuke_models::PermissionMode) {
        self.handle.control().set_command_mode(act, mode);
    }

    /// The events that arrived, in the window's terms.
    pub fn drain(&self) -> Vec<Event> {
        let mut out = Vec::new();
        loop {
            match self.handle.events().try_recv() {
                Ok(e) => out.push(map(e)),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // The turn's thread ended; a turn that didn't say so
                    // still ends.
                    if !out.iter().any(|e| matches!(e, Event::TurnFinished { .. } | Event::Error { .. }))
                        && self.handle.is_finished()
                    {
                        out.push(Event::TurnFinished {
                            resolved_model: None,
                            reason: FinishReason::Failed,
                            usage: Usage::default(),
                            decode_tps: None,
                        });
                    }
                    break;
                }
            }
        }
        out
    }

    pub fn decide(&self, call: &str, d: Decision) {
        let d = match d {
            Decision::Allow => agent::Decision::Allow,
            Decision::Deny { note } => agent::Decision::Deny { note },
        };
        self.handle.decide(&agent::CallId::new(call), d);
    }

    pub fn cancel(&self) {
        self.handle.cancel();
    }
}

/// An agent event as the window has it.
pub fn map(e: agent::Event) -> Event {
    match e {
        agent::Event::TurnStarted { turn, provider, model, host } => Event::TurnStarted {
            turn: turn.0,
            model: model.map(|id| match (provider, host) {
                (Some(provider), _) => crate::app::ModelChoice::Cloud(tasuke_models::CloudModelRef { provider, id }),
                (None, Some(host)) => crate::app::ModelChoice::Peer { host, id: ModelId::new(id) },
                (None, None) => crate::app::ModelChoice::Local(ModelId::new(id)),
            }),
        },
        agent::Event::ReasoningDelta { text } => Event::ReasoningDelta { text },
        agent::Event::TextDelta { text } => Event::TextDelta { text },
        agent::Event::ToolCall { id, call, needs } => {
            // A call the agent couldn't read is shown as such, naming the
            // tool the model asked for.
            let name = match &call {
                agent::ToolCall::Invalid { .. } => "invalid".to_owned(),
                c => c.tool_name().to_owned(),
            };
            let args = serde_json::to_value(&call).unwrap_or_default();
            let needs = match needs {
                agent::Approval::None => Approval::None,
                agent::Approval::Ask { reason } => Approval::Ask { reason },
                agent::Approval::AskRoot { reason } => Approval::AskRoot { reason },
                agent::Approval::Refused { reason } => Approval::Refused { reason },
            };
            Event::ToolCall { id: id.as_str().to_owned(), call: ToolCall::new(&name, args), needs }
        }
        agent::Event::ToolStarted { id } => Event::ToolStarted { id: id.as_str().to_owned() },
        agent::Event::ToolOutput { id, output } => {
            let outcome = match output.status {
                agent::ToolStatus::Done => Outcome::Ran,
                agent::ToolStatus::Failed => Outcome::Failed,
                agent::ToolStatus::Denied => Outcome::Denied,
                agent::ToolStatus::Refused => Outcome::Refused,
                agent::ToolStatus::TimedOut => Outcome::TimedOut,
                agent::ToolStatus::Cancelled => Outcome::Cancelled,
            };
            Event::ToolOutput {
                id: id.as_str().to_owned(),
                output: ToolOutput {
                    outcome,
                    text: output.text,
                    truncated: output.truncated,
                    exit: output.exit_code,
                    image: output.image,
                },
            }
        }
        agent::Event::MemoryChanged => Event::MemoryChanged,
        agent::Event::Notice { level, text } => Event::Notice {
            level: match level {
                agent::Level::Info => Level::Info,
                agent::Level::Warning => Level::Warning,
            },
            text,
        },
        agent::Event::UsageUpdate { usage } => Event::UsageUpdate { usage: map_usage(usage) },
        agent::Event::RateLimitUpdated { snapshot } => Event::RateLimitUpdated { snapshot },
        agent::Event::TurnFinished { reason, usage, decode_tps, resolved_model } => Event::TurnFinished {
            resolved_model,
            reason: match reason {
                agent::FinishReason::Answered => FinishReason::Done,
                agent::FinishReason::Length => FinishReason::Length,
                agent::FinishReason::StepBudget => FinishReason::StepBudget,
                agent::FinishReason::TimeLimit => FinishReason::TimeLimit,
                agent::FinishReason::Cancelled => FinishReason::Cancelled,
                agent::FinishReason::Failed => FinishReason::Failed,
            },
            usage: map_usage(usage),
            decode_tps,
        },
        agent::Event::Error { text, retryable } => Event::Error { text, retryable },
    }
}

fn map_usage(usage: agent::Usage) -> Usage {
    Usage {
        prompt_tokens: usage.prompt_tokens.0,
        cached_tokens: usage.cached_tokens.0,
        cache_write_tokens: usage.cache_write_tokens.0,
        completion_tokens: usage.completion_tokens.0,
        max_prompt_tokens: usage.max_prompt_tokens.0,
        context_window: usage.context_window.map(|t| t.0),
        requests: usage.requests,
        tool_calls: usage.tool_calls,
        llm_seconds: usage.llm_seconds,
    }
}

fn millis(t: agent::Timestamp) -> Millis {
    t.0 as Millis * 1000
}

/// The settings and which models are downloaded: a small file and a few
/// `stat`s, all the window needs to open. Conversations and notes are read
/// after it opens ([`launched`]).
pub fn load(t: &mut Tasuke) {
    let Backend::Live(env) = &t.backend else { return };
    let config = env.config();
    t.models.prefs = config.recommend.clone();
    t.collapsed_projects = config
        .other
        .get("window")
        .and_then(|w| w.get("collapsed_projects"))
        .and_then(|v| v.clone().try_into().ok())
        .unwrap_or_default();
    t.completed_open = config
        .other
        .get("window")
        .and_then(|w| w.get("completed_open"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);
    t.models.recent_models = config
        .other
        .get("window")
        .and_then(|w| w.get("recent_models"))
        .and_then(|v| v.clone().try_into().ok())
        .unwrap_or_default();
    t.models.recent_models.truncate(4);
    t.models.title_model = config
        .other
        .get("window")
        .and_then(|w| w.get("title_model"))
        .and_then(|v| v.clone().try_into().ok());
    let peer_host = config
        .model
        .host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && config.model.provider.is_none())
        .map(str::to_owned);
    t.models.in_use = config.model.id.clone().filter(|_| config.model.provider.is_none());
    t.models.peer_host = peer_host.clone();
    t.models.idle_minutes = config.server.idle_minutes;
    t.models.speeds = tasuke_models::Speeds::load(&tasuke_models::Speeds::path(&env.paths));
    t.models.rate_limits = tasuke_models::RateLimitStore::load(&env.paths.limits_file());
    t.models.server = "Looking…".to_owned();
    let catalog: &Catalog = &t.models.catalog;
    let store = env.store();
    for e in &catalog.models {
        t.models.installs.insert(e.id.clone(), install_of(store.state(e)));
    }
    let name = t.models.in_use.as_ref().and_then(|id| catalog.get(id)).map(|e| e.name.clone());
    let installed =
        t.models.in_use.as_ref().is_some_and(|id| matches!(t.models.installs.get(id), Some(Install::Installed)));
    t.chip = if peer_host.is_some() {
        let fallback = t.models.in_use.as_ref().map(|id| id.0.clone()).unwrap_or_default();
        Chip { name: name.unwrap_or(fallback), state: ModelState::Peer }
    } else {
        Chip {
            name: name.unwrap_or_default(),
            state: if installed { ModelState::Asleep } else { ModelState::Missing },
        }
    };
    // A cloud model: its account is looked up once the window is open.
    t.models.effort = config.model.effort;
    if let (Some(p), Some(id)) = (config.model.provider, config.model.id.clone()) {
        let r = tasuke_models::CloudModelRef { provider: p, id: id.0 };
        t.chip = Chip { name: t.models.cloud_name(&r), state: ModelState::Cloud(p) };
        t.models.cloud = Some(r);
    }
    if t.chip.state == ModelState::Missing && t.models.in_use.is_none() {
        t.first_run = Some(crate::app::FirstRun::Looking);
    }
    t.voice = load_voice_panel(&env.paths, &config);
    t.tools_panel = crate::app::ToolsPanel::from_config(
        config.agent.effective_permission_mode(),
        config.agent.clipboard,
        config.tools.clone(),
    );
    t.tools_panel.act_default = config.agent.act;
    t.tools_panel.desktop_default = config.agent.desktop_control;
    t.tools_panel.chat_defaults = config
        .other
        .get("window")
        .and_then(|w| w.get("chat_permissions"))
        .and_then(|v| v.clone().try_into().ok());
    t.last_project = read_last_project(&config);
    let remote = tasuke_daemon::remote::RemoteSettings::load(&env.paths);
    t.machines.local_name = local_hostname();
    t.machines.local_remote_enabled = remote.enabled;
    t.machines.local_port = remote.port();
    t.machines.local_share_models = remote.share_models;
    t.machines.local_models_port = remote.models_port();
    t.loading = true;
    let id = t.new_conversation_id();
    t.page = crate::app::Page::Conversation(id);
}

fn local_hostname() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
}

fn format_vision_info(v: &agent::PreflightInfo) -> String {
    let place = v.window.as_ref().map(|w| w.summary()).unwrap_or_else(|| "Screen".into());
    format!("{place} · {}×{} · {} ms", v.width, v.height, v.capture_ms)
}

fn load_voice_panel(paths: &Paths, _config: &Config) -> VoicePanel {
    use tasuke_daemon::{TtsBackend, VoiceConfig, VoiceTrigger};
    let vc = VoiceConfig::load(paths);
    let mut panel = VoicePanel::default();
    panel.hud_running = crate::hud::running_hud_pid().is_some();
    panel.trigger = match vc.trigger {
        VoiceTrigger::PushToTalk => 0,
        VoiceTrigger::WakeWord => 1,
        VoiceTrigger::Both => 2,
    };
    panel.wake_phrases = vc.wake_phrases.join(", ");
    panel.wake_phrases_saved = panel.wake_phrases.clone();
    panel.silence_index = if vc.silence_seconds <= 1.0 {
        0
    } else if vc.silence_seconds >= 1.9 {
        2
    } else {
        1
    };
    panel.barge_in = vc.barge_in;
    panel.chime_style = match vc.chime.style {
        tasuke_daemon::ChimeStyle::Off => 0,
        tasuke_daemon::ChimeStyle::Soft => 1,
        tasuke_daemon::ChimeStyle::Crisp => 2,
    };
    panel.chime_volume_index = if vc.chime.volume <= 0.34 {
        0
    } else if vc.chime.volume >= 0.65 {
        2
    } else {
        1
    };
    panel.capture_screen = vc.capture_target == agent::CaptureTarget::Screen;
    panel.tts_backend = match vc.tts.backend {
        TtsBackend::Auto => 0,
        TtsBackend::Kokoro | TtsBackend::Piper => 1,
        TtsBackend::Pocket => 2,
        TtsBackend::Phonon => 3,
        TtsBackend::Qwen3 => 4,
        TtsBackend::Chatterbox => 5,
        TtsBackend::OpenAiSpeech => 6,
        TtsBackend::Command => 7,
        TtsBackend::Disabled => 8,
    };
    panel.kokoro_voice = vc.tts.kokoro_voice.clone();
    panel.pocket_voice = vc.tts.pocket_voice.clone();
    panel.phonon_voice = vc.tts.phonon_voice.clone();
    panel.qwen3_voice = vc.tts.qwen3_voice.clone();
    panel.chatterbox_voice = vc.tts.chatterbox_voice.clone();
    panel.openai_voice = vc.tts.openai_voice.clone();
    panel.openai_custom_url = !tasuke_daemon::is_default_openai_base_url(&vc.tts.openai_base_url);
    panel.openai_api_key_ready = secrets::key_for(CloudProvider::OpenAi).is_some();
    for st in tasuke_daemon::engine_statuses(&vc.tts, paths, false) {
        match st.id.as_str() {
            "kokoro" => panel.kokoro_ready = st.ready,
            "pocket" => panel.pocket_ready = st.ready,
            "phonon" => panel.phonon_ready = st.ready,
            "qwen3" => panel.qwen3_ready = st.ready,
            "chatterbox" => panel.chatterbox_ready = st.ready,
            _ => {}
        }
        if let Some(reason) = st.reason {
            panel.engine_reasons.insert(st.id, reason);
        }
    }
    panel.speed_index = if vc.tts.speed <= 0.95 {
        0
    } else if vc.tts.speed >= 1.22 {
        3
    } else if vc.tts.speed >= 1.08 {
        2
    } else {
        1
    };
    panel.active_tts = TtsBackend::label_for_str(tasuke_daemon::effective_backend(&vc.tts).as_str());
    panel.shortcuts = crate::shortcuts::load();
    panel
}

/// Notes, working state, custom SQLite tables, snapshots, and projects from `memory.db`.
#[derive(Clone, Debug, Default)]
pub struct MemorySnapshot {
    pub notes: Vec<Note>,
    pub states: Vec<StateItem>,
    pub tables: Vec<TableItem>,
    pub snapshots: Vec<SnapshotItem>,
    pub projects: Vec<ProjectItem>,
}

/// What's read from disk once the window is open.
#[derive(Clone, Debug)]
pub struct Loaded {
    /// Each saved conversation, its transcript replayed, and whether `tasuke-daemon`
    /// currently has an active turn running on it (oldest first).
    pub conversations: Vec<(agent::Session, Transcript, bool)>,
    pub memory: MemorySnapshot,
}

/// A saved conversation replayed. The agent saves each streamed piece as
/// an event; runs of them are joined first, so an answer's Markdown is
/// parsed once rather than once a piece.
pub fn replay(entries: Vec<agent::Entry>, at: Millis) -> Transcript {
    replay_inner(entries, at, false)
}

pub fn replay_inner(entries: Vec<agent::Entry>, at: Millis, still_running: bool) -> Transcript {
    let mut t = Transcript::new();
    let mut pending: Option<Event> = None;
    let flush = |t: &mut Transcript, pending: &mut Option<Event>| {
        if let Some(e) = pending.take() {
            t.apply(e, at);
        }
    };
    for entry in entries {
        match entry {
            agent::Entry::User { text, attachments, at: when, .. } => {
                flush(&mut t, &mut pending);
                let items = attachments.into_iter().map(crate::attachments::Attachment::from_agent).collect();
                t.user_with_attachments(&text, items, millis(when));
            }
            agent::Entry::Event { event, .. } => match (map(event), pending.as_mut()) {
                (Event::TextDelta { text }, Some(Event::TextDelta { text: so_far })) => so_far.push_str(&text),
                (Event::ReasoningDelta { text }, Some(Event::ReasoningDelta { text: so_far })) => {
                    so_far.push_str(&text)
                }
                (e @ (Event::TextDelta { .. } | Event::ReasoningDelta { .. }), _) => {
                    flush(&mut t, &mut pending);
                    pending = Some(e);
                }
                (e, _) => {
                    flush(&mut t, &mut pending);
                    t.apply(e, at);
                }
            },
        }
    }
    flush(&mut t, &mut pending);
    // A turn the window didn't see end (and that isn't currently running in
    // `tasuke-daemon`) is over; keep live daemon turns open so Approve/Stop work.
    if t.busy && !still_running {
        t.apply(
            Event::TurnFinished {
                reason: FinishReason::Cancelled,
                usage: Usage::default(),
                decode_tps: None,
                resolved_model: None,
            },
            at,
        );
    }
    t
}

fn read(data: &agent::DataDir) -> Loaded {
    let running_sids: std::collections::HashSet<agent::SessionId> = tasuke_daemon::DaemonClient::default_user()
        .with_timeout(std::time::Duration::from_millis(300))
        .list_sessions()
        .map(|list| list.into_iter().filter(|s| s.running).map(|s| s.id).collect())
        .unwrap_or_default();
    let sessions = agent::Session::list(data).unwrap_or_default();
    let conversations = sessions
        .into_iter()
        .rev()
        .map(|s| {
            let running = running_sids.contains(s.id());
            let t = replay_inner(s.transcript().unwrap_or_default(), millis(s.created()), running);
            (s, t, running)
        })
        .collect();
    let memory = memory_in(data);
    Loaded { conversations, memory }
}

/// The conversations and notes read: into the sidebar and Memory.
pub fn loaded(t: &mut Tasuke, l: Loaded, cx: &mut Cx<Msg>) {
    let Backend::Live(env) = &t.backend else { return };
    let agent = env.config().agent;
    let chat_defaults = t.chat_defaults();
    let mut active_daemon_conv: Option<ConvId> = None;
    for (s, transcript, running) in l.conversations {
        // A conversation started before the read finished is already here.
        if t.conversations.iter().any(|c| c.session.as_ref().is_some_and(|held| held.id() == s.id())) {
            continue;
        }
        let id = if running {
            t.add_conversation(
                millis(s.updated()),
                agent.act,
                agent.effective_permission_mode(),
                true,
                agent.clipboard,
                agent.desktop_control,
            )
        } else {
            t.add_conversation(
                millis(s.updated()),
                chat_defaults.act,
                chat_defaults.mode,
                chat_defaults.screen,
                chat_defaults.clipboard,
                chat_defaults.desktop,
            )
        };
        if let Some(c) = t.conversation_mut(id) {
            c.title = s.title().to_owned();
            c.title_manual = s.has_manual_title();
            c.title_generated = s.has_explicit_title();
            c.project = s.project().map(str::to_owned);
            c.completed = s.is_completed();
            c.pinned = s.is_pinned();
            apply_session_links(c, &s);
            c.transcript = transcript;
            c.daemon_running = running;
            c.session = Some(s);
            if running {
                active_daemon_conv = Some(id);
            }
        }
    }
    // If Tasuke was opened directly while a daemon/voice turn is running (e.g.
    // to answer an approval prompt from the HUD), jump straight to it.
    let mut jumped_to_active = None;
    if let Some(id) = active_daemon_conv {
        let on_blank = matches!(t.page, crate::app::Page::Conversation(cur)
            if t.conversation(cur).is_some_and(|c| c.is_empty() && c.draft.text().trim().is_empty()));
        if on_blank {
            t.page = crate::app::Page::Conversation(id);
            jumped_to_active = Some(id);
        }
    }
    t.notes = l.memory.notes;
    t.states = l.memory.states;
    t.tables = l.memory.tables;
    t.snapshots = l.memory.snapshots;
    t.projects = l.memory.projects;
    t.loading = false;
    if let Some(id) = jumped_to_active
        && let Some(pid) = t.conversation(id).and_then(|c| c.project.clone())
    {
        t.record_last_project_from_daemon(&pid);
    }
    t.reconcile_last_project_after_load();
    if t.page == crate::app::Page::Memory {
        t.look_at_backups(cx);
    }
}

pub fn reload_data(data: &agent::DataDir) -> Loaded {
    read(data)
}

/// After the window opens: read the conversations and notes, probe the
/// hardware, discover peer machines, and subscribe to live events from `tasuke-daemon`.
pub fn launched(t: &mut Tasuke, cx: &mut Cx<Msg>) {
    t.available_import_sources = agent::import::available_sources()
        .into_iter()
        .map(import_source_to_ui)
        .collect();
    t.t3code_available = t.available_import_sources.contains(&crate::app::ImportSourceChoice::T3Code);
    if let Backend::Live(env) = &t.backend {
        let data = env.data.clone();
        cx.spawn(move || Msg::Loaded(Box::new(read(&data))));
        subscribe_daemon(cx.stream());
        if std::env::var_os("TASUKE_DISABLE_FLEET").is_none() {
            t.machines.loading = true;
            let paths = env.paths.clone();
            cx.spawn(move || Msg::MachinesLoaded(probe_machines(&paths, false)));
        }
    }
    t.models.battery = has_battery(std::path::Path::new("/sys/class/power_supply"));
    cx.spawn(|| Msg::Hardware(Box::new(Hardware::detect())));
    cx.spawn(|| Msg::Accounts(accounts()));
}

/// Whether a battery runs this computer at times. A mouse's or a headset's,
/// which the kernel lists beside it, has the scope `Device`.
fn has_battery(power_supplies: &std::path::Path) -> bool {
    let says = |dir: &std::path::Path, what: &str| std::fs::read_to_string(dir.join(what)).unwrap_or_default();
    std::fs::read_dir(power_supplies).into_iter().flatten().flatten().any(|e| {
        let dir = e.path();
        says(&dir, "type").trim() == "Battery" && says(&dir, "scope").trim() != "Device"
    })
}

/// Keep a background subscription to `tasuke-daemon` so voice/CLI turns,
/// streaming answers, tool calls, and errors appear live in the open window.
fn subscribe_daemon(stream: MsgSender<Msg>) {
    let _ = std::thread::Builder::new().name("tasuke-gui-daemon-sub".into()).spawn(move || {
        let client = tasuke_daemon::DaemonClient::default_user();
        loop {
            if let Ok(sub) = client.subscribe(None) {
                let thin_client = tasuke_daemon::DaemonClient::default_user()
                    .with_timeout(std::time::Duration::from_secs(2))
                    .status()
                    .ok()
                    .is_some_and(|s| s.thin_client_turns);
                if !stream.send(Msg::DaemonConnected { thin_client }) {
                    return;
                }
                for ev in sub {
                    match ev {
                        Ok(event) => {
                            if !stream.send(Msg::DaemonEvent(Box::new(event))) {
                                return;
                            }
                        }
                        Err(_) => break,
                    }
                }
                if !stream.send(Msg::DaemonDisconnected) {
                    return;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
    });
}

fn count_sent_turns(transcript: &crate::transcript::Transcript) -> u64 {
    transcript.items.iter().filter(|i| matches!(i.body, crate::transcript::Body::User { .. })).count() as u64
}

fn ensure_session_conv(t: &mut Tasuke, session_id: &agent::SessionId, running: bool) -> Option<ConvId> {
    if let Some(c) = t.conversations.iter().find(|c| c.session.as_ref().is_some_and(|s| s.id() == session_id)) {
        return Some(c.id);
    }
    let Backend::Live(env) = &t.backend else { return None };
    let session = agent::Session::load(&env.data, session_id).ok()?;
    let transcript = replay_inner(session.transcript().unwrap_or_default(), millis(session.created()), running);
    let sent = count_sent_turns(&transcript);
    let now = t.now();
    let c = env.config();
    let chat_defaults = t.chat_defaults();
    let id = if running {
        t.add_conversation(
            millis(session.updated()),
            c.agent.act,
            c.agent.effective_permission_mode(),
            true,
            c.agent.clipboard,
            c.agent.desktop_control,
        )
    } else {
        t.add_conversation(
            millis(session.updated()),
            chat_defaults.act,
            chat_defaults.mode,
            chat_defaults.screen,
            chat_defaults.clipboard,
            chat_defaults.desktop,
        )
    };
    if let Some(conv) = t.conversation_mut(id) {
        conv.title = session.title().to_owned();
        conv.title_manual = session.has_manual_title();
        conv.title_generated = session.has_explicit_title();
        conv.project = session.project().map(str::to_owned);
        conv.completed = session.is_completed();
        conv.pinned = session.is_pinned();
        apply_session_links(conv, &session);
        conv.sent = sent;
        if running {
            conv.turn_started = Some(transcript.last_user_at().unwrap_or(now));
        }
        conv.transcript = transcript;
        conv.daemon_running = running;
        conv.session = Some(session);
    }
    Some(id)
}

fn parse_linked_pr_state(state: Option<&str>) -> crate::app::PrState {
    match state.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("merged") => crate::app::PrState::Merged,
        Some("draft") => crate::app::PrState::Draft,
        Some("closed") => crate::app::PrState::Closed,
        _ => crate::app::PrState::Open,
    }
}

fn parse_linked_issue_state(state: Option<&str>) -> crate::issues::IssueState {
    match state.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("closed") => crate::issues::IssueState::Closed,
        _ => crate::issues::IssueState::Open,
    }
}

fn apply_session_links(c: &mut crate::app::Conversation, session: &agent::Session) {
    if let Some(pr) = session.linked_pr() {
        c.pr = Some(crate::app::PrInfo {
            number: pr.number,
            state: parse_linked_pr_state(pr.state.as_deref()),
            url: pr.url.clone(),
        });
    }
    if let Some(issue) = session.linked_issue() {
        c.issue = Some(crate::app::IssueInfo {
            number: issue.number,
            state: parse_linked_issue_state(issue.state.as_deref()),
            url: issue.url.clone(),
            repo: issue.repo.clone(),
        });
    }
}

/// Reload persisted PR/issue link records from disk after a turn completes
/// (covers `link_pull_request` / `link_issue` calls executed locally or via MCP).
pub fn sync_session_links(t: &mut Tasuke, id: ConvId) {
    let Backend::Live(env) = &t.backend else { return };
    let data = env.data.clone();
    let Some(sid) = t.conversation(id).and_then(|c| c.session.as_ref()).map(|s| s.id().clone()) else {
        return;
    };
    let Ok(session) = agent::Session::load(&data, &sid) else { return };
    if let Some(c) = t.conversation_mut(id) {
        apply_session_links(c, &session);
        c.session = Some(session);
    }
}

fn focus_if_blank(t: &mut Tasuke, id: ConvId) {
    let on_blank = matches!(t.page, crate::app::Page::Conversation(cur)
        if t.conversation(cur).is_some_and(|c| c.is_empty() && c.draft.text().trim().is_empty()));
    if on_blank {
        t.page = crate::app::Page::Conversation(id);
    }
}

pub fn on_daemon_event(t: &mut Tasuke, ev: tasuke_daemon::DaemonEvent, cx: &mut Cx<Msg>) {
    use tasuke_daemon::{DaemonEvent, TurnSource};
    match ev {
        DaemonEvent::TurnPrompt { session_id, text, attachments, at, source, .. } => {
            let Some(id) = ensure_session_conv(t, &session_id, true) else { return };
            let now = t.now();
            let active_project = if let Some(c) = t.conversation_mut(id) {
                if c.turn.is_some() {
                    return;
                }
                c.daemon_running = true;
                if c.completed {
                    if let Some(session) = c.session.as_mut()
                        && let Err(e) = session.set_completed(false)
                    {
                        log::warn!("reopening completed session on daemon prompt: {e}");
                    }
                    c.completed = false;
                }
                if c.title.is_empty() && !text.is_empty() {
                    c.title = agent::session::suggested_title(&text);
                }
                let already_last = matches!(
                    c.transcript.items.last().map(|i| &i.body),
                    Some(crate::transcript::Body::User { text: prev, attachments: prev_atts, .. })
                        if prev == &text
                            && prev_atts.len() == attachments.len()
                            && prev_atts.iter().zip(attachments.iter()).all(|(a, b)| a.path == b.path)
                );
                if !already_last {
                    if attachments.is_empty() {
                        c.transcript.user(&text, millis(at));
                    } else {
                        let mapped = attachments.into_iter().map(crate::attachments::Attachment::from_agent).collect();
                        c.transcript.user_with_attachments(&text, mapped, millis(at));
                    }
                    c.sent += 1;
                }
                c.updated = now;
                c.turn_started = Some(now);
                c.project.clone()
            } else {
                None
            };
            if let Some(pid) = active_project {
                t.record_last_project_from_daemon(&pid);
            }
            if source == TurnSource::Voice {
                focus_if_blank(t, id);
            }
        }
        DaemonEvent::TurnEvent { session_id, event, .. } => {
            let finished = matches!(event, agent::Event::TurnFinished { .. });
            let asks_approval = matches!(
                &event,
                agent::Event::ToolCall { needs, .. }
                    if matches!(needs, agent::Approval::Ask { .. } | agent::Approval::AskRoot { .. })
            );
            let Some(id) = ensure_session_conv(t, &session_id, !finished) else { return };
            if t.conversation(id).is_some_and(|c| c.turn.is_some()) {
                return;
            }
            let now = t.now();
            if !finished
                && let Some(c) = t.conversation_mut(id)
            {
                c.daemon_running = true;
                c.turn_started.get_or_insert_with(|| c.transcript.last_user_at().unwrap_or(now));
                if c.completed {
                    if let Some(session) = c.session.as_mut()
                        && let Err(e) = session.set_completed(false)
                    {
                        log::warn!("reopening completed session on daemon prompt: {e}");
                    }
                    c.completed = false;
                }
            }
            // Deduplicate pending approval ToolCall replays from subscribe snapshots
            // when the same call was already loaded from the session file on disk.
            if let agent::Event::ToolCall { id: call_id, .. } = &event
                && t.conversation(id).is_some_and(|c| c.transcript.tool(call_id.as_str()).is_some())
            {
                if asks_approval {
                    focus_if_blank(t, id);
                }
                return;
            }
            t.apply(id, vec![map(event)], cx);
            if finished && let Some(c) = t.conversation_mut(id) {
                c.daemon_running = false;
                c.local_daemon_turn = false;
                c.turn_started = None;
            } else if asks_approval {
                focus_if_blank(t, id);
            }
        }
        DaemonEvent::SessionUpdated { session_id, running } => {
            let existed_idle = t
                .conversations
                .iter()
                .find(|c| c.session.as_ref().is_some_and(|s| s.id() == &session_id))
                .is_some_and(|c| c.turn.is_none() && !c.daemon_running);
            let Some(id) = ensure_session_conv(t, &session_id, running) else { return };
            if t.conversation(id).is_some_and(|c| c.turn.is_some()) {
                return;
            }
            let need_reload = (running && existed_idle)
                || t.conversation(id).is_some_and(|c| !running && c.transcript.busy);
            let now = t.now();
            if let Some(c) = t.conversation_mut(id) {
                c.daemon_running = running;
                if running {
                    c.turn_started.get_or_insert_with(|| c.transcript.last_user_at().unwrap_or(now));
                } else {
                    c.turn_started = None;
                }
            }
            if need_reload
                && let Backend::Live(env) = &t.backend
                && let Ok(session) = agent::Session::load(&env.data, &session_id)
            {
                let transcript = replay_inner(session.transcript().unwrap_or_default(), millis(session.created()), running);
                let sent = count_sent_turns(&transcript);
                let updated = millis(session.updated());
                let title = session.title().to_owned();
                if let Some(c) = t.conversation_mut(id) {
                    if !title.is_empty() {
                        c.title = title;
                    }
                    c.title_manual = session.has_manual_title();
                    c.title_generated = session.has_explicit_title();
                    c.project = session.project().map(str::to_owned);
                    c.completed = session.is_completed();
                    c.pinned = session.is_pinned();
                    c.sent = c.sent.max(sent);
                    apply_session_links(c, &session);
                    c.transcript = transcript;
                    c.updated = updated;
                    c.session = Some(session);
                }
            }
            if running {
                focus_if_blank(t, id);
            }
        }
        DaemonEvent::VoiceStateChanged { state, .. } => {
            t.voice.daemon_running = true;
            t.voice.voice_state = state.label().to_owned();
        }
        DaemonEvent::VoiceSessionChanged { session_id } => {
            t.voice.daemon_running = true;
            t.voice.voice_session = session_id.map(|s| s.as_str().to_owned());
        }
        DaemonEvent::SessionProjectChanged { session_id, project_id } => {
            if let Some(pid) = project_id.as_deref() {
                t.record_last_project_from_daemon(pid);
            }
            if let Some(c) = t.conversations.iter_mut().find(|c| c.session.as_ref().is_some_and(|s| s.id() == &session_id)) {
                c.project = project_id;
            }
        }
        DaemonEvent::VisionCaptured { info } => {
            t.voice.last_vision = Some(format_vision_info(&info));
        }
        DaemonEvent::WatcherAlert { .. } => {}
    }
}

pub fn daemon_cancel(session_id: agent::SessionId) {
    let _ = std::thread::Builder::new().name("tasuke-gui-cancel".into()).spawn(move || {
        let _ = tasuke_daemon::DaemonClient::default_user()
            .with_timeout(std::time::Duration::from_secs(2))
            .cancel(session_id);
    });
}

pub fn daemon_decide(session_id: agent::SessionId, call_id: String, decision: Decision) {
    let d = match decision {
        Decision::Allow => agent::Decision::Allow,
        Decision::Deny { note } => agent::Decision::Deny { note },
    };
    let _ = std::thread::Builder::new().name("tasuke-gui-decide".into()).spawn(move || {
        let _ = tasuke_daemon::DaemonClient::default_user()
            .with_timeout(std::time::Duration::from_secs(2))
            .decide(session_id, agent::CallId::new(call_id), d);
    });
}

pub fn daemon_set_turn_mode(
    session_id: agent::SessionId,
    act: bool,
    permission_mode: tasuke_models::PermissionMode,
) {
    let _ = std::thread::Builder::new().name("tasuke-gui-turn-mode".into()).spawn(move || {
        let _ = tasuke_daemon::DaemonClient::default_user()
            .with_timeout(std::time::Duration::from_secs(2))
            .set_turn_mode(session_id, act, permission_mode);
    });
}

fn local_telemetry_fallback(refresh: bool) -> tasuke_models::MachineTelemetry {
    static FALLBACK: std::sync::OnceLock<tasuke_daemon::telemetry::TelemetryCollector> = std::sync::OnceLock::new();
    FALLBACK.get_or_init(tasuke_daemon::telemetry::TelemetryCollector::new).collect(refresh)
}

fn fetch_local_telemetry(refresh: bool) -> Option<tasuke_models::MachineTelemetry> {
    match tasuke_daemon::DaemonClient::default_user()
        .with_timeout(std::time::Duration::from_secs(4))
        .get_telemetry(refresh)
    {
        Ok(t) => Some(t),
        Err(_) => Some(local_telemetry_fallback(refresh)),
    }
}

fn is_telemetry_unsupported_error(err: &std::io::Error) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("unknown variant") || msg.contains("get_telemetry") || msg.contains("invalid request")
}

fn fetch_peer_telemetry(addr: &str, refresh: bool) -> (Option<tasuke_models::MachineTelemetry>, bool) {
    match tasuke_daemon::DaemonClient::machine(addr)
        .with_timeout(std::time::Duration::from_secs(4))
        .get_telemetry(refresh)
    {
        Ok(t) => (Some(t), false),
        Err(e) => (None, is_telemetry_unsupported_error(&e)),
    }
}

/// Lightweight live telemetry poll for this computer and all reachable peers.
pub fn poll_machines_telemetry(peers: Vec<(String, String)>, refresh: bool) -> MachinesTelemetryUpdate {
    let mut local = None;
    let mut peer_results = Vec::with_capacity(peers.len());

    std::thread::scope(|scope| {
        let local_handle = scope.spawn(move || fetch_local_telemetry(refresh));
        let peer_handles: Vec<_> = peers
            .into_iter()
            .map(|(name, addr)| {
                scope.spawn(move || {
                    let (tel, unsupported) = fetch_peer_telemetry(&addr, refresh);
                    (name, tel, unsupported)
                })
            })
            .collect();

        if let Ok(t) = local_handle.join() {
            local = t;
        }
        for h in peer_handles {
            if let Ok(item) = h.join() {
                peer_results.push(item);
            }
        }
    });

    MachinesTelemetryUpdate { local, peers: peer_results }
}

/// Discover tailnet and configured peers and fetch recent sessions and telemetry for reachable nodes.
pub fn probe_machines(paths: &Paths, refresh_telemetry: bool) -> Result<MachinesSnapshot, String> {
    use std::cmp::Reverse;
    use std::time::Duration;

    let remote = tasuke_daemon::remote::RemoteSettings::load(paths);
    let local_remote_enabled = remote.enabled;
    let local_port = remote.port();
    let local_share_models = remote.share_models;
    let local_models_port = remote.models_port();
    let discovered = tasuke_daemon::Fleet::from_paths(paths)
        .discover()
        .map_err(|e| e.to_string())?;

    let mut sessions_by_idx: Vec<Vec<RemoteSessionItem>> = vec![Vec::new(); discovered.len()];
    let mut telemetry_by_idx: Vec<(Option<tasuke_models::MachineTelemetry>, bool)> =
        vec![(None, false); discovered.len()];
    let mut local_telemetry = None;

    std::thread::scope(|scope| {
        let local_handle = scope.spawn(move || fetch_local_telemetry(refresh_telemetry));
        let handles: Vec<_> = discovered
            .iter()
            .enumerate()
            .filter(|(_, m)| m.reachable)
            .map(|(idx, m)| {
                let addr = m.address.clone();
                scope.spawn(move || {
                    let list = tasuke_daemon::DaemonClient::machine(&addr)
                        .with_timeout(Duration::from_secs(2))
                        .list_sessions()
                        .unwrap_or_default();
                    let mut items: Vec<RemoteSessionItem> = list
                        .into_iter()
                        .map(|s| RemoteSessionItem {
                            id: s.id.as_str().to_owned(),
                            title: s.title,
                            project: s.project,
                            created: millis(s.created),
                            updated: millis(s.updated),
                            running: s.running,
                        })
                        .collect();
                    items.sort_by_key(|s| (!s.running, Reverse(s.updated)));
                    items.truncate(8);
                    let tel = fetch_peer_telemetry(&addr, refresh_telemetry);
                    (idx, items, tel)
                })
            })
            .collect();

        if let Ok(t) = local_handle.join() {
            local_telemetry = t;
        }
        for h in handles {
            if let Ok((idx, items, tel)) = h.join() {
                sessions_by_idx[idx] = items;
                telemetry_by_idx[idx] = tel;
            }
        }
    });

    let machines = discovered
        .into_iter()
        .zip(sessions_by_idx)
        .zip(telemetry_by_idx)
        .map(|((m, sessions), (telemetry, telemetry_unsupported))| {
            let status = m.status;
            let hostname = status.as_ref().and_then(|s| s.hostname.clone());
            let model = status.as_ref().and_then(|s| s.model.clone());
            let provider = status.as_ref().and_then(|s| s.provider);
            let caps = status.as_ref().and_then(|s| s.capabilities.as_ref());
            let has_model = caps.map(|c| c.has_model).unwrap_or_else(|| model.is_some());
            let remote_tools = caps.map(|c| c.remote_tools).unwrap_or(false);
            let hardware = caps.and_then(|c| c.hardware.clone());
            let projects = caps.map(|c| c.projects.clone()).unwrap_or_default();
            let shared_models_port = caps.and_then(|c| c.shared_models_port);
            let shared_models = caps.map(|c| c.shared_models.clone()).unwrap_or_default();
            let active_turns = status.as_ref().map_or(0, |s| s.active_turns);
            MachineEntry {
                name: m.name,
                dns_name: m.dns_name,
                address: m.address,
                online: m.online,
                reachable: m.reachable,
                configured: m.configured,
                hostname,
                model,
                provider,
                has_model,
                remote_tools,
                hardware,
                projects,
                active_turns,
                error: m.error,
                sessions,
                subscribed: false,
                shared_models_port,
                shared_models,
                telemetry,
                telemetry_unsupported,
            }
        })
        .collect();

    Ok(MachinesSnapshot {
        machines,
        local_remote_enabled,
        local_port,
        local_share_models,
        local_models_port,
        local_telemetry,
    })
}

/// Reconcile background peer subscription threads against reachable nodes and
/// any open remote conversations.
pub fn sync_peer_subscriptions(t: &mut Tasuke) {
    let Some(stream) = t.stream().cloned() else { return };
    let mut desired: HashMap<String, (String, String)> = HashMap::new();
    for m in &t.machines.machines {
        if m.reachable {
            desired.insert(m.name.to_ascii_lowercase(), (m.name.clone(), m.address.clone()));
        }
    }
    for c in &t.conversations {
        if let Some(r) = &c.remote {
            desired
                .entry(r.machine.to_ascii_lowercase())
                .or_insert_with(|| (r.machine.clone(), r.address.clone()));
        }
    }
    t.peer_subs.retain(|key, sub| desired.get(key).is_some_and(|(_, addr)| addr == &sub.address));
    for (key, (machine, address)) in desired {
        if t.peer_subs.contains_key(&key) {
            continue;
        }
        let stop = Arc::new(AtomicBool::new(false));
        subscribe_peer(machine, address.clone(), stop.clone(), stream.clone());
        t.peer_subs.insert(key, PeerSub { address, stop });
    }
}

fn subscribe_peer(machine: String, address: String, stop: Arc<AtomicBool>, stream: MsgSender<Msg>) {
    use std::io;
    use std::time::Duration;

    let _ = std::thread::Builder::new().name(format!("tasuke-peer-sub-{machine}")).spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            let client = tasuke_daemon::DaemonClient::machine(&address).with_timeout(Duration::from_secs(5));
            match client.subscribe(None) {
                Ok(mut sub) => {
                    let _ = sub.set_read_timeout(Some(Duration::from_secs(2)));
                    if !stream.send(Msg::RemotePeerConnected(machine.clone())) {
                        return;
                    }
                    while !stop.load(Ordering::Relaxed) {
                        match sub.next_event() {
                            Ok(Some(event)) => {
                                if !stream.send(Msg::RemoteDaemonEvent {
                                    machine: machine.clone(),
                                    address: address.clone(),
                                    event: Box::new(event),
                                }) {
                                    return;
                                }
                            }
                            Ok(None) => break,
                            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                                continue;
                            }
                            Err(_) => break,
                        }
                    }
                    if !stop.load(Ordering::Relaxed) && !stream.send(Msg::RemotePeerDisconnected(machine.clone())) {
                        return;
                    }
                }
                Err(_) => {}
            }
            for _ in 0..8 {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    });
}

/// Replay transcript entries fetched from a peer daemon using [`replay_inner`].
pub fn replay_remote_entries(
    entries: Vec<tasuke_daemon::TranscriptEntry>,
    at: Millis,
    still_running: bool,
) -> Transcript {
    let converted = entries
        .into_iter()
        .map(|entry| match entry {
            tasuke_daemon::TranscriptEntry::User { turn, text, attachments, at } => {
                agent::Entry::User { turn, text, attachments, at }
            }
            tasuke_daemon::TranscriptEntry::Event { turn, event } => agent::Entry::Event { turn, event },
        })
        .collect();
    replay_inner(converted, at, still_running)
}

fn find_remote_conv(t: &Tasuke, machine: &str, session_id: &agent::SessionId) -> Option<ConvId> {
    t.conversations
        .iter()
        .find(|c| {
            c.remote.as_ref().is_some_and(|r| {
                r.machine.eq_ignore_ascii_case(machine) && r.session_id.as_deref() == Some(session_id.as_str())
            })
        })
        .map(|c| c.id)
}

fn ensure_remote_conv(
    t: &mut Tasuke,
    machine: &str,
    address: &str,
    session_id: &agent::SessionId,
    running: bool,
    cx: &mut Cx<Msg>,
) -> ConvId {
    if let Some(id) = find_remote_conv(t, machine, session_id) {
        return id;
    }
    let entry = t.machines.by_name(machine).cloned();
    let summary = entry
        .as_ref()
        .and_then(|m| m.sessions.iter().find(|s| s.id == session_id.as_str()))
        .cloned();
    let model_label = entry.as_ref().and_then(MachineEntry::model_display);
    let updated = summary.as_ref().map_or_else(|| t.now(), |s| s.updated);
    let id = t.add_conversation(updated, true, tasuke_models::PermissionMode::Manual, false, false, false);
    if let Some(c) = t.conversation_mut(id) {
        c.title = summary
            .as_ref()
            .map(|s| s.title.clone())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| format!("Session on {machine}"));
        c.project = summary.and_then(|s| s.project);
        c.daemon_running = running;
        if running {
            c.turn_started = Some(updated);
        }
        c.remote = Some(RemoteConv {
            machine: entry.map(|m| m.name).unwrap_or_else(|| machine.to_owned()),
            address: address.to_owned(),
            session_id: Some(session_id.as_str().to_owned()),
            model_label,
            starting: false,
            loading: true,
            disconnected: false,
        });
    }
    fetch_remote_transcript(id, address.to_owned(), session_id.as_str().to_owned(), cx);
    id
}

fn update_machine_session(
    t: &mut Tasuke,
    machine: &str,
    session_id: &agent::SessionId,
    running: Option<bool>,
    prompt: Option<(&str, Millis)>,
) {
    let Some(m) = t.machines.by_name_mut(machine) else { return };
    if let Some(item) = m.sessions.iter_mut().find(|s| s.id == session_id.as_str()) {
        if let Some(r) = running {
            item.running = r;
        }
        if let Some((text, at)) = prompt {
            if item.title.is_empty() {
                item.title = agent::session::suggested_title(text);
            }
            item.updated = item.updated.max(at);
        }
    } else if let Some((text, at)) = prompt {
        m.sessions.insert(
            0,
            RemoteSessionItem {
                id: session_id.as_str().to_owned(),
                title: agent::session::suggested_title(text),
                project: None,
                created: at,
                updated: at,
                running: running.unwrap_or(true),
            },
        );
        m.sessions.truncate(8);
    }
    m.active_turns = match running {
        Some(true) => m.sessions.iter().filter(|s| s.running).count().max(1),
        _ => m.sessions.iter().filter(|s| s.running).count(),
    };
}

/// Apply one real-time event received from a peer daemon's subscription stream.
pub fn on_remote_daemon_event(
    t: &mut Tasuke,
    machine: String,
    address: String,
    ev: tasuke_daemon::DaemonEvent,
    cx: &mut Cx<Msg>,
) {
    use tasuke_daemon::DaemonEvent;
    match ev {
        DaemonEvent::TurnPrompt { session_id, text, at, .. } => {
            let when = millis(at);
            let existing = find_remote_conv(t, &machine, &session_id).or_else(|| {
                // Bind an outbound `NewRemoteConversation` whose initial `start_turn`
                // response has not arrived back yet.
                t.conversations
                    .iter()
                    .find(|c| {
                        c.remote.as_ref().is_some_and(|r| {
                            r.machine.eq_ignore_ascii_case(&machine) && r.session_id.is_none() && r.starting
                        }) && c.transcript.last_user().is_some_and(|(u, _)| u == text)
                    })
                    .map(|c| c.id)
            });
            let id = existing.unwrap_or_else(|| {
                let id = t.add_conversation(t.now(), true, tasuke_models::PermissionMode::Manual, false, false, false);
                let model_label = t.machines.by_name(&machine).and_then(MachineEntry::model_display);
                if let Some(c) = t.conversation_mut(id) {
                    c.remote = Some(RemoteConv {
                        machine: machine.clone(),
                        address: address.clone(),
                        session_id: Some(session_id.as_str().to_owned()),
                        model_label,
                        starting: false,
                        loading: false,
                        disconnected: false,
                    });
                }
                id
            });
            let now = t.now();
            if let Some(c) = t.conversation_mut(id) {
                if let Some(r) = &mut c.remote {
                    r.session_id = Some(session_id.as_str().to_owned());
                    r.address = address.clone();
                    r.starting = false;
                    r.disconnected = false;
                }
                c.daemon_running = true;
                if c.title.is_empty() {
                    c.title = agent::session::suggested_title(&text);
                }
                let already_last = matches!(
                    c.transcript.items.last().map(|i| &i.body),
                    Some(crate::transcript::Body::User { text: prev, .. }) if prev == &text
                );
                if !already_last {
                    c.transcript.user(&text, when);
                    c.turn_started = Some(now);
                } else {
                    c.turn_started.get_or_insert(now);
                }
                c.sent += 1;
                c.updated = now;
            }
            update_machine_session(t, &machine, &session_id, Some(true), Some((&text, when)));
        }
        DaemonEvent::TurnEvent { session_id, event, .. } => {
            let finished = matches!(event, agent::Event::TurnFinished { .. } | agent::Event::Error { .. });
            let id = ensure_remote_conv(t, &machine, &address, &session_id, !finished, cx);
            let now = t.now();
            if !finished && let Some(c) = t.conversation_mut(id) {
                c.daemon_running = true;
                c.turn_started.get_or_insert_with(|| c.transcript.last_user_at().unwrap_or(now));
            }
            // Deduplicate pending approval ToolCall replays from subscribe snapshots
            // when the call is already present from GetTranscript.
            if let agent::Event::ToolCall { id: call_id, .. } = &event
                && t.conversation(id).is_some_and(|c| c.transcript.tool(call_id.as_str()).is_some())
            {
                return;
            }
            t.apply(id, vec![map(event)], cx);
            if finished {
                if let Some(c) = t.conversation_mut(id) {
                    c.daemon_running = false;
                    c.turn_started = None;
                    if let Some(r) = &mut c.remote {
                        r.starting = false;
                    }
                }
                update_machine_session(t, &machine, &session_id, Some(false), None);
            }
        }
        DaemonEvent::SessionUpdated { session_id, running } => {
            update_machine_session(t, &machine, &session_id, Some(running), None);
            if let Some(id) = find_remote_conv(t, &machine, &session_id) {
                let need_reload = t.conversation(id).is_some_and(|c| {
                    let not_loading = c.remote.as_ref().is_none_or(|r| !r.loading);
                    not_loading && ((running && c.is_empty()) || (!running && c.transcript.busy))
                });
                let now = t.now();
                if let Some(c) = t.conversation_mut(id) {
                    c.daemon_running = running;
                    if running {
                        c.turn_started.get_or_insert_with(|| c.transcript.last_user_at().unwrap_or(now));
                    } else {
                        c.turn_started = None;
                    }
                    if need_reload && let Some(r) = &mut c.remote {
                        r.loading = true;
                    }
                }
                if need_reload {
                    fetch_remote_transcript(id, address, session_id.as_str().to_owned(), cx);
                }
            } else if running {
                let starting_pending = t.conversations.iter().any(|c| {
                    c.remote.as_ref().is_some_and(|r| {
                        r.machine.eq_ignore_ascii_case(&machine) && r.session_id.is_none() && r.starting
                    })
                });
                if !starting_pending {
                    let _ = ensure_remote_conv(t, &machine, &address, &session_id, true, cx);
                }
            }
        }
        DaemonEvent::SessionProjectChanged { session_id, project_id } => {
            if let Some(id) = find_remote_conv(t, &machine, &session_id)
                && let Some(c) = t.conversation_mut(id)
            {
                c.project = project_id.clone();
            }
            if let Some(m) = t.machines.by_name_mut(&machine)
                && let Some(s) = m.sessions.iter_mut().find(|s| s.id == session_id.as_str())
            {
                s.project = project_id;
            }
        }
        DaemonEvent::VoiceStateChanged { .. }
        | DaemonEvent::VoiceSessionChanged { .. }
        | DaemonEvent::VisionCaptured { .. }
        | DaemonEvent::WatcherAlert { .. } => {}
    }
}

/// Submit a prompt to a peer `tasuke-daemon` asynchronously; streamed events arrive
/// over the peer's subscription socket while `RemoteTurnStarted` binds its session id.
pub fn start_remote(t: &mut Tasuke, id: ConvId, text: &str, cx: &mut Cx<Msg>) {
    let Some((address, existing_sid, act, permission_mode, project)) = t.conversation(id).and_then(|c| {
        let r = c.remote.as_ref()?;
        Some((
            r.address.clone(),
            r.session_id.clone(),
            c.act,
            c.permission_mode,
            c.project.clone(),
        ))
    }) else {
        return;
    };
    sync_peer_subscriptions(t);
    if let Some(c) = t.conversation_mut(id) {
        c.daemon_running = true;
        if let Some(r) = &mut c.remote {
            if r.session_id.is_none() {
                r.starting = true;
            }
            r.disconnected = false;
        }
    }
    let prompt = text.to_owned();
    let mode = if permission_mode == tasuke_models::PermissionMode::Bypass {
        tasuke_models::PermissionMode::Auto
    } else {
        permission_mode
    };
    cx.spawn(move || {
        use std::time::Duration;
        let sid_opt = match existing_sid {
            Some(raw) => match agent::SessionId::parse(&raw) {
                Some(parsed) => Some(parsed),
                None => return Msg::RemoteTurnStarted { conv_id: id, result: Err(format!("invalid session id {raw:?}")) },
            },
            None => None,
        };
        let overrides = tasuke_daemon::TurnOverrides {
            act: Some(act),
            permission_mode: Some(mode),
            desktop_control: Some(false),
            screen_vision: Some(false),
            clipboard: Some(false),
            tts_output: Some(false),
            project,
            ..tasuke_daemon::TurnOverrides::default()
        };
        let res = tasuke_daemon::DaemonClient::machine(&address)
            .with_timeout(Duration::from_secs(10))
            .start_turn(sid_opt, prompt, tasuke_daemon::TurnSource::Chat, overrides, None)
            .map(|(sid, _)| sid.as_str().to_owned())
            .map_err(|e| e.to_string());
        Msg::RemoteTurnStarted { conv_id: id, result: res }
    });
}

/// Fetch a peer session's full saved transcript and current status off the UI thread.
pub fn fetch_remote_transcript(conv_id: ConvId, address: String, session_id: String, cx: &mut Cx<Msg>) {
    cx.spawn(move || {
        use std::time::Duration;
        let Some(sid) = agent::SessionId::parse(&session_id) else {
            return Msg::RemoteTranscriptLoaded {
                conv_id,
                result: Err(format!("invalid remote session id {session_id:?}")),
            };
        };
        let client = tasuke_daemon::DaemonClient::machine(&address).with_timeout(Duration::from_secs(5));
        let sessions = client.list_sessions().unwrap_or_default();
        let meta = sessions.into_iter().find(|s| s.id == sid);
        let running = meta.as_ref().is_some_and(|s| s.running);
        let created = meta.as_ref().map_or(0, |s| millis(s.created));
        let updated = meta.as_ref().map_or(created, |s| millis(s.updated));
        let title = meta.as_ref().map(|s| s.title.clone());
        let project = meta.and_then(|s| s.project);
        let res = client
            .get_transcript(sid)
            .map(|entries| (replay_remote_entries(entries, created, running), title, project, updated, running))
            .map_err(|e| e.to_string());
        Msg::RemoteTranscriptLoaded { conv_id, result: res }
    });
}

pub fn remote_decide(
    conv_id: ConvId,
    address: String,
    session_id: String,
    call_id: String,
    decision: Decision,
    stream: Option<MsgSender<Msg>>,
) {
    let d = match decision {
        Decision::Allow => agent::Decision::Allow,
        Decision::Deny { note } => agent::Decision::Deny { note },
    };
    let _ = std::thread::Builder::new().name("tasuke-gui-remote-decide".into()).spawn(move || {
        let Some(sid) = agent::SessionId::parse(&session_id) else { return };
        if let Err(e) = tasuke_daemon::DaemonClient::machine(&address)
            .with_timeout(std::time::Duration::from_secs(5))
            .decide(sid, agent::CallId::new(call_id), d)
            && let Some(s) = stream
        {
            s.send(Msg::RemoteActionError(conv_id, format!("Couldn't send decision to peer: {e}")));
        }
    });
}

pub fn remote_cancel(
    conv_id: ConvId,
    address: String,
    session_id: String,
    stream: Option<MsgSender<Msg>>,
) {
    let _ = std::thread::Builder::new().name("tasuke-gui-remote-cancel".into()).spawn(move || {
        let Some(sid) = agent::SessionId::parse(&session_id) else { return };
        if let Err(e) = tasuke_daemon::DaemonClient::machine(&address)
            .with_timeout(std::time::Duration::from_secs(5))
            .cancel(sid)
            && let Some(s) = stream
        {
            s.send(Msg::RemoteActionError(conv_id, format!("Couldn't stop turn on peer: {e}")));
        }
    });
}

pub fn remote_set_turn_mode(
    address: String,
    session_id: String,
    act: bool,
    permission_mode: tasuke_models::PermissionMode,
) {
    let _ = std::thread::Builder::new().name("tasuke-gui-remote-turn-mode".into()).spawn(move || {
        let Some(sid) = agent::SessionId::parse(&session_id) else { return };
        let _ = tasuke_daemon::DaemonClient::machine(&address)
            .with_timeout(std::time::Duration::from_secs(5))
            .set_turn_mode(sid, act, permission_mode);
    });
}

/// Each provider's account: ChatGPT subscription OAuth (for OpenAI),
/// a key in the keyring, or the provider's environment variable.
pub fn accounts() -> Vec<(CloudProvider, Account)> {
    let paths = Paths::from_env();
    CloudProvider::ALL
        .iter()
        .map(|&p| {
            let a = if p == CloudProvider::Google {
                match tasuke_models::acp::probe(&paths) {
                    tasuke_models::AcpStatus::Ready { agent_name, models, .. } => Account::Acp {
                        agent_name,
                        connected: true,
                        binary_missing: false,
                        error: None,
                        models,
                    },
                    tasuke_models::AcpStatus::NotSignedIn { agent_name, .. } => Account::Acp {
                        agent_name,
                        connected: false,
                        binary_missing: false,
                        error: None,
                        models: Vec::new(),
                    },
                    tasuke_models::AcpStatus::BinaryMissing => Account::Acp {
                        agent_name: "Antigravity".into(),
                        connected: false,
                        binary_missing: true,
                        error: None,
                        models: Vec::new(),
                    },
                    tasuke_models::AcpStatus::Error(e) => Account::Acp {
                        agent_name: "Antigravity".into(),
                        connected: false,
                        binary_missing: false,
                        error: Some(e),
                        models: Vec::new(),
                    },
                }
            } else if p == CloudProvider::Anthropic && tasuke_models::claude_cli::is_linked(&paths) {
                let api_key_hint = secrets::key_for(p).map(|k| k.hint());
                match tasuke_models::claude_cli::probe(&paths) {
                    tasuke_models::ClaudeCliStatus::Ready { label, models, .. } => Account::ClaudeCli {
                        label,
                        connected: true,
                        binary_missing: false,
                        error: None,
                        api_key_hint,
                        models,
                    },
                    tasuke_models::ClaudeCliStatus::NotSignedIn { .. } => Account::ClaudeCli {
                        label: "Claude".into(),
                        connected: false,
                        binary_missing: false,
                        error: None,
                        api_key_hint,
                        models: Vec::new(),
                    },
                    tasuke_models::ClaudeCliStatus::BinaryMissing => Account::ClaudeCli {
                        label: "Claude".into(),
                        connected: false,
                        binary_missing: true,
                        error: None,
                        api_key_hint,
                        models: Vec::new(),
                    },
                    tasuke_models::ClaudeCliStatus::Error(e) => Account::ClaudeCli {
                        label: "Claude".into(),
                        connected: false,
                        binary_missing: false,
                        error: Some(e),
                        api_key_hint,
                        models: Vec::new(),
                    },
                }
            } else if p == CloudProvider::OpenAi
                && let tasuke_models::ChatGptStatus::SignedIn { label, plan_usage, .. } =
                    tasuke_models::chatgpt::status(&paths)
            {
                let api_key_hint = secrets::key_for(p).map(|k| k.hint());
                Account::Subscription { label, plan_usage, api_key_hint }
            } else {
                match secrets::lookup(p) {
                    Some(k) => Account::Connected { hint: k.hint(), from_env: false },
                    None => match std::env::var(p.env_var()).ok().and_then(|k| ApiKey::new(&k)) {
                        Some(k) => Account::Connected { hint: k.hint(), from_env: true },
                        None => Account::Absent,
                    },
                }
            };
            (p, a)
        })
        .collect()
}

/// Complete official Google Antigravity ACP sign-in (`authenticate` over ACP stdio)
/// and return the models exposed to `clientInfo.name = "tasuke"`.
pub fn connect_google_acp(
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stream: Option<MsgSender<Msg>>,
) -> Result<(String, Vec<tasuke_models::CloudModelInfo>), String> {
    let paths = Paths::from_env();
    match tasuke_models::acp::login_with_url_callback(&paths, &cancel, |url| {
        if let Some(s) = &stream {
            let _ = s.send(Msg::ConnectAuthUrl(url.to_owned()));
        }
    })? {
        tasuke_models::AcpStatus::Ready { agent_name, models, .. } => Ok((agent_name, models)),
        tasuke_models::AcpStatus::NotSignedIn { .. } => {
            Err("Sign-in finished, but Antigravity ACP still requires authentication.".into())
        }
        tasuke_models::AcpStatus::BinaryMissing => {
            Err("Antigravity CLI (`antigravity` or `agy`) wasn't found on PATH. Install Antigravity from Sekka's catalog first.".into())
        }
        tasuke_models::AcpStatus::Error(e) => Err(e),
    }
}

/// Complete official Claude Code CLI sign-in (`claude auth login --claudeai`)
/// and return the account label plus available subscription models.
pub fn connect_claude_cli(
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stream: Option<MsgSender<Msg>>,
) -> Result<(String, Vec<tasuke_models::CloudModelInfo>), String> {
    let paths = Paths::from_env();
    match tasuke_models::claude_cli::login_with_url_callback(&paths, &cancel, |url| {
        if let Some(s) = &stream {
            let _ = s.send(Msg::ConnectAuthUrl(url.to_owned()));
        }
    })? {
        tasuke_models::ClaudeCliStatus::Ready { label, models, .. } => Ok((label, models)),
        tasuke_models::ClaudeCliStatus::NotSignedIn { .. } => {
            Err("Sign-in finished, but the Claude CLI still doesn't report an active login.".into())
        }
        tasuke_models::ClaudeCliStatus::BinaryMissing => {
            Err("Claude Code CLI (`claude`) wasn't found on PATH. Install the official Claude CLI first.".into())
        }
        tasuke_models::ClaudeCliStatus::Error(e) => Err(e),
    }
}

/// Complete OpenAI's official "Sign in with ChatGPT" browser OAuth flow and
/// list the eligible models on the user's subscription.
pub fn connect_chatgpt(
    force_consent: bool,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stream: Option<MsgSender<Msg>>,
) -> Result<(String, Vec<tasuke_models::CloudModelInfo>), String> {
    let paths = Paths::from_env();
    let opts = tasuke_models::SignInOptions { force_consent, ..tasuke_models::SignInOptions::default() };
    let res = tasuke_models::chatgpt::sign_in(&paths, &opts, &cancel, |url| {
        if let Some(s) = &stream {
            let _ = s.send(Msg::ConnectAuthUrl(url.to_owned()));
        }
    })
    .map_err(|e| e.to_string())?;
    let label = res.account.label();
    let models = tasuke_models::cloud::check(CloudProvider::OpenAi, &res.access_token).unwrap_or_default();
    Ok((label, models))
}

/// Fetch live models available to the currently connected OpenAI account.
pub fn openai_models() -> Vec<tasuke_models::CloudModelInfo> {
    let paths = Paths::from_env();
    let Ok(Some(auth)) = tasuke_models::cloud::auth_for(CloudProvider::OpenAi, &paths) else {
        return Vec::new();
    };
    tasuke_models::cloud::check(CloudProvider::OpenAi, auth.bearer()).unwrap_or_default()
}

/// Check `key` with its provider and, if it's good, keep it in the keyring:
/// the account's models by name, or why not.
pub fn connect(p: CloudProvider, key: &ApiKey) -> Result<Vec<String>, String> {
    let models = tasuke_models::cloud::check(p, key).map_err(|e| crate::app::check_words(p, &e))?;
    secrets::store(p, key).map_err(|e| format!("The key is good, but the keyring couldn't keep it: {e}"))?;
    Ok(models.into_iter().map(|m| m.name).collect())
}

/// Sign out of ChatGPT (when OpenAI is using a ChatGPT subscription, preserving
/// any separate OpenAI Platform API key), or remove the keyring API key when no
/// ChatGPT subscription is active.
pub fn disconnect(p: CloudProvider) -> Vec<(CloudProvider, Account)> {
    let paths = Paths::from_env();
    if p == CloudProvider::Google {
        if let Err(e) = tasuke_models::acp::logout(&paths) {
            log::warn!("signing out of Antigravity ACP: {e}");
        }
        return accounts();
    }
    if p == CloudProvider::Anthropic && tasuke_models::claude_cli::is_linked(&paths) {
        if let Err(e) = tasuke_models::claude_cli::unlink(&paths) {
            log::warn!("unlinking Claude Code CLI: {e}");
        }
        tasuke_agent::shutdown_warm_claude();
        return accounts();
    }
    if p == CloudProvider::OpenAi
        && matches!(tasuke_models::chatgpt::status(&paths), tasuke_models::ChatGptStatus::SignedIn { .. })
    {
        if let Err(e) = tasuke_models::chatgpt::sign_out(&paths) {
            log::warn!("signing out of ChatGPT: {e}");
        }
        return accounts();
    }
    if let Err(e) = secrets::clear(p) {
        log::warn!("removing the {} key: {e}", p.company());
    }
    accounts()
}

/// Remove only the stored Platform API key from the keyring (keeping any
/// ChatGPT subscription sign-in intact).
pub fn remove_api_key(p: CloudProvider) -> Vec<(CloudProvider, Account)> {
    if let Err(e) = secrets::clear(p) {
        log::warn!("removing the {} key: {e}", p.company());
    }
    accounts()
}

/// Time a model on its own thread, as `tasuke bench` does, and keep the
/// result in `speeds.toml`. Its steps and result come back as messages.
pub fn measure(
    env: &Env,
    key: String,
    cloud: Option<tasuke_models::CloudModelRef>,
    catalog: &Catalog,
    hw: Option<Hardware>,
    stream: Option<MsgSender<Msg>>,
) {
    let Some(stream) = stream else { return };
    let path = tasuke_models::Speeds::path(&env.paths);
    let entry = catalog.get(&ModelId::new(key.clone())).cloned();
    let _ = std::thread::Builder::new().name("tasuke-measure".into()).spawn(move || {
        let mut o = agent::Options::from_config();
        let on = match (&cloud, &entry, &hw) {
            (Some(r), _, _) => {
                o.use_cloud(r.provider, &r.id);
                r.provider.company().to_owned()
            }
            (None, Some(e), Some(hw)) => {
                o.use_local(e.id.as_str());
                let fit = tasuke_models::fit::fit(e, hw, tasuke_models::FitOptions::default());
                tasuke_models::speeds::place(&fit, hw)
            }
            (None, _, _) => {
                stream.send(Msg::Measured(key, Err("it isn't in the catalog".into())));
                return;
            }
        };
        o.resolve_key();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let step_key = key.clone();
        let result = agent::bench::measure(&o, &cancel, &mut |s| {
            stream.send(Msg::Measuring(step_key.clone(), s.to_owned()));
        })
        .map(|speed| speed.measured(&on));
        if let Ok(m) = &result {
            let mut speeds = tasuke_models::Speeds::load(&path);
            speeds.record(&key, m.clone());
            if let Err(e) = speeds.save(&path) {
                log::warn!("saving the timing: {e}");
            }
        }
        stream.send(Msg::Measured(key, result));
    });
}

/// Apply catalog capabilities (vision, coords, reasoning, sampling) for a local model.
fn apply_catalog_options(options: &mut agent::Options, catalog: &tasuke_models::Catalog) {
    if options.provider.is_some() {
        return;
    }
    let Some(entry) = catalog.get(&tasuke_models::ModelId::new(options.model.clone())) else {
        return;
    };
    options.vision = entry.vision.is_some();
    if let Some(v) = entry.vision {
        options.coords = match v.coords {
            tasuke_models::Coords::Pixel => agent::Coords::Pixel,
            tasuke_models::Coords::Norm1000 => agent::Coords::Norm1000,
            tasuke_models::Coords::Norm1 => agent::Coords::Norm1,
        };
    }
    options.keep_reasoning |= entry.keep_reasoning;
    for (k, v) in &entry.sampling {
        if let Ok(j) = serde_json::to_value(v) {
            options.request_params.entry(k.clone()).or_insert(j);
        }
    }
    if !entry.template_kwargs.is_empty()
        && !options.request_params.contains_key("chat_template_kwargs")
        && let Ok(j) = serde_json::to_value(&entry.template_kwargs)
    {
        options.request_params.insert("chat_template_kwargs".into(), j);
    }
    options.apply_thinking_effort(options.thinking_effort);
}

/// Error from dispatching a local GUI turn to `tasuke-daemon`.
#[derive(Clone, Debug)]
pub enum LocalDaemonStartErr {
    /// Socket vanished, daemon restarted, or I/O timed out — safe to fall back in-process.
    Transport(String),
    /// Daemon explicitly rejected the turn request (e.g. empty prompt, busy session).
    Rejected(String),
}

/// Start a turn of `id` with `text` and optional `attachments`, routing through
/// the local `tasuke-daemon` when connected with thin-client override parity so
/// other windows and tailnet peers can watch and interact live mid-stream.
pub fn start(
    t: &mut Tasuke,
    id: ConvId,
    text: &str,
    attachments: &[crate::attachments::Attachment],
    cx: &mut Cx<Msg>,
) {
    let Backend::Live(env) = &t.backend else { return };
    let data = env.data.clone();
    let paths = env.paths.clone();
    let socket = paths.daemon_socket();
    let use_daemon = t.daemon_connected && t.daemon_thin_client && socket.exists();
    if !use_daemon {
        start_in_process(t, id, text, attachments, cx);
        return;
    }
    let tools_cfg = t.tools_panel.config.clone();
    let effort = t.models.effort;
    let choice = t.models.current_choice();
    let Some(c) = t.conversation_mut(id) else { return };
    if c.session.is_none() {
        match agent::Session::create_in_project(&data, c.project.as_deref()) {
            Ok(s) => c.session = Some(s),
            Err(e) => {
                c.transcript.apply(
                    Event::Error { text: format!("The conversation couldn't be saved: {e}"), retryable: true },
                    0,
                );
                return;
            }
        }
    }
    let Some(sid) = c.session.as_ref().map(|s| s.id().clone()) else { return };
    let mut overrides = tasuke_daemon::TurnOverrides {
        act: Some(c.act),
        permission_mode: Some(c.permission_mode),
        tools: Some(tools_cfg),
        desktop_control: Some(c.desktop),
        screen_vision: Some(c.screen_vision),
        clipboard: Some(c.clipboard),
        vision_policy: Some(if c.screen_vision { agent::VisionPolicy::Auto } else { agent::VisionPolicy::Off }),
        project: c.project.clone(),
        thinking_effort: effort,
        attachments: attachments.iter().map(crate::attachments::Attachment::to_agent).collect(),
        ..tasuke_daemon::TurnOverrides::default()
    };
    match choice {
        Some(crate::app::ModelChoice::Cloud(r)) => {
            overrides.provider = Some(r.provider);
            overrides.model = Some(r.id);
        }
        Some(crate::app::ModelChoice::Peer { host, id }) => {
            overrides.model_host = Some(host);
            overrides.model = Some(id.0);
        }
        Some(crate::app::ModelChoice::Local(id)) => {
            overrides.model = Some(id.0);
        }
        None => {}
    }
    c.daemon_running = true;
    c.local_daemon_turn = true;
    if t.chip.state == ModelState::Asleep {
        t.chip.state = ModelState::Loading;
    }
    let prompt = text.to_owned();
    let fallback_atts = attachments.to_vec();
    cx.spawn(move || {
        let res = tasuke_daemon::DaemonClient::new(&socket)
            .with_timeout(std::time::Duration::from_secs(5))
            .start_turn(Some(sid), prompt.clone(), tasuke_daemon::TurnSource::Chat, overrides, None)
            .map(|_| ())
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::Other {
                    LocalDaemonStartErr::Rejected(e.to_string())
                } else {
                    LocalDaemonStartErr::Transport(e.to_string())
                }
            });
        Msg::LocalDaemonTurnStarted { conv_id: id, text: prompt, attachments: fallback_atts, result: res }
    });
}

/// Run a turn of `id` directly inside the window process (used when no local
/// thin-client-capable `tasuke-daemon` is reachable).
pub fn start_in_process(
    t: &mut Tasuke,
    id: ConvId,
    text: &str,
    attachments: &[crate::attachments::Attachment],
    cx: &mut Cx<Msg>,
) {
    let Backend::Live(env) = &t.backend else { return };
    let stream = t.stream().cloned();
    let data = env.data.clone();
    let paths = env.paths.clone();
    let tools_cfg = t.tools_panel.config.clone();
    let catalog = t.models.catalog.clone();
    let effort = t.models.effort;
    let Some(c) = t.conversation_mut(id) else { return };
    if c.session.is_none() {
        match agent::Session::create_in_project(&data, c.project.as_deref()) {
            Ok(s) => c.session = Some(s),
            Err(e) => {
                c.transcript.apply(
                    Event::Error { text: format!("The conversation couldn't be saved: {e}"), retryable: true },
                    0,
                );
                return;
            }
        }
    }
    let Some(session) = &c.session else { return };
    let mut options = agent::Options::from_config();
    options.thinking_effort = effort;
    apply_catalog_options(&mut options, &catalog);
    options.apply_thinking_effort(effort);
    options.act = c.act;
    options.set_permission_mode(c.permission_mode);
    options.tools = tools_cfg;
    options.desktop_control = c.desktop;
    options.screen_vision = c.screen_vision;
    options.clipboard = c.clipboard;
    options.project = c.project.clone();
    options.vision_policy = if c.screen_vision { agent::VisionPolicy::Auto } else { agent::VisionPolicy::Off };
    options.attachments = attachments.iter().map(crate::attachments::Attachment::to_agent).collect();
    options.fleet = Some(std::sync::Arc::new(tasuke_daemon::DaemonFleetBridge::from_paths(&paths)));
    let handle = agent::Agent::start(session, text, options);
    if let Some(s) = stream {
        handle.set_waker(move || {
            s.send(Msg::Woke(id));
        });
    }
    c.turn = Some(Turn::Live(Live { handle }));
    if t.chip.state == ModelState::Asleep {
        t.chip.state = ModelState::Loading;
    }
    let _ = cx;
}

/// Generate a clean short conversation title off the UI thread and persist it
/// to `session` as an automatic `Record::Title`. Returns `true` when work was spawned.
pub fn generate_title(t: &Tasuke, id: ConvId, force: bool, cx: &mut Cx<Msg>) -> bool {
    let Backend::Live(env) = &t.backend else { return false };
    let Some(c) = t.conversation(id).filter(|c| !c.is_remote() && c.session.is_some()) else { return false };
    if !force && c.title_manual {
        return false;
    }
    let user_prompt = c
        .transcript
        .items
        .iter()
        .find_map(|item| match &item.body {
            crate::transcript::Body::User { text, .. } if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        });
    let Some(user_prompt) = user_prompt else { return false };
    let assistant_reply = c.transcript.items.iter().find_map(|item| match &item.body {
        crate::transcript::Body::Answer(a) if !a.text.trim().is_empty() => Some(a.text.clone()),
        _ => None,
    });
    let data = env.data.clone();
    let paths = env.paths.clone();
    let catalog = t.models.catalog.clone();
    let chosen = t.models.resolved_title_model();
    cx.spawn(move || {
        let mut opts = agent::Options::from_config();
        opts.data_dir = data;
        opts.fleet = Some(std::sync::Arc::new(tasuke_daemon::DaemonFleetBridge::from_paths(&paths)));
        match chosen {
            Some(crate::app::ModelChoice::Cloud(r)) => opts.use_cloud(r.provider, &r.id),
            Some(crate::app::ModelChoice::Peer { host, id }) => {
                opts.use_peer_model(&host, id.as_str());
                apply_catalog_options(&mut opts, &catalog);
            }
            Some(crate::app::ModelChoice::Local(id)) => {
                opts.use_local(id.as_str());
                apply_catalog_options(&mut opts, &catalog);
            }
            None => apply_catalog_options(&mut opts, &catalog),
        }
        match agent::generate_title(&opts, &user_prompt, assistant_reply.as_deref()) {
            Some(title) => Msg::TitleGenerated(id, title, force),
            None => Msg::TitleFailed(id),
        }
    });
    true
}

/// The system prompt as it's kept, and what's added to it in a new
/// conversation with `tools`. Off the window's thread: it reads the skills
/// and the memory.
pub fn read_prompt(paths: &Paths, tools: tasuke_models::ToolsConfig) -> crate::prompt::PromptRead {
    let mut options = agent::Options::from_config();
    options.tools = tools;
    let added = agent::added_to_prompt(&options).into_iter().map(|p| (p.about.to_owned(), p.words)).collect();
    crate::prompt::PromptRead { own: tasuke_models::prompt::own(paths).map_err(|e| e.to_string()), added }
}

/// Keep `own` as the system prompt, or go back to the built-in one.
pub fn keep_prompt(env: &Env, own: Option<&str>) -> Result<(), String> {
    match own {
        Some(text) => tasuke_models::prompt::keep(&env.paths, text),
        None => tasuke_models::prompt::forget(&env.paths),
    }
    .map_err(|e| e.to_string())
}

/// The notes, working state, custom tables, and backup snapshots in `memory.db`.
pub fn memory_snapshot(env: &Env) -> MemorySnapshot {
    memory_in(&env.data)
}

fn note(n: &agent::Note) -> Note {
    Note {
        id: n.id.as_str().to_owned(),
        text: n.text.clone(),
        created: millis(n.created),
        category: n.category.clone(),
        tags: n.tags.clone(),
        pinned: n.pinned,
        global: n.global,
        projects: n.projects.clone(),
        sessions: n.sessions.clone(),
    }
}

fn state(s: &agent::StateEntry) -> StateItem {
    StateItem { scope: s.scope.clone(), key: s.key.clone(), value: s.value.clone() }
}

fn table(t: agent::CustomTable) -> TableItem {
    TableItem { name: t.name, kind: t.kind, columns: t.columns, row_count: t.row_count }
}

/// A project; `look` at its folders on this computer, if it's one here now.
fn project(p: &agent::Project, look: bool) -> ProjectItem {
    ProjectItem {
        id: p.id.clone(),
        name: p.name.clone(),
        paths: p
            .paths
            .iter()
            .map(|path| ProjectPathItem {
                path: path.display().to_string(),
                exists: !look || path.is_dir(),
                git_branch: look.then(|| agent::projects::inspect_git_branch(path)).flatten(),
                git_repo: look.then(|| agent::projects::inspect_git_repo_slug(path)).flatten(),
                git_pr: None,
            })
            .collect(),
        description: p.description.clone(),
        last_used: millis(p.updated),
    }
}

fn memory_in(data: &agent::DataDir) -> MemorySnapshot {
    agent::Memory::load(data)
        .map(|m| MemorySnapshot {
            notes: m.list().iter().map(note).collect(),
            states: m.states().iter().map(state).collect(),
            tables: m.custom_tables().into_iter().map(table).collect(),
            snapshots: m
                .list_snapshots()
                .into_iter()
                .map(|s| SnapshotItem {
                    filename: s.filename,
                    tier: s.tier.as_str().to_owned(),
                    created: millis(s.created),
                    label: s.label,
                    bytes: s.bytes,
                })
                .collect(),
            projects: m.projects().iter().map(|p| project(p, true)).collect(),
        })
        .unwrap_or_default()
}

/// Do `f` to the memory on this computer.
fn with_memory<T>(
    data: &agent::DataDir,
    f: impl FnOnce(&mut agent::Memory) -> Result<T, agent::MemoryError>,
) -> Result<T, String> {
    agent::Memory::load(data).and_then(|mut m| f(&mut m)).map_err(|e| e.to_string())
}

/// What's in each of `backups`, and what's in the tables now. The hourly,
/// the daily and the weekly backup are often one file by several names,
/// which is read once.
pub fn read_backups(data: &agent::DataDir, backups: &[String]) -> BackupsRead {
    use std::os::unix::fs::MetadataExt;
    let Ok(m) = agent::Memory::load(data) else { return BackupsRead::default() };
    let figures = |tables: Vec<agent::TableContents>| tables.into_iter().map(|t| (table(t.table), t.digest));
    let mut seen: HashMap<(u64, u64), Result<Arc<Contents>, String>> = HashMap::new();
    let read = |file: &String| {
        let c = m.backup_contents(file).map_err(|e| e.to_string())?;
        Ok(Arc::new(Contents {
            notes: c.notes.iter().map(note).collect(),
            states: c.states.iter().map(state).collect(),
            projects: c.projects.iter().map(|p| project(p, false)).collect(),
            tables: figures(c.tables).collect(),
        }))
    };
    let backups = backups
        .iter()
        .map(|file| {
            let is = std::fs::metadata(m.backup_dir().join(file)).map(|f| (f.dev(), f.ino()));
            let contents = match is {
                Ok(is) => seen.entry(is).or_insert_with(|| read(file)).clone(),
                Err(e) => Err(e.to_string()),
            };
            (file.clone(), contents)
        })
        .collect();
    let tables = m.table_contents().map(|t| figures(t).map(|(t, d)| (t.name, d)).collect()).unwrap_or_default();
    BackupsRead { backups, tables }
}

pub fn table_rows(
    data: &agent::DataDir,
    backup: Option<&str>,
    name: &str,
    find: &str,
    sort: Option<(String, bool)>,
    limit: usize,
) -> Result<Rows, String> {
    let look = agent::TableLook { table: name.to_owned(), find: find.to_owned(), sort, limit };
    let got = with_memory(data, |m| m.table_rows(backup, &look))?;
    let rows = got.rows.into_iter().map(|r| Row { id: r.id, cells: r.cells.into_iter().map(cell).collect() });
    Ok(Rows {
        rows: rows.collect(),
        found: got.found,
        editable: got.editable && backup.is_none(),
        number: got.number,
        table: table(got.table),
    })
}

fn cell(c: agent::Cell) -> Cell {
    match c {
        agent::Cell::Null => Cell::Null,
        agent::Cell::Integer(i) => Cell::Integer(i),
        agent::Cell::Real(f) => Cell::Real(f),
        agent::Cell::Text(t) => Cell::Text(t),
        agent::Cell::Blob(b) => Cell::Blob(b),
    }
}

fn kept_cell(c: &Cell) -> agent::Cell {
    match c {
        Cell::Null => agent::Cell::Null,
        Cell::Integer(i) => agent::Cell::Integer(*i),
        Cell::Real(f) => agent::Cell::Real(*f),
        Cell::Text(t) => agent::Cell::Text(t.clone()),
        Cell::Blob(b) => agent::Cell::Blob(b.clone()),
    }
}

const NO_ROW: &str = "this row can't be changed by itself";

pub fn edit_row(env: &Env, table: &str, row: Option<i64>, changes: &[(String, Cell)]) -> Result<(), String> {
    let row = row.ok_or(NO_ROW)?;
    let changes: Vec<_> = changes.iter().map(|(c, v)| (c.clone(), kept_cell(v))).collect();
    with_memory(&env.data, |m| m.edit_row(table, row, &changes))
}

pub fn delete_row(env: &Env, table: &str, row: Option<i64>) -> Result<(), String> {
    let row = row.ok_or(NO_ROW)?;
    with_memory(&env.data, |m| m.delete_row(table, row).map(|_| ()))
}

/// Put a row back as it was: one that was `deleted`, or one written over.
pub fn put_row_back(env: &Env, table: &str, row: &Row, deleted: bool) -> Result<(), String> {
    let cells: Vec<_> = row.cells.iter().map(kept_cell).collect();
    with_memory(&env.data, |m| {
        if deleted {
            return m.put_row_back(table, &agent::TableRow { id: row.id, cells });
        }
        let look = agent::TableLook { table: table.to_owned(), limit: 1, ..agent::TableLook::default() };
        let columns = m.table_rows(None, &look)?.table.columns;
        let changes: Vec<_> = columns.into_iter().zip(cells).collect();
        m.edit_row(table, row.id.unwrap_or_default(), &changes)
    })
}

/// Put one table back as it is in a backup. What's here is backed up first:
/// the name of that backup.
pub fn bring_back_table(env: &Env, backup: &str, table: &str) -> Result<String, String> {
    with_memory(&env.data, |m| m.bring_back_table(backup, table).map(|s| s.filename))
}

pub fn forget(env: &Env, id: &str) -> Result<(), String> {
    with_memory(&env.data, |m| m.remove(&agent::NoteId::new(id)).map(|_| ()))
}

pub fn edit_note(env: &Env, n: &Note) -> Result<(), String> {
    let edit = agent::NoteEdit {
        text: n.text.clone(),
        category: n.category.clone(),
        tags: n.tags.clone(),
        pinned: n.pinned,
        global: n.global,
        projects: n.projects.clone(),
    };
    with_memory(&env.data, |m| m.edit_note(&agent::NoteId::new(&n.id), &edit).map(|_| ()))
}

/// Put a note back as it was, with its id and its date.
pub fn put_note_back(env: &Env, n: &Note) -> Result<(), String> {
    let kept = agent::Note {
        id: agent::NoteId::new(&n.id),
        text: n.text.clone(),
        created: agent::Timestamp((n.created / 1000).max(0) as u64),
        category: n.category.clone(),
        tags: n.tags.clone(),
        pinned: n.pinned,
        access_count: 0,
        global: n.global,
        projects: n.projects.clone(),
        sessions: n.sessions.clone(),
    };
    with_memory(&env.data, |m| m.put_note_back(&kept).map(|_| ()))
}

pub fn set_state(env: &Env, s: &StateItem) -> Result<(), String> {
    with_memory(&env.data, |m| m.set_state(&s.scope, &s.key, &s.value).map(|_| ()))
}

pub fn remember_note(env: &Env, text: &str, project: Option<&str>) {
    if let Ok(mut m) = agent::Memory::load(&env.data) {
        let res = match project {
            Some(p) => m.add_scoped(text, "general", &[], false, Some(false), &[p.to_owned()], &[]),
            None => m.add(text),
        };
        if let Err(e) = res {
            log::warn!("remembering note: {e}");
        }
    }
}

pub fn save_project(
    env: &Env,
    id: &str,
    name: &str,
    paths: &[String],
    description: &str,
) -> Result<String, String> {
    let mut m = agent::Memory::load(&env.data).map_err(|e| e.to_string())?;
    let path_bufs: Vec<std::path::PathBuf> = paths.iter().map(|s| agent::projects::expand_project_path(s)).collect();
    let proj = if id.trim().is_empty() {
        m.create_project("", name, &path_bufs, description)
    } else {
        m.upsert_project(id, name, &path_bufs, description)
    }
    .map_err(|e| e.to_string())?;
    Ok(proj.id)
}

pub fn add_project_folders(env: &Env, id: &str, paths: &[std::path::PathBuf]) -> Result<(), String> {
    let mut m = agent::Memory::load(&env.data).map_err(|e| e.to_string())?;
    for p in paths {
        m.add_project_path(id, p.to_path_buf()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn remove_project_folder(env: &Env, id: &str, path: &str) -> Result<(), String> {
    let mut m = agent::Memory::load(&env.data).map_err(|e| e.to_string())?;
    let expanded = agent::projects::expand_project_path(path);
    m.remove_project_path(id, &expanded).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn delete_project(env: &Env, id: &str) -> Result<(), String> {
    let mut m = agent::Memory::load(&env.data).map_err(|e| e.to_string())?;
    m.remove_project(id).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn touch_project(env: &Env, id: &str) {
    if let Ok(mut m) = agent::Memory::load(&env.data)
        && let Err(e) = m.touch_project(id)
    {
        log::warn!("updating project recency for {id}: {e}");
    }
}

fn import_source_to_ui(s: agent::import::ImportSource) -> crate::app::ImportSourceChoice {
    match s {
        agent::import::ImportSource::T3Code => crate::app::ImportSourceChoice::T3Code,
        agent::import::ImportSource::ClaudeCode => crate::app::ImportSourceChoice::ClaudeCode,
        agent::import::ImportSource::Codex => crate::app::ImportSourceChoice::Codex,
        agent::import::ImportSource::Antigravity => crate::app::ImportSourceChoice::Antigravity,
    }
}

fn import_source_from_ui(s: crate::app::ImportSourceChoice) -> agent::import::ImportSource {
    match s {
        crate::app::ImportSourceChoice::T3Code => agent::import::ImportSource::T3Code,
        crate::app::ImportSourceChoice::ClaudeCode => agent::import::ImportSource::ClaudeCode,
        crate::app::ImportSourceChoice::Codex => agent::import::ImportSource::Codex,
        crate::app::ImportSourceChoice::Antigravity => agent::import::ImportSource::Antigravity,
    }
}

pub fn inspect_import(
    source: crate::app::ImportSourceChoice,
    data: &agent::DataDir,
    include_t3code_sessions: bool,
) -> Result<crate::app::T3ImportPreview, String> {
    let preview = agent::import::inspect_source(import_source_from_ui(source), None, data, include_t3code_sessions)?;
    let projects = preview
        .projects
        .into_iter()
        .map(|p| crate::app::T3ImportProject {
            external_id: p.external_id,
            slug: p.slug,
            name: p.name,
            primary_path: p.paths.first().map(|d| d.display().to_string()).unwrap_or_default(),
            active_threads: p.active_threads,
            settled_threads: p.settled_threads,
            already_imported_threads: p.already_imported_threads,
            already_in_tasuke: p.already_in_tasuke,
            selected: true,
        })
        .collect();
    Ok(crate::app::T3ImportPreview {
        source,
        db_path: preview.source_path.display().to_string(),
        projects,
        scratch_active_threads: preview.scratch_active_threads,
        scratch_settled_threads: preview.scratch_settled_threads,
        scratch_already_imported: preview.scratch_already_imported,
        skipped_t3code_overlap: preview.skipped_t3code_overlap,
        skipped_native_tasuke: preview.skipped_native_tasuke,
    })
}

pub fn run_import(
    source: crate::app::ImportSourceChoice,
    data: &agent::DataDir,
    project_ids: Vec<String>,
    include_scratch: bool,
    include_t3code_sessions: bool,
    threads: crate::app::T3ImportThreads,
) -> Result<String, String> {
    let agent_source = import_source_from_ui(source);
    let scope = match threads {
        crate::app::T3ImportThreads::None => agent::import::ThreadScope::None,
        crate::app::T3ImportThreads::ActiveOnly => agent::import::ThreadScope::ActiveOnly,
        crate::app::T3ImportThreads::All => agent::import::ThreadScope::All,
    };
    let opts = agent::import::ImportOptions {
        project_ids,
        include_scratch_threads: include_scratch,
        threads: scope,
        include_t3code_sessions,
        dry_run: false,
    };
    let report = agent::import::import_source(agent_source, None, data, &opts)?;
    let mut parts = Vec::new();
    if report.projects_created > 0 {
        parts.push(format!("{} new project(s)", report.projects_created));
    }
    if report.projects_updated > 0 {
        parts.push(format!("{} updated", report.projects_updated));
    }
    if report.projects_existing > 0 {
        parts.push(format!("{} already in Tasuke", report.projects_existing));
    }
    if scope != agent::import::ThreadScope::None {
        parts.push(format!("{} conversation(s) imported", report.sessions_imported));
        if report.sessions_skipped_existing > 0 {
            parts.push(format!("{} already imported", report.sessions_skipped_existing));
        }
    }
    if parts.is_empty() {
        Ok(format!("Nothing new to import from {}.", source.label()))
    } else {
        Ok(format!("Imported from {}: {}.", source.label(), parts.join(", ")))
    }
}

/// Read the last-used project slug from `[window].last_project` in `config.toml`.
pub(crate) fn read_last_project(config: &Config) -> Option<String> {
    config
        .other
        .get("window")
        .and_then(|v| v.as_table())
        .and_then(|w| w.get("last_project"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub fn save_collapsed_projects(env: &Env, groups: &std::collections::BTreeSet<String>) -> Result<(), String> {
    let mut cfg = env.load_config_checked()?;
    let window = cfg
        .other
        .entry("window".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .ok_or("Cannot save sidebar: invalid [window] configuration")?;
    window.insert("collapsed_projects".into(), toml::Value::try_from(groups).map_err(|e| e.to_string())?);
    cfg.save(&env.paths).map_err(|e| format!("Could not save sidebar: {e}"))
}

pub fn save_completed_open(env: &Env, open: bool) -> Result<(), String> {
    let mut cfg = env.load_config_checked()?;
    let window = cfg
        .other
        .entry("window".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .ok_or("Cannot save sidebar: invalid [window] configuration")?;
    window.insert("completed_open".into(), toml::Value::Boolean(open));
    cfg.save(&env.paths).map_err(|e| format!("Could not save sidebar: {e}"))
}

pub fn save_chat_permissions(env: &Env, pin: Option<crate::app::ChatPermissions>) -> Result<(), String> {
    let mut cfg = env.load_config_checked()?;
    let window = cfg.other.entry("window".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut().ok_or("Cannot save permissions: invalid [window] configuration")?;
    if let Some(p) = pin {
        window.insert("chat_permissions".to_owned(), toml::Value::try_from(p).map_err(|e| e.to_string())?);
    } else {
        window.remove("chat_permissions");
    }
    cfg.save(&env.paths).map_err(|e| format!("Could not save chat permissions: {e}"))
}

/// Persist (or clear) `[window].last_project` in `config.toml` without
/// clobbering malformed files or other config sections.
pub fn save_last_project(env: &Env, project: Option<&str>) {
    let mut cfg = match env.load_config_checked() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("saving last_project: {e}");
            return;
        }
    };
    let clean = project.map(str::trim).filter(|s| !s.is_empty());
    match clean {
        Some(pid) => {
            let win = cfg
                .other
                .entry("window".to_owned())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if !win.is_table() {
                *win = toml::Value::Table(toml::Table::new());
            }
            if let Some(tbl) = win.as_table_mut() {
                tbl.insert("last_project".to_owned(), toml::Value::String(pid.to_owned()));
            }
        }
        None => {
            if let Some(tbl) = cfg.other.get_mut("window").and_then(|v| v.as_table_mut()) {
                tbl.remove("last_project");
                if tbl.is_empty() {
                    cfg.other.remove("window");
                }
            }
        }
    }
    if let Err(e) = cfg.save(&env.paths) {
        log::warn!("saving last_project: {e}");
    }
}

/// Inspect a local folder for existence and current git branch/repo (fast, pure Rust).
pub fn inspect_folder_item(path: &std::path::Path) -> crate::app::ProjectPathItem {
    crate::app::ProjectPathItem {
        path: path.display().to_string(),
        exists: path.is_dir(),
        git_branch: agent::projects::inspect_git_branch(path),
        git_repo: agent::projects::inspect_git_repo_slug(path),
        git_pr: None,
    }
}

/// Inspect local git repositories, using Tier 0 mtime fingerprints to skip
/// unchanged repos unless `force` is set.
pub fn inspect_git_repos(
    targets: &[(String, std::collections::HashMap<String, String>)],
    prev_fps: &std::collections::HashMap<String, u64>,
    force: bool,
) -> (Vec<(String, crate::git::GitRepoSnapshot)>, std::collections::HashMap<String, u64>) {
    use std::collections::HashMap;

    use agent::git_state::{DirtyKind, RepoOperation};
    use crate::git::{
        GitBranch, GitCommitSummary, GitDirtyFile, GitDirtyKind, GitDirtySummary, GitRepoOperation, GitRepoSnapshot,
        GitWorktree,
    };

    let mut updated = Vec::new();
    let mut fps = prev_fps.clone();
    // Folders of one repository (two projects on two of its worktrees) share a look.
    let mut looks: HashMap<std::path::PathBuf, (&HashMap<String, String>, agent::git_state::RepoSnapshot)> = HashMap::new();
    for (root_str, pr_bases) in targets {
        let root = std::path::Path::new(root_str);
        let Some(fp) = agent::git_state::git_fingerprint(root) else {
            fps.remove(root_str);
            continue;
        };
        if !force && prev_fps.get(root_str).copied() == Some(fp) {
            continue;
        }
        fps.insert(root_str.clone(), fp);
        let common = agent::git_state::common_dir(root);
        let shared = common.as_ref().and_then(|c| looks.get(c)).filter(|(bases, _)| *bases == pr_bases);
        let snap = if let Some((_, look)) = shared {
            let mut snap = look.clone();
            (snap.root, snap.fingerprint) = (root.display().to_string(), fp);
            snap
        } else {
            let Some(snap) = agent::git_state::inspect_repo(root, pr_bases) else {
                continue;
            };
            if let Some(common) = common {
                looks.insert(common, (pr_bases, snap.clone()));
            }
            snap
        };
        let worktrees = snap
            .worktrees
            .into_iter()
            .map(|w| GitWorktree {
                path: w.path,
                label: w.label,
                is_primary: w.is_primary,
                branch: w.branch,
                head_oid: w.head_oid,
                locked: w.locked,
                prunable: w.prunable,
                operation: w.operation.map(|op| match op {
                    RepoOperation::Merge => GitRepoOperation::Merge,
                    RepoOperation::Rebase => GitRepoOperation::Rebase,
                    RepoOperation::CherryPick => GitRepoOperation::CherryPick,
                    RepoOperation::Revert => GitRepoOperation::Revert,
                    RepoOperation::Bisect => GitRepoOperation::Bisect,
                }),
                dirty: GitDirtySummary {
                    staged: w.dirty.staged,
                    modified: w.dirty.modified,
                    untracked: w.dirty.untracked,
                    conflicted: w.dirty.conflicted,
                    added_lines: w.dirty.added_lines,
                    removed_lines: w.dirty.removed_lines,
                    files: w
                        .dirty
                        .files
                        .into_iter()
                        .map(|f| GitDirtyFile {
                            path: f.path,
                            status: match f.status {
                                DirtyKind::Modified => GitDirtyKind::Modified,
                                DirtyKind::Added => GitDirtyKind::Added,
                                DirtyKind::Deleted => GitDirtyKind::Deleted,
                                DirtyKind::Renamed => GitDirtyKind::Renamed,
                                DirtyKind::Untracked => GitDirtyKind::Untracked,
                                DirtyKind::Conflicted => GitDirtyKind::Conflicted,
                            },
                            staged: f.staged,
                            added: f.added,
                            removed: f.removed,
                        })
                        .collect(),
                },
            })
            .collect();
        let branches = snap
            .branches
            .into_iter()
            .map(|b| GitBranch {
                name: b.name,
                oid: b.oid,
                parent_branch: b.parent_branch,
                depth: b.depth,
                ahead: b.ahead,
                behind: b.behind,
                upstream: b.upstream,
                upstream_ahead: b.upstream_ahead,
                upstream_behind: b.upstream_behind,
                committer_unix: b.committer_unix,
                subject: b.subject,
                worktree_path: b.worktree_path,
                recent_commits: b
                    .recent_commits
                    .into_iter()
                    .map(|c| GitCommitSummary { sha: c.sha, subject: c.subject, committer_unix: c.committer_unix })
                    .collect(),
                is_trunk: b.is_trunk,
            })
            .collect();
        updated.push((
            root_str.clone(),
            GitRepoSnapshot {
                root: snap.root,
                common_dir: snap.common_dir,
                repo_slug: snap.repo_slug,
                default_branch: snap.default_branch,
                fingerprint: snap.fingerprint,
                worktrees,
                branches,
                fetched_at_secs: snap.fetched_at_secs,
                prs: HashMap::new(),
            },
        ));
    }
    (updated, fps)
}

/// Non-blocking batched PR/CI/mergeability refresh via `gh` CLI (one call per
/// repo; degrades silently when `gh` is unavailable, offline, or logged out).
pub fn refresh_git_prs_batched(
    repo_queries: &[(String, String)],
    branch_queries: &[(String, String, String)],
    conv_queries: &[(ConvId, String, u64)],
) -> (
    Vec<(String, Vec<crate::git::GitPrDetail>)>,
    Vec<(String, crate::app::PrInfo)>,
    Vec<(ConvId, crate::app::PrInfo)>,
) {
    use std::collections::HashMap;
    use std::process::{Command, Stdio};

    use crate::app::{PrInfo, PrState};
    use crate::git::{GitCiState, GitMergeability, GitPrDetail, GitReviewState};

    fn parse_state(state: Option<&str>, draft: bool) -> PrState {
        match state.unwrap_or("").to_ascii_uppercase().as_str() {
            "MERGED" => PrState::Merged,
            "CLOSED" => PrState::Closed,
            _ if draft => PrState::Draft,
            _ => PrState::Open,
        }
    }

    fn parse_mergeable(raw: Option<&str>, status: Option<&str>) -> GitMergeability {
        match raw.unwrap_or("").to_ascii_uppercase().as_str() {
            "MERGEABLE" => GitMergeability::Mergeable,
            "CONFLICTING" => GitMergeability::Conflicting,
            _ => match status.unwrap_or("").to_ascii_uppercase().as_str() {
                "DIRTY" => GitMergeability::Conflicting,
                "CLEAN" | "HAS_HOOKS" | "UNSTABLE" => GitMergeability::Mergeable,
                _ => GitMergeability::Unknown,
            },
        }
    }

    fn parse_review(raw: Option<&str>) -> GitReviewState {
        match raw.unwrap_or("").to_ascii_uppercase().as_str() {
            "APPROVED" => GitReviewState::Approved,
            "CHANGES_REQUESTED" => GitReviewState::ChangesRequested,
            "REVIEW_REQUIRED" => GitReviewState::ReviewRequired,
            _ => GitReviewState::None,
        }
    }

    fn parse_checks(val: &serde_json::Value) -> (GitCiState, u16, u16, Vec<String>) {
        let Some(items) = val.get("statusCheckRollup").and_then(serde_json::Value::as_array) else {
            return (GitCiState::None, 0, 0, Vec::new());
        };
        if items.is_empty() {
            return (GitCiState::None, 0, 0, Vec::new());
        }
        let mut total = 0u16;
        let mut passed = 0u16;
        let mut pending = false;
        let mut failed = Vec::new();
        for item in items {
            total = total.saturating_add(1);
            let name = item
                .get("name")
                .or_else(|| item.get("context"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("check");
            let status = item.get("status").and_then(serde_json::Value::as_str).unwrap_or("").to_ascii_uppercase();
            let conclusion = item
                .get("conclusion")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_ascii_uppercase();
            let ctx_state = item.get("state").and_then(serde_json::Value::as_str).unwrap_or("").to_ascii_uppercase();

            if !ctx_state.is_empty() {
                match ctx_state.as_str() {
                    "SUCCESS" => passed = passed.saturating_add(1),
                    "FAILURE" | "ERROR" => failed.push(name.to_owned()),
                    _ => pending = true,
                }
            } else if status == "COMPLETED" || !conclusion.is_empty() {
                match conclusion.as_str() {
                    "SUCCESS" | "SKIPPED" | "NEUTRAL" => passed = passed.saturating_add(1),
                    "FAILURE" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
                        failed.push(name.to_owned());
                    }
                    _ => pending = true,
                }
            } else {
                pending = true;
            }
        }
        let state = if !failed.is_empty() {
            GitCiState::Failure
        } else if pending {
            GitCiState::Pending
        } else if total > 0 {
            GitCiState::Success
        } else {
            GitCiState::None
        };
        (state, passed, total, failed)
    }

    // Quick presence check so offline/no-gh systems never spawn per-project processes.
    let gh_ok = Command::new("gh")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !gh_ok {
        return (Vec::new(), Vec::new(), Vec::new());
    }

    let mut repo_prs = Vec::new();
    let mut by_repo_num: HashMap<(String, u64), PrInfo> = HashMap::new();
    let mut by_root_branch: HashMap<(String, String), PrInfo> = HashMap::new();

    for (root, slug) in repo_queries {
        let Ok(out) = Command::new("gh")
            .current_dir(root)
            .args([
                "pr",
                "list",
                "--state",
                "all",
                "--limit",
                "30",
                "--json",
                "number,title,headRefName,baseRefName,state,isDraft,mergeable,mergeStateStatus,reviewDecision,statusCheckRollup,closingIssuesReferences,url",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let Ok(serde_json::Value::Array(items)) = serde_json::from_slice(&out.stdout) else {
            continue;
        };
        let mut details = Vec::new();
        for item in items {
            let Some(number) = item.get("number").and_then(serde_json::Value::as_u64) else {
                continue;
            };
            let Some(head_branch) = item.get("headRefName").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let state = parse_state(
                item.get("state").and_then(serde_json::Value::as_str),
                item.get("isDraft").and_then(serde_json::Value::as_bool).unwrap_or(false),
            );
            let title = item
                .get("title")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let base_branch = item.get("baseRefName").and_then(serde_json::Value::as_str).map(str::to_owned);
            let url = item.get("url").and_then(serde_json::Value::as_str).map(str::to_owned);
            let mergeable = parse_mergeable(
                item.get("mergeable").and_then(serde_json::Value::as_str),
                item.get("mergeStateStatus").and_then(serde_json::Value::as_str),
            );
            let review = parse_review(item.get("reviewDecision").and_then(serde_json::Value::as_str));
            let (ci, ci_passed, ci_total, failed_checks) = parse_checks(&item);
            let mut linked_issues = Vec::new();
            if let Some(refs) = item.get("closingIssuesReferences").and_then(serde_json::Value::as_array) {
                for r in refs {
                    if let Some(n) = r.get("number").and_then(serde_json::Value::as_u64)
                        && !linked_issues.contains(&n)
                    {
                        linked_issues.push(n);
                    }
                }
            }
            for n in crate::issues::extract_issue_numbers(head_branch) {
                if !linked_issues.contains(&n) {
                    linked_issues.push(n);
                }
            }
            let info = PrInfo { number, state, url: url.clone() };
            by_root_branch.entry((root.clone(), head_branch.to_owned())).or_insert_with(|| info.clone());
            if !slug.is_empty() {
                by_repo_num.entry((slug.clone(), number)).or_insert(info);
            }
            details.push(GitPrDetail {
                number,
                title,
                state,
                head_branch: head_branch.to_owned(),
                base_branch,
                url,
                mergeable,
                review,
                ci,
                ci_passed,
                ci_total,
                failed_checks,
                linked_issues,
            });
        }
        repo_prs.push((root.clone(), details));
    }

    let mut project_prs = Vec::new();
    for (pid, path, branch) in branch_queries {
        if let Some(info) = by_root_branch.get(&(path.clone(), branch.clone())) {
            project_prs.push((pid.clone(), info.clone()));
            continue;
        }
        let Ok(out) = Command::new("gh")
            .current_dir(path)
            .args([
                "pr",
                "list",
                "--head",
                branch,
                "--state",
                "all",
                "--limit",
                "1",
                "--json",
                "number,state,isDraft,url",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        if let Ok(serde_json::Value::Array(items)) = serde_json::from_slice(&out.stdout)
            && let Some(first) = items.first()
            && let Some(number) = first.get("number").and_then(serde_json::Value::as_u64)
        {
            let state = parse_state(
                first.get("state").and_then(serde_json::Value::as_str),
                first.get("isDraft").and_then(serde_json::Value::as_bool).unwrap_or(false),
            );
            let url = first.get("url").and_then(serde_json::Value::as_str).map(str::to_owned);
            project_prs.push((pid.clone(), PrInfo { number, state, url }));
        }
    }

    let mut view_cache: HashMap<(String, u64), Option<PrInfo>> = HashMap::new();
    let mut conv_prs = Vec::new();
    for (cid, repo, num) in conv_queries {
        let key = (repo.clone(), *num);
        if let Some(info) = by_repo_num.get(&key) {
            conv_prs.push((*cid, info.clone()));
            continue;
        }
        let info = view_cache
            .entry(key)
            .or_insert_with(|| {
                let out = Command::new("gh")
                    .args([
                        "pr",
                        "view",
                        &num.to_string(),
                        "--repo",
                        repo,
                        "--json",
                        "number,state,isDraft,url",
                    ])
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output()
                    .ok()?;
                if !out.status.success() {
                    return None;
                }
                let val: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
                let number = val.get("number").and_then(serde_json::Value::as_u64).unwrap_or(*num);
                let state = parse_state(
                    val.get("state").and_then(serde_json::Value::as_str),
                    val.get("isDraft").and_then(serde_json::Value::as_bool).unwrap_or(false),
                );
                let url = val.get("url").and_then(serde_json::Value::as_str).map(str::to_owned);
                Some(PrInfo { number, state, url })
            })
            .clone();
        if let Some(pr) = info {
            conv_prs.push((*cid, pr));
        }
    }

    (repo_prs, project_prs, conv_prs)
}

/// Fetch failing GitHub Actions check logs for a PR using `tasuke_agent::pr_ci`.
pub fn fetch_pr_failed_logs(req: &crate::git::GitFixCiRequest) -> Result<String, String> {
    let cwd = req
        .worktree_path
        .as_deref()
        .map(std::path::Path::new)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| std::path::Path::new(&req.repo_root));
    let pr_ref = req.pr_url.as_deref().map(str::to_owned).unwrap_or_else(|| req.pr_number.to_string());
    let report = agent::pr_ci::fetch_failed_logs(cwd, Some(&pr_ref), agent::pr_ci::DEFAULT_UI_LOG_CHARS)?;
    Ok(report.format_for_prompt())
}

/// Send desktop notifications (`notify-send`) for PR/CI state transitions on a background thread.
pub fn notify_pr_transitions(transitions: Vec<crate::git::PrTransition>) {
    if transitions.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for t in transitions {
            let urgency = if t.is_urgent() { "critical" } else { "normal" };
            let title = t.notification_title();
            let _ = std::process::Command::new("notify-send")
                .args(["-a", "Tasuke", "-u", urgency, &title, &t.detail])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    });
}

/// Non-blocking batched GitHub issues refresh via `gh` CLI (one call per repo).
/// Degrades gracefully with a quiet notice when `gh` is missing or unauthenticated.
pub fn refresh_git_issues(repo_queries: &[(String, String)]) -> (Vec<crate::issues::RepoIssues>, Option<String>) {
    use std::process::{Command, Stdio};
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::issues::{IssueComment, IssueItem, IssueState, RepoIssues, parse_rfc3339_unix};

    const MAX_BODY_BYTES: usize = 16 * 1024;
    const MAX_COMMENTS: usize = 20;

    fn cap_utf8(s: &str, max_bytes: usize) -> String {
        if s.len() <= max_bytes {
            return s.to_owned();
        }
        let mut end = max_bytes;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}\n\n…", &s[..end])
    }

    let gh_ok = Command::new("gh")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !gh_ok {
        return (
            Vec::new(),
            Some("Install GitHub CLI (`gh`) and run `gh auth login` to view issues.".into()),
        );
    }

    let viewer_login = Command::new("gh")
        .args(["api", "user", "--jq", ".login"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty());

    let fetched_at_secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut results = Vec::new();
    let mut global_notice: Option<String> = None;

    for (root, slug) in repo_queries {
        let Ok(out) = Command::new("gh")
            .current_dir(root)
            .args([
                "issue",
                "list",
                "--state",
                "all",
                "--limit",
                "50",
                "--json",
                "number,title,state,author,assignees,labels,body,url,createdAt,updatedAt,comments",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .output()
        else {
            results.push(RepoIssues {
                root: root.clone(),
                repo_slug: (!slug.is_empty()).then(|| slug.clone()),
                items: Vec::new(),
                viewer_login: viewer_login.clone(),
                fetched_at_secs,
                error: Some("Couldn't run `gh issue list`.".into()),
            });
            continue;
        };

        if !out.status.success() {
            let err_text = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let err_lower = err_text.to_ascii_lowercase();
            let is_auth = err_lower.contains("auth login")
                || err_lower.contains("not logged into")
                || err_lower.contains("bad credentials")
                || err_lower.contains("token")
                || err_lower.contains("http 401");
            if is_auth {
                global_notice = Some("Sign in with `gh auth login` to load GitHub issues.".into());
            }
            let repo_err = if is_auth {
                Some("Sign in with `gh auth login` to load issues.".into())
            } else if err_text.is_empty() {
                Some("Couldn't load issues from GitHub.".into())
            } else {
                Some(cap_utf8(&err_text, 240))
            };
            results.push(RepoIssues {
                root: root.clone(),
                repo_slug: (!slug.is_empty()).then(|| slug.clone()),
                items: Vec::new(),
                viewer_login: viewer_login.clone(),
                fetched_at_secs,
                error: repo_err,
            });
            continue;
        }

        let Ok(serde_json::Value::Array(raw_items)) = serde_json::from_slice(&out.stdout) else {
            results.push(RepoIssues {
                root: root.clone(),
                repo_slug: (!slug.is_empty()).then(|| slug.clone()),
                items: Vec::new(),
                viewer_login: viewer_login.clone(),
                fetched_at_secs,
                error: Some("Unexpected response from `gh issue list`.".into()),
            });
            continue;
        };

        let mut items = Vec::with_capacity(raw_items.len());
        for val in raw_items {
            let Some(number) = val.get("number").and_then(serde_json::Value::as_u64) else {
                continue;
            };
            let title = val.get("title").and_then(serde_json::Value::as_str).unwrap_or("").trim().to_owned();
            let state = match val.get("state").and_then(serde_json::Value::as_str).unwrap_or("").to_ascii_uppercase().as_str() {
                "CLOSED" => IssueState::Closed,
                _ => IssueState::Open,
            };
            let author = val
                .get("author")
                .and_then(|a| a.get("login"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let assignees = val
                .get("assignees")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|a| a.get("login").and_then(serde_json::Value::as_str).map(str::to_owned))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let labels = val
                .get("labels")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|l| l.get("name").and_then(serde_json::Value::as_str).map(str::to_owned))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let body = val
                .get("body")
                .and_then(serde_json::Value::as_str)
                .map(|b| cap_utf8(b, MAX_BODY_BYTES))
                .unwrap_or_default();
            let url = val.get("url").and_then(serde_json::Value::as_str).map(str::to_owned);
            let created_at_secs = val
                .get("createdAt")
                .and_then(serde_json::Value::as_str)
                .and_then(parse_rfc3339_unix)
                .unwrap_or(0);
            let updated_at_secs = val
                .get("updatedAt")
                .and_then(serde_json::Value::as_str)
                .and_then(parse_rfc3339_unix)
                .unwrap_or(created_at_secs);
            let (comments, comment_count) = match val.get("comments").and_then(serde_json::Value::as_array) {
                Some(arr) => {
                    let count = arr.len();
                    let start = count.saturating_sub(MAX_COMMENTS);
                    let parsed = arr[start..]
                        .iter()
                        .map(|c| IssueComment {
                            author: c
                                .get("author")
                                .and_then(|a| a.get("login"))
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("unknown")
                                .to_owned(),
                            body: c
                                .get("body")
                                .and_then(serde_json::Value::as_str)
                                .map(|b| cap_utf8(b, 4096))
                                .unwrap_or_default(),
                            created_at_secs: c
                                .get("createdAt")
                                .and_then(serde_json::Value::as_str)
                                .and_then(parse_rfc3339_unix)
                                .unwrap_or(0),
                        })
                        .collect::<Vec<_>>();
                    (parsed, count)
                }
                None => (Vec::new(), 0),
            };
            items.push(IssueItem {
                number,
                title,
                state,
                author,
                assignees,
                labels,
                body,
                url,
                created_at_secs,
                updated_at_secs,
                comments,
                comment_count,
            });
        }
        items.sort_by(|a, b| b.updated_at_secs.cmp(&a.updated_at_secs).then_with(|| b.number.cmp(&a.number)));
        results.push(RepoIssues {
            root: root.clone(),
            repo_slug: (!slug.is_empty()).then(|| slug.clone()),
            items,
            viewer_login: viewer_login.clone(),
            fetched_at_secs,
            error: None,
        });
    }

    (results, global_notice)
}

/// Open a folder in Hako (Aizome's file manager).
pub fn open_in_hako(path: &str) -> Result<(), String> {
    let expanded = agent::projects::expand_project_path(path);
    std::process::Command::new("aizome-hako")
        .arg(&expanded)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("couldn't open Hako: {e}"))
}

/// Open Aizome's native Hako file chooser (`aizome-portal --file-chooser`) in
/// directory-picking mode and return the selected folder(s). Returns an empty
/// `Vec` if the user cancels.
pub fn pick_folders_with_hako(
    initial_dir: Option<std::path::PathBuf>,
    title: &str,
    accept_label: &str,
) -> Result<Vec<crate::app::ProjectPathItem>, String> {
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::process::{Command, Stdio};

    let start_dir = initial_dir.filter(|p| p.is_dir()).or_else(|| {
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from)?;
        let work = home.join("work");
        if work.is_dir() { Some(work) } else { Some(home) }
    });

    let mut req = serde_json::json!({
        "mode": "open",
        "app_id": crate::app::APP_ID,
        "parent_window": "",
        "title": title,
        "accept_label": accept_label,
        "multiple": true,
        "directory": true,
    });
    if let Some(dir) = &start_dir {
        req["current_folder"] = serde_json::json!(dir.as_os_str().as_bytes());
    }
    let payload = serde_json::to_vec(&req).map_err(|e| format!("request serialization failed: {e}"))?;

    let mut child = Command::new("aizome-portal")
        .arg("--file-chooser")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .or_else(|_| {
            Command::new("/run/current-system/sw/bin/aizome-portal")
                .arg("--file-chooser")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
        })
        .map_err(|e| format!("couldn't open Hako folder picker (aizome-portal): {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&payload).map_err(|e| format!("couldn't send picker request: {e}"))?;
    }
    let output = child.wait_with_output().map_err(|e| format!("folder picker failed: {e}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            format!("folder picker exited with {}", output.status)
        } else {
            format!("folder picker failed: {err}")
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let trimmed = stdout.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }
    let val: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|e| format!("couldn't read folder picker answer: {e}"))?;
    let uris = val.get("uris").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let mut picked = Vec::new();
    for u in uris {
        let Some(raw) = u.as_str() else { continue };
        if let Some(path) = decode_file_uri(raw) {
            picked.push(inspect_folder_item(&path));
        }
    }
    Ok(picked)
}

/// Open Aizome's native Hako file chooser (`aizome-portal --file-chooser`) in
/// multi-file mode so the person can attach photos or other files. Returns an
/// empty `Vec` if cancelled.
pub fn pick_files_with_hako(
    initial_dir: Option<std::path::PathBuf>,
    title: &str,
    accept_label: &str,
) -> Result<Vec<std::path::PathBuf>, String> {
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::process::{Command, Stdio};

    let start_dir = initial_dir.filter(|p| p.is_dir()).or_else(|| {
        std::env::var_os("HOME").map(std::path::PathBuf::from)
    });

    let mut req = serde_json::json!({
        "mode": "open",
        "app_id": crate::app::APP_ID,
        "parent_window": "",
        "title": title,
        "accept_label": accept_label,
        "multiple": true,
        "directory": false,
    });
    if let Some(dir) = &start_dir {
        req["current_folder"] = serde_json::json!(dir.as_os_str().as_bytes());
    }
    let payload = serde_json::to_vec(&req).map_err(|e| format!("request serialization failed: {e}"))?;

    let mut child = Command::new("aizome-portal")
        .arg("--file-chooser")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .or_else(|_| {
            Command::new("/run/current-system/sw/bin/aizome-portal")
                .arg("--file-chooser")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
        })
        .map_err(|e| format!("couldn't open Hako file picker (aizome-portal): {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&payload).map_err(|e| format!("couldn't send picker request: {e}"))?;
    }
    let output = child.wait_with_output().map_err(|e| format!("file picker failed: {e}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            format!("file picker exited with {}", output.status)
        } else {
            format!("file picker failed: {err}")
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let trimmed = stdout.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }
    let val: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|e| format!("couldn't read file picker answer: {e}"))?;
    let uris = val.get("uris").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let mut picked = Vec::new();
    for u in uris {
        let Some(raw) = u.as_str() else { continue };
        if let Some(path) = decode_file_uri(raw) {
            picked.push(path);
        }
    }
    Ok(picked)
}

/// Decode a `file:///...` URI (percent-encoded UTF-8 or Unix bytes) into a [`std::path::PathBuf`].
pub(crate) fn decode_file_uri(uri: &str) -> Option<std::path::PathBuf> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let rest = uri.strip_prefix("file://")?;
    let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path_part.starts_with('/') {
        return None;
    }
    let bytes = path_part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(std::path::PathBuf::from(OsString::from_vec(out)))
}

pub fn set_conversation_project(t: &mut Tasuke, conv_id: ConvId, project_id: Option<String>) {
    use tasuke_daemon::DaemonClient;
    let Some(c) = t.conversation_mut(conv_id) else { return };
    if let Some(session) = c.session.as_mut() {
        if let Err(e) = session.set_project(project_id.as_deref()) {
            log::warn!("updating session project: {e}");
        } else {
            let sid = session.id().clone();
            let _ = std::thread::Builder::new().name("tasuke-gui-set-project".into()).spawn(move || {
                let _ = DaemonClient::default_user()
                    .with_timeout(std::time::Duration::from_millis(600))
                    .set_session_project(sid, project_id);
            });
        }
    }
}

pub fn clear_state(env: &Env, scope: &str, key: &str) -> Result<(), String> {
    with_memory(&env.data, |m| m.delete_state(scope, key).map(|_| ()))
}

/// Put a project back as it was in a backup.
pub fn put_project_back(
    env: &Env,
    id: &str,
    name: &str,
    paths: &[String],
    description: &str,
) -> Result<(), String> {
    let paths: Vec<std::path::PathBuf> = paths.iter().map(std::path::PathBuf::from).collect();
    with_memory(&env.data, |m| m.upsert_project(id, name, &paths, description).map(|_| ()))
}

pub fn save_snapshot(env: &Env) -> Result<String, String> {
    let m = agent::Memory::load(&env.data).map_err(|e| e.to_string())?;
    let info = m.create_snapshot(agent::SnapshotTier::Manual, None).map_err(|e| e.to_string())?;
    Ok(info.filename)
}

pub fn restore_snapshot(env: &Env, filename: &str) -> Result<String, String> {
    let mut m = agent::Memory::load(&env.data).map_err(|e| e.to_string())?;
    let pre = m.restore_snapshot(filename).map_err(|e| e.to_string())?;
    Ok(pre.filename)
}

pub fn drop_table(env: &Env, name: &str) -> Result<String, String> {
    let mut m = agent::Memory::load(&env.data).map_err(|e| e.to_string())?;
    let snap = m.drop_custom_table(name).map_err(|e| e.to_string())?;
    Ok(snap.filename)
}

fn reload_daemon_async() {
    let _ = std::thread::Builder::new().name("tasuke-gui-reload".into()).spawn(|| {
        let _ = tasuke_daemon::DaemonClient::default_user()
            .with_timeout(std::time::Duration::from_secs(2))
            .reload_config();
    });
}

pub fn save_voice(env: &Env, panel: &VoicePanel) -> Result<(), String> {
    use tasuke_daemon::{TtsBackend, VoiceConfig, VoiceTrigger};
    let mut vc = VoiceConfig::load(&env.paths);
    vc.trigger = match panel.trigger {
        1 => VoiceTrigger::WakeWord,
        2 => VoiceTrigger::Both,
        _ => VoiceTrigger::PushToTalk,
    };
    let phrases: Vec<String> = panel
        .wake_phrases_saved
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if !phrases.is_empty() {
        vc.wake_phrases = phrases;
    }
    vc.silence_seconds = panel.silence_seconds();
    vc.barge_in = panel.barge_in;
    vc.chime.style = match panel.chime_style {
        0 => tasuke_daemon::ChimeStyle::Off,
        2 => tasuke_daemon::ChimeStyle::Crisp,
        _ => tasuke_daemon::ChimeStyle::Soft,
    };
    vc.chime.volume = panel.chime_volume();
    vc.capture_target = if panel.capture_screen {
        agent::CaptureTarget::Screen
    } else {
        agent::CaptureTarget::FocusedWindow
    };
    // Canonical clipboard setting lives in [agent].clipboard; never duplicate it in [voice].
    vc.clipboard = None;
    vc.tts.backend = match panel.tts_backend {
        1 => TtsBackend::Kokoro,
        2 => TtsBackend::Pocket,
        3 => TtsBackend::Phonon,
        4 => TtsBackend::Qwen3,
        5 => TtsBackend::Chatterbox,
        6 => TtsBackend::OpenAiSpeech,
        7 => TtsBackend::Command,
        8 => TtsBackend::Disabled,
        _ => TtsBackend::Auto,
    };
    vc.tts.kokoro_voice = panel.kokoro_voice.clone();
    vc.tts.pocket_voice = panel.pocket_voice.clone();
    vc.tts.phonon_voice = panel.phonon_voice.clone();
    vc.tts.qwen3_voice = panel.qwen3_voice.clone();
    vc.tts.chatterbox_voice = panel.chatterbox_voice.clone();
    vc.tts.openai_voice = panel.openai_voice.clone();
    vc.tts.speed = panel.speed();
    if let Err(e) = vc.save(&env.paths) {
        log::warn!("saving voice config: {e}");
        return Err(format!("Could not save voice settings: {e}"));
    }
    reload_daemon_async();
    Ok(())
}

/// Persist `[agent].permission_mode` (and legacy `auto_approve_commands`),
/// `[agent].clipboard`, and `[tools]` to `config.toml` and notify `tasuke-daemon`
/// to reload live.
pub fn save_tools(
    env: &Env,
    permission_mode: tasuke_models::PermissionMode,
    clipboard: bool,
    tools: &tasuke_models::ToolsConfig,
) -> Result<(), String> {
    let mut cfg = env.load_config_checked()?;
    cfg.agent.set_permission_mode(permission_mode);
    cfg.agent.clipboard = clipboard;
    if permission_mode != tasuke_models::PermissionMode::Manual {
        cfg.agent.act = true;
    }
    cfg.tools = tools.clone();
    if let Err(e) = cfg.save(&env.paths) {
        log::warn!("saving tools config: {e}");
        return Err(format!("Could not save tool settings: {e}"));
    }
    reload_daemon_async();
    Ok(())
}

pub fn poll_voice() -> VoiceStatus {
    use std::collections::HashMap;
    use tasuke_daemon::{DaemonClient, TtsBackend, VoiceConfig};
    let paths = Paths::from_env();
    let vc = VoiceConfig::load(&paths);
    let openai_custom_url = !tasuke_daemon::is_default_openai_base_url(&vc.tts.openai_base_url);
    let hud_running = crate::hud::running_hud_pid().is_some();
    let shortcuts = crate::shortcuts::load();
    let client = DaemonClient::default_user().with_timeout(std::time::Duration::from_millis(1500));
    match client.status() {
        Ok(st) => {
            let voice_state = st.voice_state.label().to_owned();
            let active_tts = st.tts_backend.as_deref().map(TtsBackend::label_for_str).unwrap_or_default();
            let last_vision = st.latest_vision.as_ref().map(format_vision_info);
            let mut kokoro_ready = true;
            let mut pocket_ready = true;
            let mut phonon_ready = true;
            let mut qwen3_ready = true;
            let mut chatterbox_ready = true;
            let mut engine_reasons = HashMap::new();
            let engines = if !st.tts_engines.is_empty() {
                st.tts_engines
            } else {
                tasuke_daemon::engine_statuses(&vc.tts, &paths, false)
            };
            for e in engines {
                match e.id.as_str() {
                    "kokoro" => kokoro_ready = e.ready,
                    "pocket" => pocket_ready = e.ready,
                    "phonon" => phonon_ready = e.ready,
                    "qwen3" => qwen3_ready = e.ready,
                    "chatterbox" => chatterbox_ready = e.ready,
                    _ => {}
                }
                if let Some(reason) = e.reason {
                    engine_reasons.insert(e.id, reason);
                }
            }
            VoiceStatus {
                daemon_running: true,
                daemon_pid: Some(st.pid),
                hud_running,
                voice_state,
                wake_active: st.wake_active,
                active_tts,
                tts_error: st.tts_error,
                last_tts_latency_ms: st.last_tts_latency_ms,
                openai_api_key_ready: None,
                openai_custom_url,
                kokoro_ready,
                pocket_ready,
                phonon_ready,
                qwen3_ready,
                chatterbox_ready,
                engine_reasons,
                last_vision,
                voice_session: st.voice_session.map(|s| s.as_str().to_owned()),
                shortcuts,
            }
        }
        Err(_) => {
            let mut kokoro_ready = true;
            let mut pocket_ready = true;
            let mut phonon_ready = true;
            let mut qwen3_ready = true;
            let mut chatterbox_ready = true;
            let mut engine_reasons = HashMap::new();
            for e in tasuke_daemon::engine_statuses(&vc.tts, &paths, false) {
                match e.id.as_str() {
                    "kokoro" => kokoro_ready = e.ready,
                    "pocket" => pocket_ready = e.ready,
                    "phonon" => phonon_ready = e.ready,
                    "qwen3" => qwen3_ready = e.ready,
                    "chatterbox" => chatterbox_ready = e.ready,
                    _ => {}
                }
                if let Some(reason) = e.reason {
                    engine_reasons.insert(e.id, reason);
                }
            }
            VoiceStatus {
                daemon_running: false,
                daemon_pid: None,
                hud_running,
                voice_state: "Idle".into(),
                wake_active: false,
                active_tts: String::new(),
                tts_error: None,
                last_tts_latency_ms: None,
                openai_api_key_ready: None,
                openai_custom_url,
                kokoro_ready,
                pocket_ready,
                phonon_ready,
                qwen3_ready,
                chatterbox_ready,
                engine_reasons,
                last_vision: None,
                voice_session: None,
                shortcuts,
            }
        }
    }
}

pub fn set_voice_session(session_id: Option<String>) -> Result<String, String> {
    use tasuke_daemon::{DaemonClient, default_socket_path, format_daemon_error};
    let parsed = match session_id {
        Some(ref id) => {
            Some(agent::SessionId::parse(id).ok_or_else(|| format!("Invalid conversation ID: {id}"))?)
        }
        None => None,
    };
    let socket = default_socket_path();
    let client = DaemonClient::new(&socket).with_timeout(std::time::Duration::from_secs(2));
    if client.ping().is_err() {
        start_daemon()?;
    }
    client.set_voice_session(parsed).map_err(|e| format_daemon_error(&e))?;
    Ok(if session_id.is_some() {
        "What you say next continues this conversation.".into()
    } else {
        "Cleared pinned voice conversation — next voice turn will start a new conversation.".into()
    })
}

pub fn start_daemon() -> Result<String, String> {
    tasuke_daemon::start_daemon_service()
}

pub fn stop_daemon() -> Result<String, String> {
    tasuke_daemon::stop_daemon_service()
}

pub fn launch_hud() -> Result<String, String> {
    use std::process::{Command, Stdio};
    if crate::hud::running_hud_pid().is_some() {
        return Ok("The overlay is already on.".into());
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("aizome-tasuke"));
    let mut child = Command::new(exe)
        .arg("--hud")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("The overlay couldn't start: {e}"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
    while std::time::Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            if crate::hud::running_hud_pid().is_some() {
                return Ok("The overlay is already on.".into());
            }
            return Err(format!("The overlay stopped as it started ({status})."));
        }
        if crate::hud::running_hud_pid().is_some() {
            return Ok(
                "The overlay is on. It shows when you speak, and when something needs you.".into(),
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    Ok("The overlay is starting. It shows when you speak, and when something needs you.".into())
}

pub fn close_hud() -> Result<String, String> {
    if crate::hud::stop_running_hud() {
        Ok("The overlay is off.".into())
    } else {
        Ok("The overlay isn't on.".into())
    }
}

pub fn voice_toggle() -> Result<String, String> {
    use tasuke_daemon::{DaemonClient, default_socket_path, format_daemon_error};
    let socket = default_socket_path();
    let client = DaemonClient::new(&socket).with_timeout(std::time::Duration::from_secs(3));
    if client.ping().is_err() {
        start_daemon()?;
    }
    client.voice_toggle().map_err(|e| format_daemon_error(&e))?;
    Ok("Toggled push-to-talk.".into())
}

pub fn voice_interrupt() -> Result<String, String> {
    use tasuke_daemon::{DaemonClient, default_socket_path, format_daemon_error};
    let socket = default_socket_path();
    DaemonClient::new(&socket)
        .with_timeout(std::time::Duration::from_secs(2))
        .voice_interrupt()
        .map_err(|e| format_daemon_error(&e))?;
    Ok("Silenced speech and cancelled active voice turn.".into())
}

pub fn voice_speak(paths: &Paths, text: &str) -> Result<String, String> {
    use tasuke_daemon::{DaemonClient, TtsBackend, VoiceConfig, default_socket_path, format_daemon_error};
    let socket = default_socket_path();
    let client = DaemonClient::new(&socket).with_timeout(std::time::Duration::from_secs(65));
    client.ping().map_err(|e| format_daemon_error(&e))?;
    let _ = client.reload_config();
    let vc = VoiceConfig::load(paths);
    let backend_label = client
        .status()
        .ok()
        .and_then(|st| st.tts_backend)
        .map(|b| match b.as_str() {
            "kokoro" => format!(
                "{} ({})",
                TtsBackend::label_for_str(&b),
                crate::ui::voice::voice_display_name(&b, &vc.tts.kokoro_voice)
            ),
            "pocket" => format!(
                "{} ({})",
                TtsBackend::label_for_str(&b),
                crate::ui::voice::voice_display_name(&b, &vc.tts.pocket_voice)
            ),
            "phonon" => format!(
                "{} ({})",
                TtsBackend::label_for_str(&b),
                crate::ui::voice::voice_display_name(&b, &vc.tts.phonon_voice)
            ),
            "qwen3" => format!(
                "{} ({})",
                TtsBackend::label_for_str(&b),
                crate::ui::voice::voice_display_name(&b, &vc.tts.qwen3_voice)
            ),
            "chatterbox" => format!(
                "{} ({})",
                TtsBackend::label_for_str(&b),
                crate::ui::voice::voice_display_name(&b, &vc.tts.chatterbox_voice)
            ),
            "openai_speech" => format!(
                "{} ({})",
                TtsBackend::label_for_str(&b),
                crate::ui::voice::voice_display_name(&b, &vc.tts.openai_voice)
            ),
            other => TtsBackend::label_for_str(other),
        })
        .unwrap_or_else(|| "TTS".into());
    client.voice_speak(text).map_err(|e| format_daemon_error(&e))?;
    let latency_suffix = client
        .status()
        .ok()
        .and_then(|st| st.last_tts_latency_ms)
        .map(|ms| format!(" · {ms} ms to first audio"))
        .unwrap_or_default();
    Ok(format!("Speaking preview via {backend_label}{latency_suffix}."))
}

pub fn voice_chime(is_start: bool) -> Result<String, String> {
    use tasuke_daemon::{ChimeKind, DaemonClient, default_socket_path, format_daemon_error};
    let socket = default_socket_path();
    let client = DaemonClient::new(&socket).with_timeout(std::time::Duration::from_secs(3));
    client.ping().map_err(|e| format_daemon_error(&e))?;
    let _ = client.reload_config();
    let kind = if is_start { ChimeKind::Start } else { ChimeKind::Stop };
    client.voice_chime(kind).map_err(|e| format_daemon_error(&e))?;
    Ok(if is_start { "Played start-listening chime.".into() } else { "Played stop-listening chime.".into() })
}

pub fn test_vision(full_screen: bool) -> Result<String, String> {
    use tasuke_daemon::DaemonClient;
    let target = if full_screen { agent::CaptureTarget::Screen } else { agent::CaptureTarget::FocusedWindow };
    let client = DaemonClient::default_user().with_timeout(std::time::Duration::from_secs(5));
    if let Ok(info) = client.preflight_vision(target, None) {
        let place = info.window.as_ref().map(|w| w.summary()).unwrap_or_else(|| "Screen".into());
        return Ok(format!("Captured {place}: {}×{} in {} ms.", info.width, info.height, info.capture_ms));
    }
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let aizomectl = vec!["aizomectl".into()];
    let frame = agent::vision::capture_frame(1, &aizomectl, target, &cancel)?;
    let enc = frame.encode_overview(agent::vision::DEFAULT_OVERVIEW_WIDTH, agent::vision::DEFAULT_JPEG_QUALITY)?;
    let place = frame.window.as_ref().map(|w| w.summary()).unwrap_or_else(|| "Screen".into());
    Ok(format!(
        "Captured {place}: {}×{} -> {}×{} (~{} tokens) in {} ms.",
        frame.width, frame.height, enc.width, enc.height, enc.estimated_tokens, frame.capture_ms
    ))
}

/// The route and the picker's history must agree after a restart.
pub fn save_model(
    env: &Env,
    choice: &crate::app::ModelChoice,
    effort: Option<tasuke_models::ThinkingEffort>,
    recent: &[crate::app::ModelChoice],
) -> Result<(), String> {
    use crate::app::ModelChoice;
    let mut c = env.load_config_checked()?;
    c.model.id = Some(match choice {
        ModelChoice::Local(id) | ModelChoice::Peer { id, .. } => id.clone(),
        ModelChoice::Cloud(r) => ModelId::new(r.id.clone()),
    });
    c.model.provider = choice.provider();
    c.model.host = choice.host().map(str::to_owned);
    c.model.effort = effort;
    let window = c
        .other
        .entry("window".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .ok_or("Cannot save model: invalid [window] configuration")?;
    window.insert("recent_models".into(), toml::Value::try_from(recent).map_err(|e| e.to_string())?);
    c.save(&env.paths).map_err(|e| format!("Could not save the model choice: {e}"))
}

/// Enable or disable listening for incoming tailnet connections on this machine
/// and reload `tasuke-daemon` if running.
pub fn set_remote_enabled(paths: &Paths, enabled: bool) -> Result<(bool, u16, String), String> {
    let after = tasuke_daemon::remote::RemoteSettings::set_enabled(paths, enabled)?;
    let reloaded = tasuke_daemon::DaemonClient::default_user().reload_config().is_ok();
    let msg = if enabled {
        if reloaded {
            format!("Listening on tailnet :{} (gated by tailscale whois).", after.port())
        } else {
            format!("Saved [remote] enabled = true (port {}). Start or restart tasuke-daemon to apply.", after.port())
        }
    } else if reloaded {
        "Stopped listening for incoming tailnet connections.".to_owned()
    } else {
        "Saved [remote] enabled = false. Restart tasuke-daemon if running to apply.".to_owned()
    };
    Ok((after.enabled, after.port(), msg))
}

/// Add or update a peer entry in `[remote.machines]` and immediately probe the fleet.
pub fn save_machine(
    paths: &Paths,
    name: String,
    address: String,
    previous_name: Option<String>,
) -> Result<(String, crate::app::MachinesSnapshot), String> {
    let clean_name = name.trim().to_owned();
    tasuke_daemon::remote::RemoteSettings::upsert_machine(paths, &clean_name, &address, previous_name.as_deref())?;
    let snap = probe_machines(paths, false)?;
    Ok((clean_name, snap))
}

/// Remove a peer entry from `[remote.machines]` and refresh the fleet view.
pub fn remove_machine(paths: &Paths, name: String) -> Result<(String, crate::app::MachinesSnapshot), String> {
    let clean_name = name.trim().to_owned();
    let (_, removed) = tasuke_daemon::remote::RemoteSettings::remove_machine(paths, &clean_name)?;
    if !removed {
        return Err(format!("No configured machine named \"{clean_name}\" was found in config.toml."));
    }
    let snap = probe_machines(paths, false)?;
    Ok((clean_name, snap))
}

/// Enable or disable sharing this machine's local models on the tailnet and
/// reload `tasuke-daemon` if running.
pub fn set_share_models(paths: &Paths, enabled: bool) -> Result<(bool, u16, String), String> {
    let after = tasuke_daemon::remote::RemoteSettings::set_share_models(paths, enabled, false, None)?;
    let reloaded = tasuke_daemon::DaemonClient::default_user().reload_config().is_ok();
    let msg = if enabled {
        if reloaded {
            format!("Sharing local models on tailnet :{} (gated by tailscale whois).", after.models_port())
        } else {
            format!(
                "Saved share_models = true (port {}). Restart tasuke-daemon to apply.",
                after.models_port()
            )
        }
    } else if reloaded {
        "Stopped sharing local models with tailnet peers.".to_owned()
    } else {
        "Saved share_models = false. Restart tasuke-daemon if running to apply.".to_owned()
    };
    Ok((after.share_models, after.models_port(), msg))
}

pub fn save_title_model(env: &Env, model: Option<&crate::app::ModelChoice>) -> Result<(), String> {
    let mut c = env.load_config_checked()?;
    let window = c
        .other
        .entry("window".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .ok_or("Cannot save fast model: invalid [window] configuration")?;
    match model {
        Some(choice) => {
            window.insert("title_model".into(), toml::Value::try_from(choice).map_err(|e| e.to_string())?);
        }
        None => {
            window.remove("title_model");
        }
    }
    c.save(&env.paths).map_err(|e| format!("Could not save the fast model choice: {e}"))
}

pub fn save_prefs(env: &Env, prefs: &Preferences) {
    let mut c = match env.load_config_checked() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("{e}");
            return;
        }
    };
    c.recommend = prefs.clone();
    if let Err(e) = c.save(&env.paths) {
        log::warn!("saving the hidden origins: {e}");
    }
}

/// Start downloading `entry`; its events come back as messages.
pub fn download(
    env: &Env,
    entry: &Entry,
    stream: Option<MsgSender<Msg>>,
    id: ModelId,
) -> tasuke_models::DownloadHandle {
    let mut handle = tasuke_models::Download::start(entry, &env.store());
    handle_forward(&mut handle, stream, id);
    handle
}

fn handle_forward(handle: &mut tasuke_models::DownloadHandle, stream: Option<MsgSender<Msg>>, id: ModelId) {
    // Take the receiver, leaving one that never hears anything.
    let (_dead_tx, dead_rx) = std::sync::mpsc::channel();
    let rx = std::mem::replace(&mut handle.events, dead_rx);
    let Some(stream) = stream else { return };
    let _ = std::thread::Builder::new().name("tasuke-download-events".into()).spawn(move || {
        for e in rx {
            let news = match e {
                DownloadEvent::Waiting | DownloadEvent::Verified { .. } | DownloadEvent::Retrying { .. } => continue,
                DownloadEvent::Started { have, total } => DownloadNews::Progress { done: have, total, rate: 0.0 },
                DownloadEvent::Rehashing { .. } => DownloadNews::Checking,
                DownloadEvent::Progress(p) => DownloadNews::Progress { done: p.done, total: p.total, rate: p.rate.0 },
                DownloadEvent::Paused => DownloadNews::Paused,
                DownloadEvent::Resumed => DownloadNews::Resumed,
                DownloadEvent::Finished { .. } => DownloadNews::Finished,
                DownloadEvent::Failed { error } => DownloadNews::Failed(error),
                DownloadEvent::Cancelled => DownloadNews::Cancelled,
            };
            if !stream.send(Msg::Downloaded(id.clone(), news)) {
                return;
            }
        }
    });
}

/// Load historical usage rollups and provider rate limits on a worker thread,
/// locally or across the tailnet via `tasuke-daemon`.
///
/// - `probe = None`: fast local read of `limits.json` without running CLI probes.
/// - `probe = Some(false)`: run cached (60 s TTL) official CLI probes (`agy usage --json`, `codex app-server`).
/// - `probe = Some(true)`: force fresh official CLI probes immediately.
pub fn load_usage(
    paths: &Paths,
    range: tasuke_models::UsageRange,
    probe: Option<bool>,
    machine: Option<String>,
) -> Result<crate::app::UsageLoadResult, String> {
    if let Some(host) = machine {
        let client = tasuke_daemon::Fleet::from_paths(paths).resolve(&host);
        let report = client.get_usage(range).map_err(|e| format!("Loading usage from {host}: {e}"))?;
        let (limits, outcomes) = client
            .get_limits(probe.is_some())
            .map_err(|e| format!("Loading limits from {host}: {e}"))?;
        return Ok(crate::app::UsageLoadResult {
            machine: Some(host),
            report,
            limits,
            outcomes,
            explicit_refresh: probe == Some(true),
        });
    }

    let data_dir = agent::DataDir::new(paths.data_dir.clone());
    let now = tasuke_models::limits::now_unix();
    let report = agent::UsageIndex::query(&data_dir, range, now)?;
    let (limits, outcomes) = if let Some(force) = probe {
        let res = tasuke_models::refresh_limits(
            &paths.limits_file(),
            tasuke_models::ProbeOptions { force, ..tasuke_models::ProbeOptions::default() },
        );
        (res.store, res.outcomes)
    } else {
        (tasuke_models::RateLimitStore::load(&paths.limits_file()), Vec::new())
    };
    Ok(crate::app::UsageLoadResult {
        machine: None,
        report,
        limits,
        outcomes,
        explicit_refresh: probe == Some(true),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Kind;

    /// Two projects on two worktrees of one repository: each gets the whole of it, under its own folder.
    #[test]
    fn folders_of_one_repository_share_a_look() {
        let base = std::env::temp_dir().join(format!("tasuke-shared-look-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (repo, wt) = (base.join("repo"), base.join("wt"));
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git").arg("-C").arg(&repo).args(args).output().unwrap().status.success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-b", "main"]);
        git(&["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "--allow-empty", "-m", "first"]);
        git(&["worktree", "add", "-b", "feat/a", wt.to_str().unwrap()]);
        let roots = [&repo, &wt].map(|p| p.display().to_string());
        let targets = roots.clone().map(|r| (r, std::collections::HashMap::new()));
        let (looks, fps) = inspect_git_repos(&targets, &std::collections::HashMap::new(), true);
        assert_eq!(looks.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>(), roots);
        for (root, snap) in &looks {
            assert_eq!((&snap.root, snap.worktrees.len(), snap.branches.len()), (root, 2, 2));
            assert_eq!(Some(&snap.fingerprint), fps.get(root));
        }
        // Nothing changed, so nothing is looked at again.
        assert!(inspect_git_repos(&targets, &fps, false).0.is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn agent_calls_are_put_in_the_window_s_words() {
        let call = |c: agent::ToolCall| match map(agent::Event::ToolCall {
            id: agent::CallId::new("c"),
            call: c,
            needs: agent::Approval::None,
        }) {
            Event::ToolCall { call, .. } => call,
            other => panic!("{other:?}"),
        };
        let run = call(agent::ToolCall::RunCommand {
            command: "df -h".into(),
            purpose: "See the disk".into(),
            timeout_seconds: 60,
        });
        let d = run.describe();
        assert_eq!((d.done, d.target.as_str(), d.purpose.as_deref()), ("Ran", "df -h", Some("See the disk")));
        let edit = call(agent::ToolCall::EditFile {
            path: "/home/u/a.toml".into(),
            old: "a".into(),
            new: "b".into(),
            diff: "@@ -1 +1 @@\n-a\n+b".into(),
        });
        assert!(matches!(edit.describe().kind, Kind::FileChange { ref diff, .. } if diff.contains("+b")));
        let click = call(agent::ToolCall::Click {
            at: agent::ScreenPoint { x: 120.4, y: 80.0 },
            button: agent::MouseButton::Left,
        });
        assert_eq!(click.describe().target, "120, 80");
        let bad = call(agent::ToolCall::Invalid {
            name: "frobnicate".into(),
            arguments: "{".into(),
            error: "not JSON".into(),
        });
        assert_eq!(bad.name, "invalid");
        assert_eq!(bad.describe().target, "frobnicate");
        assert!(!bad.looks_only(&Approval::None), "a call that couldn't be read isn't folded away");
    }

    #[test]
    fn a_mouses_battery_doesnt_make_a_laptop() {
        let dir = std::env::temp_dir().join(format!("tasuke-power-{}", std::process::id()));
        let supply = |name: &str, kind: &str, scope: Option<&str>| {
            let d = dir.join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("type"), format!("{kind}\n")).unwrap();
            if let Some(s) = scope {
                std::fs::write(d.join("scope"), format!("{s}\n")).unwrap();
            }
        };
        assert!(!has_battery(&dir), "nothing listed");
        supply("AC", "Mains", None);
        supply("hidpp_battery_0", "Battery", Some("Device"));
        assert!(!has_battery(&dir));
        supply("BAT0", "Battery", None);
        assert!(has_battery(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn outcomes_and_endings_map_one_to_one() {
        let out = map(agent::Event::ToolOutput {
            id: agent::CallId::new("c"),
            output: agent::ToolOutput {
                status: agent::ToolStatus::Refused,
                text: String::new(),
                exit_code: None,
                image: None,
                truncated: false,
            },
        });
        let Event::ToolOutput { output, .. } = out else { panic!() };
        assert!(output.refused());
        let end = map(agent::Event::TurnFinished {
            resolved_model: None,
            reason: agent::FinishReason::Answered,
            usage: agent::Usage::default(),
            decode_tps: Some(70.0),
        });
        assert!(matches!(end, Event::TurnFinished { reason: FinishReason::Done, decode_tps: Some(_), .. }));
    }

    #[test]
    fn decode_file_uri_handles_spaces_and_unicode() {
        assert_eq!(
            decode_file_uri("file:///home/callen/work/WoW%20Quest%20Pilot"),
            Some(std::path::PathBuf::from("/home/callen/work/WoW Quest Pilot"))
        );
        assert_eq!(
            decode_file_uri("file://localhost/tmp/caf%C3%A9%231"),
            Some(std::path::PathBuf::from("/tmp/café#1"))
        );
        assert_eq!(decode_file_uri("https://example.com"), None);
    }

    #[test]
    fn replay_preserves_each_answer_model_including_acp_fallback_and_legacy_turns() {
        use crate::app::ModelChoice;
        use crate::transcript::Body;
        let mut entries = Vec::new();
        for (n, provider, model, resolved) in [
            (1, None, None, None),
            (2, None, Some("local-model"), None),
            (3, Some(CloudProvider::Google), Some("requested"), Some("retained")),
        ] {
            let turn = agent::TurnNumber(n);
            entries.push(agent::Entry::User {
                turn,
                text: "Hello".into(),
                attachments: vec![],
                at: agent::Timestamp::now(),
            });
            for event in [
                agent::Event::TurnStarted { turn, provider, model: model.map(str::to_owned), host: None },
                agent::Event::TextDelta { text: "Answer".into() },
                agent::Event::TurnFinished {
                    reason: agent::FinishReason::Answered,
                    usage: agent::Usage::default(),
                    decode_tps: None,
                    resolved_model: resolved.map(str::to_owned),
                },
            ] {
                entries.push(agent::Entry::Event { turn, event });
            }
        }
        let t = replay_inner(entries, 0, false);
        let models: Vec<_> = t
            .items
            .iter()
            .filter_map(|item| match &item.body {
                Body::Answer(a) => Some(a.model.clone()),
                _ => None,
            })
            .collect();
        let acp =
            ModelChoice::Cloud(tasuke_models::CloudModelRef { provider: CloudProvider::Google, id: "retained".into() });
        assert_eq!(models, [None, Some(ModelChoice::Local(ModelId::new("local-model"))), Some(acp.clone())]);
        assert_eq!(t.model, Some(acp));
    }

    #[test]
    fn replay_inner_keeps_pending_approval_open_while_daemon_turn_is_running() {
        let now = agent::Timestamp::now();
        let entries = vec![
            agent::Entry::User { turn: agent::TurnNumber(1), text: "Restart pipewire".into(), attachments: vec![], at: now },
            agent::Entry::Event {
                turn: agent::TurnNumber(1),
                event: agent::Event::TurnStarted { turn: agent::TurnNumber(1), provider: None, model: None, host: None },
            },
            agent::Entry::Event {
                turn: agent::TurnNumber(1),
                event: agent::Event::ToolCall {
                    id: agent::CallId::new("call_1"),
                    call: agent::ToolCall::RunCommand {
                        command: "systemctl --user restart pipewire".into(),
                        purpose: "Restart audio".into(),
                        timeout_seconds: 30,
                    },
                    needs: agent::Approval::Ask { reason: "Changes a running service.".into() },
                },
            },
        ];

        // When the daemon is actively running the session, the pending approval card MUST stay live!
        let live_t = replay_inner(entries.clone(), millis(now), true);
        assert!(live_t.busy);
        assert!(live_t.pending_approval().is_some(), "live daemon turn must keep pending approval clickable");

        // When no daemon turn is active, an orphaned unfinished turn is cleanly closed as Cancelled.
        let closed_t = replay_inner(entries, millis(now), false);
        assert!(!closed_t.busy);
        assert!(closed_t.pending_approval().is_none());
    }

    #[test]
    fn tools_and_sidebar_refuse_to_overwrite_malformed_config_toml() {
        let dir = std::env::temp_dir().join(format!("tasuke-live-malformed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::under(&dir);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let broken = "[model]\nid = \"gemma-4-31b\"\n[tools]\ngeneric = \"not-a-table\"\n";
        std::fs::write(paths.config_file(), broken).unwrap();

        let env = Env {
            data: agent::DataDir::new(dir.join("data")),
            server: tasuke_models::Server::new(&paths, &Config::default()),
            paths: paths.clone(),
        };
        assert!(save_collapsed_projects(&env, &Default::default()).is_err());
        let err = save_tools(&env, tasuke_models::PermissionMode::Auto, false, &tasuke_models::ToolsConfig::default())
            .unwrap_err();
        assert!(err.contains("Refusing to overwrite malformed"), "{err}");
        assert_eq!(std::fs::read_to_string(paths.config_file()).unwrap(), broken);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sticky_chat_permissions_survive_restart_without_changing_voice() {
        use crate::app::{ChatPermissions, Page};
        use crate::time::Clock;
        let dir = std::env::temp_dir().join(format!("tasuke-sticky-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let paths = Paths::under(&dir);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let env = || Env {
            data: agent::DataDir::new(dir.join("data")),
            server: tasuke_models::Server::new(&paths, &Config::default()),
            paths: paths.clone(),
        };
        let original = env().config().agent;
        let restart = || {
            let mut app = Tasuke::empty(Backend::Live(env()), Clock::system(), false);
            load(&mut app);
            let Page::Conversation(id) = app.page else { panic!() };
            app.conversation(id).unwrap().permissions()
        };
        let initial = restart();
        for (act, mode) in [(true, tasuke_models::PermissionMode::Bypass), (false, tasuke_models::PermissionMode::Manual)] {
            let p = ChatPermissions { act, mode, screen: false, clipboard: true, desktop: true };
            save_chat_permissions(&env(), Some(p)).unwrap();
            assert_eq!(restart(), p);
            let agent = env().config().agent;
            assert_eq!(agent.effective_permission_mode(), original.effective_permission_mode());
            assert_eq!(agent.clipboard, original.clipboard);
            assert_eq!(agent.desktop_control, original.desktop_control);
        }
        save_chat_permissions(&env(), None).unwrap();
        assert_eq!(restart(), initial);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saved_model_and_recent_choices_round_trip_with_window_settings() {
        use crate::app::ModelChoice;
        use crate::time::Clock;
        let dir = std::env::temp_dir().join(format!("tasuke-recent-models-{}", std::process::id()));
        let paths = Paths::under(&dir);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let env = || Env {
            data: agent::DataDir::new(dir.join("data")),
            server: tasuke_models::Server::new(&paths, &Config::default()),
            paths: paths.clone(),
        };
        save_last_project(&env(), Some("example"));
        let groups = ["".to_owned(), "example".to_owned()].into_iter().collect();
        save_collapsed_projects(&env(), &groups).unwrap();
        save_completed_open(&env(), true).unwrap();
        let local = ModelChoice::Local(ModelId::new("gemma-4-31b"));
        let peer = ModelChoice::Peer { host: "sekka-5090".into(), id: ModelId::new("gemma-4-31b") };
        let cloud = ModelChoice::Cloud(tasuke_models::CloudModelRef {
            provider: CloudProvider::Google,
            id: "acp/model-id".into(),
        });
        for (choices, effort) in [
            (vec![cloud.clone(), local.clone()], Some(tasuke_models::ThinkingEffort::XHigh)),
            (vec![peer.clone(), cloud.clone()], Some(tasuke_models::ThinkingEffort::Off)),
            (vec![local, cloud], Some(tasuke_models::ThinkingEffort::Off)),
        ] {
            save_model(&env(), &choices[0], effort, &choices).unwrap();
            save_title_model(&env(), choices.get(1)).unwrap();
            let mut app = Tasuke::empty(Backend::Live(env()), Clock::system(), false);
            load(&mut app);
            assert_eq!(app.models.current_choice().as_ref(), choices.first());
            assert_eq!(app.models.effort, effort);
            assert_eq!(app.models.recent_models, choices);
            assert_eq!(app.models.title_model.as_ref(), choices.get(1));
            assert_eq!(app.collapsed_projects, groups);
            assert!(app.completed_open);
            assert_eq!(app.last_project.as_deref(), Some("example"));
        }
        save_title_model(&env(), None).unwrap();
        let mut cleared = Tasuke::empty(Backend::Live(env()), Clock::system(), false);
        load(&mut cleared);
        assert_eq!(cleared.models.title_model, None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_model_surfaces_malformed_config_error() {
        let dir = std::env::temp_dir().join(format!("tasuke-save-model-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::under(&dir);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let broken = "[model\nid = \"bad\"\n";
        std::fs::write(paths.config_file(), broken).unwrap();
        let env = Env {
            data: agent::DataDir::new(dir.join("data")),
            server: tasuke_models::Server::new(&paths, &Config::default()),
            paths: paths.clone(),
        };
        let err = save_model(&env, &crate::app::ModelChoice::Local(ModelId::new("gemma-4-31b")), None, &[]).unwrap_err();
        assert!(err.contains("Refusing to overwrite malformed"), "{err}");
        assert_eq!(std::fs::read_to_string(paths.config_file()).unwrap(), broken);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_project_persists_in_config_and_reconciles_on_load() {
        use crate::app::{Page, ProjectItem};
        use crate::time::Clock;

        let dir = std::env::temp_dir().join(format!("tasuke-live-last-project-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::under(&dir);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.config_file(), "[agent]\nclipboard = true\n").unwrap();

        let mk_env = || Env {
            data: agent::DataDir::new(dir.join("data")),
            server: tasuke_models::Server::new(&paths, &Config::default()),
            paths: paths.clone(),
        };

        // 1. Persisting [window].last_project keeps existing sections intact and round-trips through load().
        let env = mk_env();
        save_last_project(&env, Some("sekka-os"));
        let cfg = env.config();
        assert!(cfg.agent.clipboard, "other sections preserved");
        assert_eq!(read_last_project(&cfg).as_deref(), Some("sekka-os"));

        let mut app = Tasuke::empty(Backend::Live(mk_env()), Clock::system(), false);
        load(&mut app);
        assert_eq!(app.last_project.as_deref(), Some("sekka-os"));
        let Page::Conversation(start_id) = app.page else { panic!("expected startup conversation") };
        assert_eq!(app.conversation(start_id).unwrap().project.as_deref(), Some("sekka-os"));

        // Reconciling when sekka-os exists keeps it on the startup blank conversation.
        app.projects = vec![
            ProjectItem {
                id: "sekka-os".into(),
                name: "Sekka OS".into(),
                paths: Vec::new(),
                description: String::new(),
                last_used: 100,
            },
            ProjectItem {
                id: "other".into(),
                name: "Other".into(),
                paths: Vec::new(),
                description: String::new(),
                last_used: 200,
            },
        ];
        app.loading = false;
        app.reconcile_last_project_after_load();
        assert_eq!(app.last_project.as_deref(), Some("sekka-os"));
        assert_eq!(app.conversation(start_id).unwrap().project.as_deref(), Some("sekka-os"));

        // 2. When [window].last_project is unset, reconcile infers the newest saved project conversation.
        save_last_project(&env, None);
        assert_eq!(read_last_project(&env.config()), None);
        let mut fresh = Tasuke::empty(Backend::Live(mk_env()), Clock::system(), false);
        load(&mut fresh);
        let Page::Conversation(fresh_blank) = fresh.page else { panic!() };
        assert_eq!(fresh.conversation(fresh_blank).unwrap().project, None);
        let old_cid = fresh.add_conversation(1_000, true, tasuke_models::PermissionMode::Manual, true, false, false);
        fresh.conversation_mut(old_cid).unwrap().transcript.user("old", 1_000);
        fresh.conversation_mut(old_cid).unwrap().project = Some("sekka-os".into());
        let new_cid = fresh.add_conversation(2_000, true, tasuke_models::PermissionMode::Manual, true, false, false);
        fresh.conversation_mut(new_cid).unwrap().transcript.user("new", 2_000);
        fresh.conversation_mut(new_cid).unwrap().project = Some("other".into());
        fresh.projects = app.projects.clone();
        fresh.loading = false;
        fresh.reconcile_last_project_after_load();
        assert_eq!(fresh.last_project.as_deref(), Some("other"));
        assert_eq!(fresh.conversation(fresh_blank).unwrap().project.as_deref(), Some("other"));

        // 3. Stale [window].last_project pointing to a deleted project is cleared from config and blank chat.
        save_last_project(&env, Some("deleted-proj"));
        let mut stale = Tasuke::empty(Backend::Live(mk_env()), Clock::system(), false);
        load(&mut stale);
        let Page::Conversation(stale_blank) = stale.page else { panic!() };
        stale.projects = vec![app.projects[0].clone()];
        stale.loading = false;
        stale.reconcile_last_project_after_load();
        assert_eq!(stale.last_project, None);
        assert_eq!(stale.conversation(stale_blank).unwrap().project, None);
        assert_eq!(read_last_project(&env.config()), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_session_conv_and_session_updated_preserve_project_and_sent_count() {
        use crate::time::Clock;

        let dir = std::env::temp_dir().join(format!("tasuke-live-daemon-conv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::under(&dir);
        let data = agent::DataDir::new(dir.join("data"));
        std::fs::create_dir_all(&paths.config_dir).unwrap();

        let mut sess = agent::Session::create(&data).unwrap();
        sess.set_project(Some("tasuke")).unwrap();
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().append(true).open(sess.path()).unwrap();
            writeln!(f, r#"{{"kind":"user","turn":1,"text":"external daemon prompt","at":1700000000}}"#).unwrap();
        }
        let sid = sess.id().clone();

        let env = Env {
            data: data.clone(),
            server: tasuke_models::Server::new(&paths, &Config::default()),
            paths: paths.clone(),
        };
        let mut app = Tasuke::empty(Backend::Live(env), Clock::system(), false);

        let cid = ensure_session_conv(&mut app, &sid, true).expect("daemon session loaded");
        let conv = app.conversation(cid).unwrap();
        assert_eq!(conv.project.as_deref(), Some("tasuke"));
        assert_eq!(conv.sent, 1, "loaded user turn must count as sent");
        assert!(conv.turn_started.is_some(), "running daemon conv needs turn_started for Working ordering");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

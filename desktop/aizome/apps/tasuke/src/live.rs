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
use std::sync::mpsc::TryRecvError;

use aizome_kit::MsgSender;
use aizome_kit::prelude::*;
use tasuke_agent as agent;
use tasuke_models::{
    ApiKey, Catalog, CloudProvider, Config, DownloadEvent, Entry, Hardware, ModelId, Paths, Preferences, Store, secrets,
};

use crate::agent::{Approval, Decision, Event, FinishReason, Level, Outcome, ToolCall, ToolOutput, Usage};
use crate::app::{
    Account, Backend, Chip, ConvId, DownloadNews, ModelState, Msg, Note, ProjectItem, ProjectPathItem, SnapshotItem,
    StateItem, TableItem, Tasuke, Turn, VoicePanel, VoiceStatus,
};
use crate::memory::{BackupsRead, Cell, Contents, Row, Rows};
use crate::models::{Install, install_of};
use crate::transcript::{Millis, Transcript};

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
        agent::Event::TurnStarted { turn } => Event::TurnStarted { turn: turn.0 },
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
        agent::Event::TurnFinished { reason, usage, decode_tps } => Event::TurnFinished {
            reason: match reason {
                agent::FinishReason::Answered => FinishReason::Done,
                agent::FinishReason::Length => FinishReason::Length,
                agent::FinishReason::StepBudget => FinishReason::StepBudget,
                agent::FinishReason::TimeLimit => FinishReason::TimeLimit,
                agent::FinishReason::Cancelled => FinishReason::Cancelled,
                agent::FinishReason::Failed => FinishReason::Failed,
            },
            usage: Usage { prompt_tokens: usage.prompt_tokens.0, completion_tokens: usage.completion_tokens.0 },
            decode_tps,
        },
        agent::Event::Error { text, retryable } => Event::Error { text, retryable },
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
    t.models.in_use = config.model.id.clone().filter(|_| config.model.provider.is_none());
    t.models.idle_minutes = config.server.idle_minutes;
    t.models.speeds = tasuke_models::Speeds::load(&tasuke_models::Speeds::path(&env.paths));
    t.models.server = "Looking…".to_owned();
    let catalog: &Catalog = &t.models.catalog;
    let store = env.store();
    for e in &catalog.models {
        t.models.installs.insert(e.id.clone(), install_of(store.state(e)));
    }
    let name = t.models.in_use.as_ref().and_then(|id| catalog.get(id)).map(|e| e.name.clone());
    let installed =
        t.models.in_use.as_ref().is_some_and(|id| matches!(t.models.installs.get(id), Some(Install::Installed)));
    t.chip = Chip {
        name: name.unwrap_or_default(),
        state: if installed { ModelState::Asleep } else { ModelState::Missing },
    };
    // A cloud model: its account is looked up once the window is open.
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
        config.agent.auto_approve_commands,
        config.agent.clipboard,
        config.tools.clone(),
    );
    t.last_project = read_last_project(&config);
    t.loading = true;
    let id = t.new_conversation_id();
    t.page = crate::app::Page::Conversation(id);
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
            agent::Entry::User { text, at: when, .. } => {
                flush(&mut t, &mut pending);
                t.user(&text, millis(when));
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
        t.apply(Event::TurnFinished { reason: FinishReason::Cancelled, usage: Usage::default(), decode_tps: None }, at);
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
    let (act, auto_approve, screen_vision, clipboard, desktop) = t
        .recent()
        .first()
        .map(|c| (c.act, c.auto_approve, c.screen_vision, c.clipboard, c.desktop))
        .unwrap_or_else(|| {
            let Backend::Live(env) = &t.backend else { return (true, false, true, false, false) };
            let c = env.config();
            (
                c.agent.act,
                c.agent.auto_approve_commands,
                true,
                c.agent.clipboard,
                c.agent.desktop_control,
            )
        });
    let mut active_daemon_conv: Option<ConvId> = None;
    for (s, transcript, running) in l.conversations {
        // A conversation started before the read finished is already here.
        if t.conversations.iter().any(|c| c.session.as_ref().is_some_and(|held| held.id() == s.id())) {
            continue;
        }
        let id = t.add_conversation(millis(s.updated()), act, auto_approve, screen_vision, clipboard, desktop);
        if let Some(c) = t.conversation_mut(id) {
            c.title = s.title().to_owned();
            c.project = s.project().map(str::to_owned);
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

/// After the window opens: read the conversations and notes, probe the
/// hardware, and subscribe to live events from `tasuke-daemon`.
pub fn launched(t: &mut Tasuke, cx: &mut Cx<Msg>) {
    if let Backend::Live(env) = &t.backend {
        let data = env.data.clone();
        cx.spawn(move || Msg::Loaded(Box::new(read(&data))));
        subscribe_daemon(cx.stream());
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

fn ensure_session_conv(t: &mut Tasuke, session_id: &agent::SessionId, running: bool) -> Option<ConvId> {
    if let Some(c) = t.conversations.iter().find(|c| c.session.as_ref().is_some_and(|s| s.id() == session_id)) {
        return Some(c.id);
    }
    let Backend::Live(env) = &t.backend else { return None };
    let session = agent::Session::load(&env.data, session_id).ok()?;
    let transcript = replay_inner(session.transcript().unwrap_or_default(), millis(session.created()), running);
    let c = env.config();
    let id = t.add_conversation(
        millis(session.updated()),
        c.agent.act,
        c.agent.auto_approve_commands,
        true,
        c.agent.clipboard,
        c.agent.desktop_control,
    );
    if let Some(conv) = t.conversation_mut(id) {
        conv.title = session.title().to_owned();
        conv.project = session.project().map(str::to_owned);
        conv.transcript = transcript;
        conv.daemon_running = running;
        conv.session = Some(session);
    }
    Some(id)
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
        DaemonEvent::TurnPrompt { session_id, text, at, source, .. } => {
            let Some(id) = ensure_session_conv(t, &session_id, true) else { return };
            let now = t.now();
            let active_project = if let Some(c) = t.conversation_mut(id) {
                if c.turn.is_some() {
                    return;
                }
                c.daemon_running = true;
                if c.title.is_empty() {
                    c.title = crate::app::title_of(&text);
                }
                let already_last = matches!(
                    c.transcript.items.last().map(|i| &i.body),
                    Some(crate::transcript::Body::User { text: prev, .. }) if prev == &text
                );
                if !already_last {
                    c.transcript.user(&text, millis(at));
                }
                c.sent += 1;
                c.updated = now;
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
            if !finished
                && let Some(c) = t.conversation_mut(id)
            {
                c.daemon_running = true;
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
            if let Some(c) = t.conversation_mut(id) {
                c.daemon_running = running;
            }
            if need_reload
                && let Backend::Live(env) = &t.backend
                && let Ok(session) = agent::Session::load(&env.data, &session_id)
            {
                let transcript = replay_inner(session.transcript().unwrap_or_default(), millis(session.created()), running);
                let updated = millis(session.updated());
                let title = session.title().to_owned();
                if let Some(c) = t.conversation_mut(id) {
                    if !title.is_empty() {
                        c.title = title;
                    }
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

/// Each provider's account: ChatGPT subscription OAuth (for OpenAI),
/// a key in the keyring, or the provider's environment variable.
pub fn accounts() -> Vec<(CloudProvider, Account)> {
    let paths = Paths::from_env();
    CloudProvider::ALL
        .iter()
        .map(|&p| {
            let a = if p == CloudProvider::OpenAi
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

/// Start a turn of `id` with `text`.
pub fn start(t: &mut Tasuke, id: ConvId, text: &str, cx: &mut Cx<Msg>) {
    let Backend::Live(env) = &t.backend else { return };
    let stream = t.stream().cloned();
    let data = env.data.clone();
    let tools_cfg = t.tools_panel.config.clone();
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
    options.act = c.act;
    options.auto_approve_commands = c.auto_approve;
    options.tools = tools_cfg;
    options.desktop_control = c.desktop;
    options.screen_vision = c.screen_vision;
    options.clipboard = c.clipboard;
    options.project = c.project.clone();
    options.vision_policy = if c.screen_vision { agent::VisionPolicy::Auto } else { agent::VisionPolicy::Off };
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

/// Inspect a local folder for existence and current git branch (fast, pure Rust).
pub fn inspect_folder_item(path: &std::path::Path) -> crate::app::ProjectPathItem {
    crate::app::ProjectPathItem {
        path: path.display().to_string(),
        exists: path.is_dir(),
        git_branch: agent::projects::inspect_git_branch(path),
    }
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

/// Persist `[agent].auto_approve_commands`, `[agent].clipboard`, and `[tools]`
/// to `config.toml` and notify `tasuke-daemon` to reload live.
pub fn save_tools(env: &Env, auto_approve: bool, clipboard: bool, tools: &tasuke_models::ToolsConfig) -> Result<(), String> {
    let mut cfg = env.load_config_checked()?;
    cfg.agent.auto_approve_commands = auto_approve;
    cfg.agent.clipboard = clipboard;
    if auto_approve {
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

pub fn save_model(env: &Env, id: &ModelId) {
    let mut c = match env.load_config_checked() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("{e}");
            return;
        }
    };
    c.model.id = Some(id.clone());
    c.model.provider = None;
    if let Err(e) = c.save(&env.paths) {
        log::warn!("saving the model choice: {e}");
    }
}

/// A cloud model as the choice (`tasuke use anthropic/claude-…`).
pub fn save_cloud(env: &Env, r: &tasuke_models::CloudModelRef) {
    let mut c = match env.load_config_checked() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("{e}");
            return;
        }
    };
    c.model.id = Some(ModelId::new(r.id.clone()));
    c.model.provider = Some(r.provider);
    if let Err(e) = c.save(&env.paths) {
        log::warn!("saving the model choice: {e}");
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Kind;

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
    fn replay_inner_keeps_pending_approval_open_while_daemon_turn_is_running() {
        let now = agent::Timestamp::now();
        let entries = vec![
            agent::Entry::User { turn: agent::TurnNumber(1), text: "Restart pipewire".into(), at: now },
            agent::Entry::Event {
                turn: agent::TurnNumber(1),
                event: agent::Event::TurnStarted { turn: agent::TurnNumber(1) },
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
    fn save_tools_refuses_to_overwrite_malformed_config_toml() {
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
        let err = save_tools(&env, true, false, &tasuke_models::ToolsConfig::default()).unwrap_err();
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
        let old_cid = fresh.add_conversation(1_000, true, false, true, false, false);
        fresh.conversation_mut(old_cid).unwrap().transcript.user("old", 1_000);
        fresh.conversation_mut(old_cid).unwrap().project = Some("sekka-os".into());
        let new_cid = fresh.add_conversation(2_000, true, false, true, false, false);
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
}

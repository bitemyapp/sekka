//! Versioned newline-delimited JSON protocol for `tasuke-daemon`.

use serde::{Deserialize, Serialize};
use tasuke_agent::{
    CallId, CaptureTarget, Decision, Entry, Event, Level, PreflightInfo, SessionId, Timestamp, ToolCall, ToolOutput,
    TurnNumber, VisionPolicy,
};
use tasuke_models::{
    CloudProvider, MachineTelemetry, ProviderProbeOutcome, RateLimitStore, ToolsConfig, UsageRange, UsageReport,
};

use crate::chime::ChimeKind;
use crate::voice::{VoiceState, VoiceTrigger};

pub const PROTOCOL_VERSION: u32 = 1;
/// Hard cap on one wire line so a misbehaving local client cannot exhaust RAM.
pub const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;

/// Where a turn originated; `Voice` enables TTS-aware phrasing and read-only
/// smart vision defaults unless explicitly overridden.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnSource {
    #[default]
    Chat,
    Voice,
    Routine,
}

/// Optional per-turn mode/model overrides supplied by a client.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TurnOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub act: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_approve_commands: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<tasuke_models::PermissionMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<ToolsConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desktop_control: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen_vision: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clipboard: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision_policy: Option<VisionPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision_max_width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tts_output: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<CloudProvider>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_effort: Option<tasuke_models::ThinkingEffort>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<tasuke_agent::Attachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// One request envelope sent by a client.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireRequest {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(flatten)]
    pub request: Request,
}

fn default_version() -> u32 {
    PROTOCOL_VERSION
}

fn default_level() -> Level {
    Level::Info
}

impl WireRequest {
    pub fn new(request: Request) -> WireRequest {
        WireRequest { version: PROTOCOL_VERSION, request }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Status,
    ListSessions,
    CreateSession,
    GetTranscript {
        session_id: SessionId,
    },
    /// Capture the active window (or screen) into the daemon's RAM buffer
    /// immediately — meant to be called the moment PTT / wake-word starts.
    PreflightVision {
        #[serde(default)]
        target: CaptureTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },
    /// Start a turn on `session_id` (creating a session or continuing the
    /// active voice session when omitted).
    StartTurn {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
        text: String,
        #[serde(default)]
        source: TurnSource,
        #[serde(default)]
        overrides: TurnOverrides,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preflight_frame_id: Option<u64>,
    },
    /// Answer a pending approval card from any connected client (GUI, HUD, voice, CLI).
    Decide {
        session_id: SessionId,
        call_id: CallId,
        decision: Decision,
    },
    /// Update Act / permission mode for subsequent tool calls on an active turn.
    SetTurnMode {
        session_id: SessionId,
        act: bool,
        permission_mode: tasuke_models::PermissionMode,
    },
    /// Cancel a running turn (including voice barge-in).
    Cancel {
        session_id: SessionId,
    },
    /// Push-to-talk start: interrupts speech/turn (if barge-in enabled),
    /// captures preflight vision, and starts Koe assistant capture.
    VoiceStart,
    /// Push-to-talk stop: finishes Koe recording and submits the voice turn.
    VoiceStop,
    /// Toggle push-to-talk (start if idle/speaking, stop if listening).
    VoiceToggle,
    /// Immediately silence TTS, cancel any active Koe capture, and cancel the active voice turn.
    VoiceInterrupt,
    /// Speak an arbitrary short message through the daemon's TTS queue.
    VoiceSpeak {
        text: String,
    },
    /// Play a listening cue chime immediately (for testing/previewing chime settings).
    VoiceChime {
        kind: ChimeKind,
    },
    /// Pin voice turns to an existing `session_id`, or clear (`None`) so the
    /// next voice turn starts a brand-new conversation.
    SetVoiceSession {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },
    /// Attach or detach a project slug on an existing session.
    SetSessionProject {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
    },
    /// Reload `[voice]` and TTS settings from `~/.config/tasuke/config.toml` live.
    ReloadConfig,
    /// Broadcast a proactive watcher/check-up alert to HUD and desktop clients.
    Notify {
        source: String,
        #[serde(default = "default_level")]
        level: Level,
        title: String,
        body: String,
    },
    /// Execute one sandboxed tool call on this daemon without starting a turn.
    RunTool {
        name: String,
        #[serde(default)]
        arguments: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        act: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission_mode: Option<tasuke_models::PermissionMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    /// Answer a pending remote tool approval card from the same caller.
    ApproveTool {
        approval_id: String,
        decision: Decision,
    },
    /// Query historical token usage and API-equivalent cost rollups on this machine.
    GetUsage {
        #[serde(default)]
        range: UsageRange,
    },
    /// Return stored cloud provider rate limits, optionally refreshing via cached official CLI probes.
    GetLimits {
        #[serde(default)]
        refresh: bool,
    },
    /// Return live performance and hardware-life telemetry for this machine.
    GetTelemetry {
        #[serde(default)]
        refresh: bool,
    },
    /// Upgrade this socket connection into a live push stream of [`DaemonEvent`]s.
    Subscribe {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub version: u32,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<ResponseData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok(data: ResponseData) -> Response {
        Response { version: PROTOCOL_VERSION, ok: true, data: Some(data), error: None }
    }

    pub fn err(msg: impl Into<String>) -> Response {
        Response { version: PROTOCOL_VERSION, ok: false, data: None, error: Some(msg.into()) }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResponseData {
    Pong {
        pid: u32,
        version: u32,
    },
    Status(DaemonStatus),
    Sessions {
        sessions: Vec<SessionSummary>,
    },
    SessionCreated {
        session_id: SessionId,
    },
    Transcript {
        session_id: SessionId,
        entries: Vec<TranscriptEntry>,
    },
    VisionCaptured(PreflightInfo),
    TurnStarted {
        session_id: SessionId,
        turn_id: u64,
    },
    ToolResult(RemoteToolResult),
    Usage(UsageReport),
    Limits {
        store: RateLimitStore,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        outcomes: Vec<ProviderProbeOutcome>,
    },
    Telemetry(MachineTelemetry),
    Accepted,
    Subscribed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RemoteToolResult {
    Completed {
        call: ToolCall,
        output: ToolOutput,
    },
    NeedsApproval {
        approval_id: String,
        call: ToolCall,
        reason: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeCapabilities {
    pub has_model: bool,
    pub remote_tools: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_models_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_models: Vec<tasuke_models::SharedModelInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TtsEngineStatus {
    pub id: String,
    pub label: String,
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub pid: u32,
    pub version: u32,
    pub socket: String,
    /// This machine's hostname, so a client across the tailnet can name it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    pub active_turns: usize,
    pub subscribers: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_session: Option<SessionId>,
    #[serde(default)]
    pub voice_state: VoiceState,
    #[serde(default)]
    pub voice_trigger: VoiceTrigger,
    #[serde(default)]
    pub wake_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tts_backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tts_configured: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tts_engines: Vec<TtsEngineStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tts_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tts_latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<CloudProvider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_vision: Option<PreflightInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<NodeCapabilities>,
    /// True when this daemon supports thin-client window turns (`model_host`,
    /// `thinking_effort`, `attachments`, and `SetTurnMode`).
    #[serde(default)]
    pub thin_client_turns: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: SessionId,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub created: Timestamp,
    pub updated: Timestamp,
    pub running: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "entry", rename_all = "snake_case")]
pub enum TranscriptEntry {
    User {
        turn: TurnNumber,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<tasuke_agent::Attachment>,
        at: Timestamp,
    },
    Event { turn: TurnNumber, event: Event },
}

impl From<Entry> for TranscriptEntry {
    fn from(value: Entry) -> TranscriptEntry {
        match value {
            Entry::User { turn, text, attachments, at } => TranscriptEntry::User { turn, text, attachments, at },
            Entry::Event { turn, event } => TranscriptEntry::Event { turn, event },
        }
    }
}

/// Real-time events pushed to subscribed clients (GUI, HUD, TTS, CLI).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DaemonEvent {
    /// A new user prompt was submitted to `session_id` (voice, CLI, or routine).
    TurnPrompt {
        session_id: SessionId,
        turn_id: u64,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<tasuke_agent::Attachment>,
        at: Timestamp,
        #[serde(default)]
        source: TurnSource,
    },
    TurnEvent {
        session_id: SessionId,
        turn_id: u64,
        event: Event,
    },
    VisionCaptured {
        info: PreflightInfo,
    },
    SessionUpdated {
        session_id: SessionId,
        running: bool,
    },
    /// Hands-free voice state transition (for the click-through HUD & CLI).
    VoiceStateChanged {
        state: VoiceState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// The pinned Jarvis voice session changed (`None` = start a new session on next voice turn).
    VoiceSessionChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
    },
    /// A session's attached project changed.
    SessionProjectChanged {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
    },
    /// Proactive alert hook for background watchers (thermals, builds, calendar, game triggers).
    WatcherAlert {
        source: String,
        level: Level,
        title: String,
        body: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_round_trips_requests_and_events() {
        let req = WireRequest::new(Request::StartTurn {
            session_id: None,
            text: "What quest should I do next?".into(),
            source: TurnSource::Voice,
            overrides: TurnOverrides {
                tts_output: Some(true),
                screen_vision: Some(true),
                vision_policy: Some(VisionPolicy::Auto),
                thinking_effort: Some(tasuke_models::ThinkingEffort::High),
                attachments: vec![tasuke_agent::Attachment {
                    path: std::path::PathBuf::from("/tmp/note.txt"),
                    name: "note.txt".into(),
                    mime: "text/plain".into(),
                    bytes: 4,
                }],
                ..TurnOverrides::default()
            },
            preflight_frame_id: Some(7),
        });
        let raw = serde_json::to_string(&req).unwrap();
        let parsed: WireRequest = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, req);

        let set_mode = WireRequest::new(Request::SetTurnMode {
            session_id: SessionId::parse("s-1").unwrap(),
            act: true,
            permission_mode: tasuke_models::PermissionMode::Auto,
        });
        let raw_sm = serde_json::to_string(&set_mode).unwrap();
        assert_eq!(serde_json::from_str::<WireRequest>(&raw_sm).unwrap(), set_mode);

        let prompt_ev = DaemonEvent::TurnPrompt {
            session_id: SessionId::parse("s-1").unwrap(),
            turn_id: 2,
            text: String::new(),
            attachments: vec![tasuke_agent::Attachment {
                path: std::path::PathBuf::from("/tmp/pic.png"),
                name: "pic.png".into(),
                mime: "image/png".into(),
                bytes: 12,
            }],
            at: Timestamp::now(),
            source: TurnSource::Chat,
        };
        let raw_pe = serde_json::to_string(&prompt_ev).unwrap();
        assert_eq!(serde_json::from_str::<DaemonEvent>(&raw_pe).unwrap(), prompt_ev);

        let ev = DaemonEvent::WatcherAlert {
            source: "checkup".into(),
            level: Level::Warning,
            title: "Low disk".into(),
            body: "Root volume has 4 GiB free.".into(),
        };
        let raw_ev = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<DaemonEvent>(&raw_ev).unwrap(), ev);

        let run_tool = WireRequest::new(Request::RunTool {
            name: "run_command".into(),
            arguments: serde_json::json!({"command": "uptime", "purpose": "check load"}),
            act: Some(false),
            permission_mode: Some(tasuke_models::PermissionMode::Manual),
            project: Some("sekka".into()),
        });
        let raw_rt = serde_json::to_string(&run_tool).unwrap();
        assert_eq!(serde_json::from_str::<WireRequest>(&raw_rt).unwrap(), run_tool);

        let approve_tool = WireRequest::new(Request::ApproveTool {
            approval_id: "rt_abcd".into(),
            decision: Decision::Allow,
        });
        let raw_at = serde_json::to_string(&approve_tool).unwrap();
        assert_eq!(serde_json::from_str::<WireRequest>(&raw_at).unwrap(), approve_tool);

        let result = Response::ok(ResponseData::ToolResult(RemoteToolResult::NeedsApproval {
            approval_id: "rt_abcd".into(),
            call: ToolCall::RunCommand {
                command: "touch /tmp/x".into(),
                purpose: "test".into(),
                timeout_seconds: 60,
            },
            reason: "It may change something.".into(),
        }));
        let raw_res = serde_json::to_string(&result).unwrap();
        assert_eq!(serde_json::from_str::<Response>(&raw_res).unwrap(), result);

        let status = DaemonStatus {
            pid: 1,
            version: PROTOCOL_VERSION,
            socket: "/tmp/agent.sock".into(),
            hostname: Some("sekka-5090".into()),
            active_turns: 0,
            subscribers: 0,
            voice_session: None,
            voice_state: VoiceState::Idle,
            voice_trigger: VoiceTrigger::default(),
            wake_active: false,
            tts_backend: None,
            tts_configured: None,
            tts_engines: Vec::new(),
            tts_error: None,
            last_tts_latency_ms: None,
            model: None,
            provider: None,
            latest_vision: None,
            capabilities: Some(NodeCapabilities {
                has_model: false,
                remote_tools: true,
                hardware: Some("RTX 5090 32 GB · 64 GB RAM".into()),
                projects: vec!["sekka".into()],
                shared_models_port: None,
                shared_models: Vec::new(),
            }),
            thin_client_turns: true,
        };
        let raw_st = serde_json::to_string(&status).unwrap();
        assert_eq!(serde_json::from_str::<DaemonStatus>(&raw_st).unwrap(), status);

        let usage_req = WireRequest::new(Request::GetUsage { range: UsageRange::Days30 });
        assert_eq!(serde_json::from_str::<WireRequest>(&serde_json::to_string(&usage_req).unwrap()).unwrap(), usage_req);

        let limits_req = WireRequest::new(Request::GetLimits { refresh: true });
        assert_eq!(serde_json::from_str::<WireRequest>(&serde_json::to_string(&limits_req).unwrap()).unwrap(), limits_req);

        let limits_res = Response::ok(ResponseData::Limits {
            store: RateLimitStore::default(),
            outcomes: vec![ProviderProbeOutcome {
                provider: Some(CloudProvider::Google),
                source: "Antigravity CLI".into(),
                state: tasuke_models::ProbeState::Cached,
            }],
        });
        assert_eq!(serde_json::from_str::<Response>(&serde_json::to_string(&limits_res).unwrap()).unwrap(), limits_res);
    }
}

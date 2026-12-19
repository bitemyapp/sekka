//! Persistent background agent daemon for Tasuke (`tasuke-daemon`).
//!
//! Owns live sessions, concurrent agent turns, the in-RAM vision preflight
//! buffer ([`tasuke_agent::VisionBuffer`]), and real-time event broadcasting
//! over a user Unix domain socket (`$XDG_RUNTIME_DIR/tasuke/agent.sock`).
//!
//! Thin clients — the Aizome window, the CLI (`tasuke ask --daemon`), the
//! Koe voice bridge, TTS speakers, and the gaming HUD — all connect to the
//! same daemon so voice turns, screen captures, approvals, and barge-in
//! cancellations share one live state.

pub mod chime;
pub mod client;
pub mod fleet;
pub mod kokoro;
pub mod model_proxy;
pub mod pocket;
pub mod protocol;
pub mod remote;
pub mod server;
mod stream;
pub mod telemetry;
pub mod tts;
pub mod voice;

pub use chime::{ChimeConfig, ChimeKind, ChimeStyle};
pub use client::{
    DaemonClient, EventSubscription, HudInstanceLock, acquire_hud_lock, format_daemon_error, hud_pid_path,
    restart_daemon_service, running_hud_pid, start_daemon_service, stop_daemon_service, stop_running_hud,
};
pub use fleet::{DaemonFleetBridge, Fleet, MachineInfo};
pub use kokoro::{KOKORO_VOICES, resolve_speaker};
pub use pocket::POCKET_VOICES;
pub use protocol::{
    DaemonEvent, DaemonStatus, NodeCapabilities, PROTOCOL_VERSION, RemoteToolResult, Request, Response, ResponseData,
    SessionSummary, TranscriptEntry, TtsEngineStatus, TurnOverrides, TurnSource,
};
pub use server::{DaemonConfig, DaemonHandle, default_socket_path};
pub use tts::{
    CHATTERBOX_VOICES, DEFAULT_OPENAI_SPEECH_BASE_URL, OPENAI_VOICES, PHONON_VOICES, QWEN3_VOICES, SentenceChunker,
    SpeechPlayer, TtsBackend, TtsConfig, check_backend_ready, effective_backend, engine_statuses,
    is_default_openai_base_url, local_engine_available,
};
pub use voice::{KoeCaptureReply, KoeClient, VadEvent, VadSegmenter, VoiceConfig, VoiceState, VoiceTrigger};
